use super::*;
use crate::{Engine, Session};
use rusqlite::Connection;
use std::{
    fs,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn model() -> Engine {
    Engine::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model")).unwrap()
}

fn counts(root: &Path) -> Vec<(String, i64)> {
    Connection::open(root.join("user.db"))
        .unwrap()
        .prepare("SELECT word, uses FROM frequency ORDER BY word")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

#[test]
fn frequency_compares_with_the_unpinned_first_choice_even_on_cache_hits() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut edit = crate::Preedit::default();
    let code = "buzdxm";
    assert!(edit.replace(0..0, code));
    for pin in ["置顶词", "不在线", "不再现"] {
        personal.save(&personal.words(), None, code, pin)?;
        let mut session = personal.session();
        for _ in 0..2 {
            let r = session.compose_edit(&model, &edit, "", false);
            assert_eq!(r.text(0), pin);
            assert!(edit.alternatives(&model, &r, pin).is_empty());
            assert!(edit.alternatives(&model, &r, "不在线").is_empty());
            assert_eq!(
                !edit.alternatives(&model, &r, "不再现").is_empty(),
                pin != "不再现"
            );
            assert!(!edit.alternatives(&model, &r, "不再见").is_empty());
        }
        personal.remove(&personal.words(), code, pin)?;
    }
    Ok(())
}

#[test]
fn competing_dialogue_readings_can_follow_repeated_selections() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    for (keys, other) in [
        ("hfxlni", "很像你"),
        ("uiyslmjp", "使用连接"),
        ("dvma", "对骂"),
        ("zzma", "走马"),
        ("iima", "尺码"),
    ] {
        let mut edit = crate::Preedit::default();
        assert!(edit.replace(0..0, keys));
        let result = session.compose_edit(&model, &edit, "", false);
        let first = result.text(0);
        assert_ne!(first, other);
        assert!(!edit.alternatives(&model, &result, other).is_empty());
        for _ in 0..8 {
            personal.record(keys, other);
        }
        let result = session.compose_edit(&model, &edit, "", false);
        assert_eq!(result.text(0), other);
        assert!(result.items.iter().any(|row| row.text == first));
    }
    Ok(())
}

#[test]
fn phrase_display_penalty_only_applies_after_full_candidate_ranking() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    for (code, phrase, expected) in [
        ("wwxbuurufa", "维新输入法", "维新输入法"),
        ("ciku", "此库", "词库"),
    ] {
        let mut edit = crate::Preedit::default();
        assert!(edit.replace(0..0, code));
        let mut session = personal.session();
        let r = session.compose_edit(&model, &edit, "", false);
        assert!(!edit.alternatives(&model, &r, phrase).is_empty());
        assert!(model.choices(&edit, &r).iter().any(|choice|
            choice.kind == crate::ChoiceKind::Phrase &&
            matches!(choice.target, crate::Choice::Whole(i) if r.items[i].text == phrase)));
        for _ in 0..40 {
            personal.record(code, phrase);
        }
        let r = session.compose_edit(&model, &edit, "", false);
        assert_eq!(r.text(0), expected);
        assert!(matches!(
            model.choices(&edit, &r)[0].target,
            crate::Choice::Whole(0)
        ));
    }
    Ok(())
}

#[test]
fn deliberate_repeats_change_rank_but_context_and_pins_still_win() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    let code = "jijm";
    let default = Session::default().compose(&model, code, "", false).text(0);
    let mut rank = session
        .compose(&model, code, "", false)
        .rank("纪检")
        .unwrap();
    assert!(rank > 1);
    for _ in 0..4 {
        personal.record(code, "纪检");
        let next = session
            .compose(&model, code, "", false)
            .rank("纪检")
            .unwrap();
        assert!(next <= rank);
        rank = next;
    }
    assert_eq!(rank, 1);
    assert_eq!(
        Session::default().compose(&model, code, "", false).text(0),
        default
    );
    for _ in 4..20 {
        personal.record(code, "纪检");
    }
    let contextual = session.compose(&model, code, "铁路", false);
    assert_eq!(contextual.text(0), "基建");
    assert!(contextual.rank("纪检").is_some());
    personal.save(&personal.words(), None, code, "手动置顶")?;
    assert_eq!(
        personal.session().compose(&model, code, "", false).text(0),
        "手动置顶"
    );
    personal.remove(&personal.words(), code, "手动置顶")?;
    drop(personal);
    assert_eq!(counts(dir.path()), [("纪检".into(), 20)]);
    let reopened = Personal::open(dir.path())?;
    assert!(reopened.words().is_empty());
    assert_eq!(
        reopened.session().compose(&model, code, "", false).text(0),
        "纪检"
    );
    Ok(())
}

