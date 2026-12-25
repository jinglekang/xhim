use super::*;
use crate::{Engine, Session};
use rusqlite::Connection;
use std::fs;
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
fn deliberate_repeats_change_rank_but_context_and_pins_still_win() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    let code = "buzdxm";
    for expected in [4, 2, 2, 1] {
        let result = session.compose(&model, code, "", false);
        assert_eq!(result.rank("不在线"), Some(expected));
        if expected > 1 {
            personal.record(code, "不在线");
        }
    }
    assert_eq!(
        Session::default().compose(&model, code, "", false).text(0),
        "不再现"
    );
    for _ in 3..20 {
        personal.record(code, "不在线");
    }
    assert_eq!(
        session.compose(&model, code, "故障", false).text(0),
        "不再现"
    );
    personal.save(&personal.words(), None, code, "手动置顶")?;
    assert_eq!(
        personal.session().compose(&model, code, "", false).text(0),
        "手动置顶"
    );
    personal.remove(&personal.words(), code)?;
    drop(personal);
    assert_eq!(counts(dir.path()), [("不在线".into(), 20)]);
    let reopened = Personal::open(dir.path())?;
    assert!(reopened.words().entries.is_empty());
    assert_eq!(
        reopened.session().compose(&model, code, "", false).text(0),
        "不在线"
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
    b.refresh()?;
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
    assert!(client.save(&old, Some("xkhe"), "xh", "改名").is_err());
    assert_eq!(client.words(), old);
    assert_eq!(Personal::open(dir.path())?.words(), old);
    Ok(())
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
    assert!(counts(dir.path()).is_empty());
    db.execute_batch("ROLLBACK")?;
    client.refresh()?;
    assert_eq!(counts(dir.path()), [("不在线".into(), 1)]);
    Ok(())
}

#[cfg(windows)]
mod performance;

#[test]
fn external_rename_delete_and_newer_edits_leave_no_stale_shortcuts() -> Result<()> {
    let dir = tempdir()?;
    let editor = Personal::open(dir.path())?;
    let ime = Personal::open(dir.path())?;
    editor.learn("xkhe", "行鹤")?;
    editor.learn("ciku", "词库")?;
    let old = ime.refresh()?;
    assert_eq!(old.entries.len(), 2);
    editor.save(&old, Some("xkhe"), "xh", "行鹤")?;
    editor.remove(&editor.words(), "ciku")?;
    editor.learn("uurufa", "输入法")?;
    assert_eq!(ime.refresh()?, editor.words());
    assert_eq!(old.entries["ciku"], "词库");
    editor.learn("uurufa", "输入发")?;
    assert_eq!(ime.refresh()?.entries["uurufa"], "输入发");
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
    for _ in 0..3 {
        client.record("buzdxm", "不在线");
    }
    assert!(client.refresh().is_err());
    assert!(counts(dir.path()).is_empty());
    db.execute_batch("DROP TRIGGER fail")?;
    client.refresh()?;
    assert_eq!(counts(dir.path()), [("不在线".into(), 3)]);
    Ok(())
}