#[test]
fn concurrent_clients_increment_the_same_rows_and_sync_by_revision() -> Result<()> {
    let dir = tempdir()?;
    let a = Personal::open(dir.path())?;
    let b = Personal::open(dir.path())?;
    thread::scope(|s| {
        for client in [&a, &b] {
            s.spawn(move || {
                for _ in 0..100 {
                    client.record("buzdxm", "不在线");
                }
            });
        }
    });
    a.record("buzdxm", "不再现");
    for code in ["a", "abc", "AI", "aa00", "abcdefghi", "ai,ai"] {
        a.record(code, "测试");
    }
    b.record("test", "test");
    // Refresh reads external changes but does not wait for a busy writer to retry.
    wait_for_writes(&a);
    wait_for_writes(&b);
    a.refresh()?;
    b.refresh()?;
    assert_eq!(
        counts(dir.path()),
        [("不再现".into(), 1), ("不在线".into(), 200)]
    );
    for client in [a, b] {
        let entries = client.index.scores.counts.read().unwrap();
        assert_eq!(entries.entries.len(), 2);
        assert!(entries.pending.is_empty());
        let pair = Pair::new("buzdxm", "不在线").unwrap();
        assert!((entries.entries[&pair].mass - 200.).abs() < 0.01);
    }
    Ok(())
}

#[test]
fn externally_written_mixed_case_codes_can_be_found_edited_and_deleted() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "BEGIN;
         INSERT INTO custom_words VALUES ('XkHe','行鹤',0,1);
         UPDATE dictionary_revision SET revision=1;
         COMMIT;",
    )?;
    assert!(
        db.execute("INSERT INTO custom_words VALUES ('xkhe','行鹤',0,2)", [])
            .is_err()
    );
    let words = client.refresh()?;
    assert_eq!(words.get("xkhe")[0].text, "行鹤");
    client.save(&words, Some(("xkhe", "行鹤")), "XKHE", "星河")?;
    assert_eq!(client.words().get("xkhe")[0].text, "星河");
    client.remove(&client.words(), "xkhe", "星河")?;
    assert!(Personal::open(dir.path())?.words().is_empty());
    Ok(())
}

#[test]
fn future_timestamps_are_corrected_once_and_synced_without_a_new_selection() -> Result<()> {
    let dir = tempdir()?;
    let first = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    let before = now();
    db.execute_batch(
        "INSERT INTO frequency VALUES
          ('ciku','词库',3,2.5,9223372036854775807,1),
          ('buzdxm','不在线',2,1.5,9223372036854775807,2),
          ('nihc','你好',1,1.0,42,3)",
    )?;
    let second = Personal::open(dir.path())?;
    second.refresh()?;
    first.refresh()?;
    let sample = |p: &Personal| {
        p.index.scores.counts.read().unwrap().entries[&Pair::new("ciku", "词库").unwrap()]
    };
    let corrected = sample(&first);
    assert!((before..=now()).contains(&corrected.last));
    assert_eq!(corrected.mass, 2.5);
    assert_eq!(sample(&second).last, corrected.last);
    let reopened = Personal::open(dir.path())?;
    assert_eq!(sample(&reopened).last, corrected.last);
    reopened.refresh()?;
    let (max, fixed, unchanged): (i64, i64, i64) = db.query_row(
        "SELECT MAX(revision),SUM(revision>3),SUM(revision=3 AND last_used=42) FROM frequency",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!((max, fixed, unchanged), (5, 2, 1));
    Ok(())
}

#[test]
fn invalid_frequency_is_reported_without_exposing_the_row() -> Result<()> {
    let dir = tempdir()?;
    drop(Personal::open(dir.path())?);
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("INSERT INTO frequency VALUES ('sensitivecode','私人词条',1,-1,42,1)")?;
    let error = Personal::open(dir.path())
        .err()
        .expect("非法词频应阻止加载");
    assert_eq!(error.to_string(), "个人词频权重无效");
    let log = fs::read_to_string(dir.path().join("logs/xhim.log"))?;
    assert!(log.contains("打开 user.db 个人词频权重无效"));
    for private in ["私人词条", "sensitivecode", dir.path().to_str().unwrap()] {
        assert!(!log.contains(private));
    }
    assert_eq!(
        db.query_row("SELECT mass FROM frequency", [], |row| row.get::<_, f64>(0))?,
        -1.
    );
    Ok(())
}

#[test]
fn failed_edits_are_atomic_and_damaged_databases_are_not_replaced() -> Result<()> {
    let dir = tempdir()?;
    let file = dir.path().join("user.db");
    fs::write(&file, "broken")?;
    assert!(Personal::open(dir.path()).is_err());
    assert_eq!(fs::read(&file)?, b"broken");
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    client.learn("xkhe", "行鹤")?;
    let old = client.words();
    let connection = Connection::open(dir.path().join("user.db"))?;
    connection.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON custom_words
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    assert!(
        client
            .save(&old, Some(("xkhe", "行鹤")), "xh", "改名")
            .is_err()
    );
    assert_eq!(client.words(), old);
    assert_eq!(Personal::open(dir.path())?.words(), old);
    Ok(())
}

fn wait_until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "database worker did not catch up"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_writes(client: &Personal) {
    wait_until(|| client.index.scores.counts.read().unwrap().pending_total == 0);
}

#[test]
fn typing_never_waits_for_the_sqlite_writer() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    client.record("buzdxm", "不在线");
    let pair = Pair::new("buzdxm", "不在线").unwrap();
    assert_eq!(
        client.index.scores.counts.read().unwrap().entries[&pair].mass,
        1.
    );
    let started = Instant::now();
    client.refresh()?;
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(counts(dir.path()).is_empty());
    db.execute_batch("ROLLBACK")?;
    wait_for_writes(&client);
    assert_eq!(counts(dir.path()), [("不在线".into(), 1)]);
    Ok(())
}

fn wait_for_words(client: &Personal) {
    wait_until(|| client.index.pending_words.lock().unwrap().is_empty());
}

#[test]
fn automatic_words_are_visible_while_locked_and_retry_in_order_without_duplicates() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let reader = Personal::open(dir.path())?;
    client.save(&client.words(), None, "lina", "丽娜")?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let start = Instant::now();
    assert!(client.queue_learn("Gemini", "Gemini")?);
    assert!(client.queue_learn("lina", "Lina")?);
    assert!(client.queue_learn("lina", "莉娜")?);
    assert!(!client.queue_learn("LINA", "Lina")?);
    assert!(!client.queue_learn("lina", "丽娜")?);
    let now = client.words();
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(now.get("lina").len(), 3);
    assert_eq!(now.get("lina")[0].text, "丽娜");
    assert!(!now.get("lina")[0].learned);
    assert_eq!(now.get("lina")[1].text, "Lina");
    assert_eq!(now.get("lina")[2].text, "莉娜");
    client.record("gemini", "Gemini");
    client.refresh()?;
    assert!(reader.refresh()?.get("gemini").is_empty());
    let model = model();
    let mut session = client.session();
    assert_eq!(
        session.compose(&model, "gemini", "", false).text(0),
        "Gemini"
    );
    assert!(
        session
            .compose(&model, "gem", "", false)
            .rank("Gemini")
            .is_some()
    );
    db.execute_batch("ROLLBACK")?;
    wait_for_words(&client);
    wait_for_writes(&client);
    let saved = reader.refresh()?;
    assert_eq!(saved.get("lina"), now.get("lina"));
    assert_eq!(saved.get("gemini"), now.get("gemini"));
    assert_eq!(saved.iter().count(), 4);
    assert_eq!(counts(dir.path()), [("Gemini".into(), 1)]);
    Ok(())
}

#[test]
fn deletion_cancels_a_retry_and_same_code_siblings_survive() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    client.queue_learn("lina", "丽娜")?;
    client.queue_learn("lina", "Lina")?;
    let before = client.refresh()?;
    client.remove(&before, "lina", "Lina")?;
    assert_eq!(client.words().get("lina").len(), 1);
    assert_eq!(before.get("lina").len(), 2);
    db.execute_batch("ROLLBACK")?;
    // A normal exit still flushes remaining words before the next scheduled retry.
    drop(client);
    let reopened = Personal::open(dir.path())?;
    let words = reopened.words();
    assert_eq!(words.get("lina").len(), 1);
    assert_eq!(words.get("lina")[0].text, "丽娜");
    Ok(())
}

#[test]
fn manual_replacements_and_concurrent_manual_words_survive_a_learning_retry() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    client.queue_learn("gemini", "Gemini")?;
    client.queue_learn("lina", "Lina")?;
    let words = client.refresh()?;
    db.execute_batch(
        "INSERT INTO custom_words VALUES('lina','Lina',0,1);
         UPDATE dictionary_revision SET revision=1; COMMIT",
    )?;
    client.save(&words, Some(("gemini", "Gemini")), "gm", "双子座")?;
    wait_for_words(&client);
    let persisted = Personal::open(dir.path())?.words();
    assert!(persisted.get("gemini").is_empty());
    assert!(!persisted.find("gm", "双子座").unwrap().1.learned);
    assert!(!persisted.find("lina", "Lina").unwrap().1.learned);
    assert_eq!(persisted.iter().count(), 2);
    Ok(())
}

#[test]
fn automatic_word_failures_are_bounded_and_do_not_hold_up_frequency() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON custom_words
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    for n in 0..MAX_PENDING_WORDS {
        assert!(client.queue_learn(&format!("key{n}"), "词")?);
    }
    assert!(client.queue_learn("another", "词").is_err());
    assert!(!client.queue_learn("key0", "词")?);
    client.record("ciku", "词库");
    wait_for_writes(&client);
    assert_eq!(counts(dir.path()), [("词库".into(), 1)]);
    db.execute_batch("DROP TRIGGER reject")?;
    wait_for_words(&client);
    assert!(client.queue_learn("another", "词")?);
    drop(client);
    assert_eq!(
        Personal::open(dir.path())?.words().iter().count(),
        MAX_PENDING_WORDS + 1
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn candidate_deletion_waits_off_the_typing_thread_and_preserves_frequency() -> Result<()> {
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    personal.learn("xkhe", "行鹤")?;
    personal.record("xkhe", "行鹤");
    wait_for_writes(&personal);
    let snapshot = personal.words();
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let (tx, rx) = mpsc::channel();
    personal.remove_async(&snapshot, "xkhe", "行鹤", move |ok| {
        let _ = tx.send(ok);
    })?;
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert_eq!(personal.session().dictionary(), &snapshot);
    db.execute_batch("ROLLBACK")?;
    assert!(rx.recv_timeout(Duration::from_secs(5))?);
    assert!(personal.words().is_empty());
    assert_eq!(counts(dir.path()), [("行鹤".into(), 1)]);
    drop(personal);
    assert!(Personal::open(dir.path())?.words().is_empty());
    Ok(())
}

#[cfg(windows)]
mod performance;
mod preferences;

#[test]
fn external_rename_delete_and_newer_edits_leave_no_stale_shortcuts() -> Result<()> {
    let dir = tempdir()?;
    let editor = Personal::open(dir.path())?;
    let ime = Personal::open(dir.path())?;
    editor.learn("xkhe", "行鹤")?;
    editor.learn("ciku", "词库")?;
    let old = ime.refresh()?;
    assert_eq!(old.iter().count(), 2);
    editor.save(&old, Some(("xkhe", "行鹤")), "xh", "行鹤")?;
    editor.remove(&editor.words(), "ciku", "词库")?;
    editor.learn("uurufa", "输入法")?;
    assert_eq!(ime.refresh()?, editor.words());
    assert_eq!(old.get("ciku")[0].text, "词库");
    editor.learn("uurufa", "输入发")?;
    let updated = ime.refresh()?;
    assert_eq!(updated.get("uurufa")[0].text, "输入法");
    assert_eq!(updated.get("uurufa")[1].text, "输入发");
    assert_eq!(Personal::open(dir.path())?.words(), editor.words());
    Ok(())
}

#[test]
fn failed_frequency_batch_retries_without_double_counting() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON frequency
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    let started = Instant::now();
    for _ in 0..3 {
        client.record("buzdxm", "不在线");
    }
    client.refresh()?;
    assert!(counts(dir.path()).is_empty());
    db.execute_batch("DROP TRIGGER fail")?;
    // Neither new selections nor a refresh should bypass the first retry delay.
    client.record("ciku", "词库");
    client.refresh()?;
    wait_for_writes(&client);
    assert!(started.elapsed() >= Duration::from_millis(500));
    {
        let scores = client.index.scores.counts.read().unwrap();
        assert!(scores.pending.is_empty());
    }
    drop(client);
    let log = fs::read_to_string(dir.path().join("logs/xhim.log"))?;
    assert_eq!(log.matches("写入词频 数据库约束检查失败").count(), 1);
    assert_eq!(log.matches("写入词频 OK").count(), 1);
    for private in ["write rejected", "不在线", "buzdxm", "词库", "ciku"] {
        assert!(!log.contains(private));
    }
    assert_eq!(
        counts(dir.path()),
        [("不在线".into(), 3), ("词库".into(), 1)]
    );
    Ok(())
}

#[test]
fn rejected_selections_do_not_hide_external_edits() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let editor = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON frequency WHEN NEW.word='不在线'
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    client.record("buzdxm", "不在线");
    editor.learn("xkhe", "行鹤")?;
    editor.record("ciku", "词库");
    editor.refresh()?;
    let snapshot = client.refresh()?;
    assert_eq!(snapshot.get("xkhe")[0].text, "行鹤");
    let pair = Pair::new("ciku", "词库").unwrap();
    assert_eq!(
        client.index.scores.counts.read().unwrap().entries[&pair].mass,
        1.
    );
    editor.remove(&editor.words(), "xkhe", "行鹤")?;
    // Idle polling must also see the deletion with the write fault still active.
    wait_until(|| client.words().is_empty());
    assert_eq!(counts(dir.path()), [("词库".into(), 1)]);
    Ok(())
}

#[test]
fn persistent_failure_bounds_admitted_selections() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON frequency
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    for _ in 0..2 * MAX_PENDING_SELECTIONS {
        client.record("buzdxm", "不在线");
    }
    client.record("ciku", "词库");
    {
        let scores = client.index.scores.counts.read().unwrap();
        assert_eq!(
            scores.pending.values().sum::<usize>(),
            MAX_PENDING_SELECTIONS
        );
        assert_eq!(scores.pending_total, MAX_PENDING_SELECTIONS);
        assert_eq!(scores.entries.len(), 1);
    }
    client.refresh()?;
    db.execute_batch("DROP TRIGGER reject")?;
    wait_for_writes(&client);
    client.record("ciku", "词库");
    drop(client);
    assert_eq!(
        counts(dir.path()),
        [
            ("不在线".into(), MAX_PENDING_SELECTIONS as i64),
            ("词库".into(), 1)
        ]
    );
    Ok(())
}

#[test]
fn refresh_reports_word_read_errors_independently() -> Result<()> {
    let dir = tempdir()?;
    let client = Personal::open(dir.path())?;
    let editor = Personal::open(dir.path())?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("ALTER TABLE frequency RENAME TO unavailable")?;
    editor.learn("ciku", "词库")?;
    drop(editor);
    assert_eq!(client.refresh()?.get("ciku")[0].text, "词库");
    db.execute_batch("ALTER TABLE dictionary_revision RENAME TO unreadable")?;
    assert!(client.refresh().is_err());
    assert!(client.refresh().is_err());
    db.execute_batch(
        "ALTER TABLE unreadable RENAME TO dictionary_revision;
                      ALTER TABLE unavailable RENAME TO frequency;",
    )?;
    client.refresh()?;
    let log = fs::read_to_string(dir.path().join("logs/xhim.log"))?;
    for event in ["同步自定义词", "同步词频"] {
        // The editor and client have independent workers and share the log.
        assert!(log.contains(&format!("{event} 数据库结构或数据异常")));
        assert!(log.contains(&format!("{event} OK")));
    }
    assert_eq!(log.matches("同步自定义词 ").count(), 2);
    assert!(!log.contains("unreadable"));
    Ok(())
}

#[test]
fn custom_frequencies_share_history_and_cover_shortcuts_without_spilling_into_normal_rows()
-> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let p = Personal::open(dir.path())?;
    let reader = Personal::open(dir.path())?;
    p.record("jijm", "纪检");
    p.learn("jijm", "基建")?;
    p.learn("jijm", "纪检")?;
    assert_eq!(
        p.session().compose(&model, "jijm", "铁路", false).text(0),
        "纪检"
    );
    for code in ["a", "a1", "lina", "abcdefghijklmnopqrstuvwxyz"] {
        p.save(&p.words(), None, code, "短语甲")?;
        p.save(&p.words(), None, code, "短语乙")?;
        let mut session = p.session();
        assert_eq!(session.compose(&model, code, "", false).text(0), "短语甲");
        p.record(code, "短语乙");
        assert_eq!(session.compose(&model, code, "", false).text(0), "短语乙");
    }
    wait_for_writes(&p);
    reader.refresh()?;
    drop(p);
    let reopened = Personal::open(dir.path())?;
    for code in ["a", "a1", "lina", "abcdefghijklmnopqrstuvwxyz"] {
        for client in [&reader, &reopened] {
            assert_eq!(
                client.session().compose(&model, code, "", false).text(0),
                "短语乙"
            );
        }
    }
    Ok(())
}
