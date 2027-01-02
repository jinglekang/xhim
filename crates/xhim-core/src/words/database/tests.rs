use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use tempfile::tempdir;

#[test]
fn current_schema_opens_while_another_connection_is_writing() -> Result<()> {
    let dir = tempdir()?;
    let writer = Database::open(dir.path(), Arc::default())?;
    writer.db.execute_batch(
        "INSERT INTO frequency VALUES ('ciku','词库',1,1,42,1);
         BEGIN IMMEDIATE;
         UPDATE frequency SET mass=2, revision=2",
    )?;
    let mut reader = Database::open(dir.path(), Arc::default())?;
    assert_eq!(reader.frequency_revision, 1);
    writer.db.execute_batch("COMMIT")?;
    reader.sync(true)?;
    assert_eq!(reader.frequency_revision, 2);
    Ok(())
}

#[test]
fn initialization_commits_the_version_with_the_schema() -> Result<()> {
    let dir = tempdir()?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch("CREATE TABLE dictionary_revision(unexpected INTEGER)")?;
    assert!(Database::open(dir.path(), Arc::default()).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        0
    );
    assert!(!db.table_exists(None, "custom_words")?);
    db.execute_batch("DROP TABLE dictionary_revision")?;
    let store = Database::open(dir.path(), Arc::default())?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        SCHEMA_VERSION
    );
    assert_eq!(
        store
            .db
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
        "wal"
    );
    assert_eq!(
        store
            .db
            .query_row("PRAGMA synchronous", [], |r| r.get::<_, i32>(0))?,
        2
    );
    Ok(())
}

#[test]
fn initializing_an_unversioned_dictionary_keeps_saved_entries() -> Result<()> {
    let dir = tempdir()?;
    let seed = Database::open(dir.path(), Arc::default())?;
    seed.db.execute_batch(
        "INSERT INTO custom_words VALUES ('xkhe','行鹤',0,1);
         UPDATE dictionary_revision SET revision=1;
         INSERT INTO frequency VALUES ('ciku','词库',1,1,42,1);
         PRAGMA user_version=0",
    )?;
    let store = Database::open(dir.path(), Arc::default())?;
    assert_eq!(
        store.index.words.read().unwrap().get("xkhe")[0].text,
        "行鹤"
    );
    assert_eq!(store.frequency_revision, 1);
    assert!(Database::schema_ready(&store.db)?);
    Ok(())
}

#[test]
fn upgrade_from_single_word_schema_preserves_sources_and_frequency() -> Result<()> {
    let dir = tempdir()?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TABLE custom_words (
            code TEXT PRIMARY KEY COLLATE NOCASE, word TEXT NOT NULL, learned INTEGER NOT NULL,
            revision INTEGER NOT NULL UNIQUE
         ) WITHOUT ROWID;
         CREATE TABLE dictionary_revision (
            id INTEGER PRIMARY KEY CHECK (id=1), revision INTEGER NOT NULL, last_removal INTEGER NOT NULL
         );
         INSERT INTO dictionary_revision VALUES(1,2,0);
         INSERT INTO custom_words VALUES('LiNa','丽娜',1,1),('xh','行鹤',0,2);
         CREATE TABLE frequency (
            code TEXT NOT NULL, word TEXT NOT NULL, uses INTEGER NOT NULL,
            mass REAL NOT NULL, last_used INTEGER NOT NULL, revision INTEGER NOT NULL UNIQUE,
            PRIMARY KEY(code,word)
         ) WITHOUT ROWID;
         INSERT INTO frequency VALUES('lina','丽娜',3,3,42,1);
         PRAGMA user_version=1",
    )?;
    let client = crate::words::Personal::open(dir.path())?;
    assert!(client.words().find("lina", "丽娜").unwrap().1.learned);
    assert!(!client.words().find("xh", "行鹤").unwrap().1.learned);
    assert!(client.learn("lina", "Lina")?);
    assert!(!client.learn("LINA", "Lina")?);
    assert_eq!(client.words().get("lina").len(), 2);
    assert_eq!(
        db.query_row("SELECT uses FROM frequency WHERE word='丽娜'", [], |r| {
            r.get::<_, i64>(0)
        })?,
        3
    );
    drop(client);
    let reopened = crate::words::Personal::open(dir.path())?;
    reopened.remove(&reopened.words(), "lina", "Lina")?;
    assert_eq!(reopened.words().get("lina")[0].text, "丽娜");
    assert!(Database::schema_ready(&db)?);
    Ok(())
}

#[test]
fn failed_upgrade_rolls_back_the_table_and_version() -> Result<()> {
    let dir = tempdir()?;
    let db = Connection::open(dir.path().join("user.db"))?;
    db.execute_batch(
        "CREATE TABLE custom_words (code TEXT PRIMARY KEY, word TEXT, revision INTEGER);
         INSERT INTO custom_words VALUES('xh','行鹤',1);
         PRAGMA user_version=1",
    )?;
    assert!(Database::open(dir.path(), Arc::default()).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?,
        1
    );
    assert_eq!(
        db.query_row("SELECT word FROM custom_words", [], |row| row
            .get::<_, String>(0))?,
        "行鹤"
    );
    assert!(!db.table_exists(None, "previous_custom_words")?);
    Ok(())
}

#[test]
fn unknown_version_is_rejected_without_altering_the_file() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("user.db");
    Connection::open(&path)?.execute_batch("PRAGMA user_version=99")?;
    let original = fs::read(&path)?;
    let err = Database::open(dir.path(), Arc::default())
        .err()
        .expect("unsupported version");
    assert_eq!(
        PersonalError::classify(&err),
        PersonalError("不支持的个人词库版本")
    );
    assert_eq!(fs::read(&path)?, original);
    Ok(())
}

#[test]
fn concurrent_first_open_creates_one_dictionary() -> Result<()> {
    use std::{sync::Barrier, thread};
    let dir = tempdir()?;
    let barrier = Barrier::new(4);
    thread::scope(|scope| {
        let open = || -> Result<()> {
            barrier.wait();
            let store = Database::open(dir.path(), Arc::default())?;
            assert_eq!(store.words_revision, 0);
            Ok(())
        };
        let workers = std::array::from_fn::<_, 4, _>(|_| scope.spawn(open));
        for worker in workers {
            worker.join().unwrap()?;
        }
        Ok(())
    })
}

#[test]
fn startup_publishes_one_complete_frequency_index() -> Result<()> {
    let dir = tempdir()?;
    let empty = Database::open(dir.path(), Arc::default())?;
    assert_eq!(empty.index.scores.version(), 0);
    // Storage order differs from revision order. The next sync needs the highest revision.
    empty.db.execute_batch(
        "INSERT INTO frequency VALUES
            ('buzdxm','不在线',3,2.5,20,2),
            ('ciku','词库',1,1.0,40,1)",
    )?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    let scores = store.index.scores.clone();
    assert_eq!(scores.version(), 1);
    assert_eq!(store.frequency_revision, 2);
    assert_eq!(store.latest_use, 40);
    {
        let counts = scores.counts.read().unwrap();
        assert_eq!(counts.entries.len(), 2);
        assert_eq!(
            counts.entries[&Pair::new("buzdxm", "不在线").unwrap()].mass,
            2.5
        );
        assert_eq!(
            counts.entries[&Pair::new("ciku", "词库").unwrap()].mass,
            1.0
        );
    }
    store.sync(false)?;
    assert_eq!(scores.version(), 1);
    empty
        .db
        .execute_batch("UPDATE frequency SET mass=2, revision=3 WHERE code='ciku'")?;
    store.sync(true)?;
    assert_eq!(scores.version(), 2);
    assert_eq!(
        scores.counts.read().unwrap().entries[&Pair::new("ciku", "词库").unwrap()].mass,
        2.
    );
    Ok(())
}

#[test]
fn invalid_frequency_during_startup_does_not_publish_partial_data() -> Result<()> {
    let dir = tempdir()?;
    let seed = Database::open(dir.path(), Arc::default())?;
    seed.db.execute_batch(
        "INSERT INTO frequency VALUES
            ('buzdxm','不在线',3,2.5,20,1),
            ('ciku','词库',1,-1.0,40,2)",
    )?;
    let index = Arc::new(Index::default());
    assert!(Database::open(dir.path(), index.clone()).is_err());
    assert_eq!(index.scores.version(), 0);
    assert!(index.scores.counts.read().unwrap().entries.is_empty());
    Ok(())
}

#[test]
fn idle_skips_both_tables_but_a_failed_sync_retries_without_a_new_commit() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    let initial = store.synced_version.unwrap();
    store
        .db
        .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "dictionary_revision" | "frequency",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))?;
    store.sync(true)?;
    assert_eq!(store.synced_version, Some(initial));
    assert!(!store.words_failed && !store.frequencies_failed);

    // An explicit refresh always attempts both reads, even at the same version.
    assert!(store.sync(false).is_err());
    assert!(store.words_failed && store.frequencies_failed);
    assert_eq!(store.synced_version, None);
    store
        .db
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    store.sync(true)?;
    assert_eq!(store.synced_version, Some(initial));
    assert!(!store.words_failed && !store.frequencies_failed);
    Ok(())
}

#[test]
fn a_commit_between_the_word_and_frequency_reads_is_seen_on_the_next_poll() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    let other = Connection::open(dir.path().join("user.db"))?;
    other.execute_batch("INSERT INTO frequency VALUES ('ciku','词库',1,1,42,1)")?;
    let mut inserted = false;
    // Preparing the second query comes after the dictionary snapshot was closed.
    store.db.authorizer(Some(move |ctx: AuthContext<'_>| {
        if !inserted
            && matches!(
                ctx.action,
                AuthAction::Read {
                    table_name: "frequency",
                    ..
                }
            )
        {
            inserted = true;
            other
                .execute_batch(
                    "BEGIN;
                 INSERT INTO custom_words VALUES ('xkhe','行鹤',0,1);
                 UPDATE dictionary_revision SET revision=1;
                 COMMIT;",
                )
                .unwrap();
        }
        Authorization::Allow
    }))?;
    store.sync(true)?;
    assert_eq!(store.frequency_revision, 1);
    assert_eq!(store.words_revision, 0);
    store.sync(true)?;
    assert_eq!(
        store.index.words.read().unwrap().get("xkhe")[0].text,
        "行鹤"
    );
    Ok(())
}

#[test]
fn a_denied_version_check_falls_back_to_sync_and_logs_only_transitions() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    store
        .db
        .authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Pragma {
                pragma_name: "data_version",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }))?;
    let other = Connection::open(dir.path().join("user.db"))?;
    for revision in 1..=2 {
        other.execute("UPDATE dictionary_revision SET revision=?1", [revision])?;
        store.sync(true)?;
        assert_eq!(store.words_revision, revision);
        assert_eq!(store.synced_version, None);
    }
    store
        .db
        .authorizer(None::<fn(AuthContext<'_>) -> Authorization>)?;
    store.sync(true)?;
    assert!(store.synced_version.is_some());
    let log = fs::read_to_string(dir.path().join("logs/xhim.log"))?;
    assert_eq!(log.matches("检查个人词库版本 ").count(), 2);
    assert!(log.contains("检查个人词库版本 OK"));
    Ok(())
}

#[test]
fn idle_clock_repair_runs_even_when_only_the_worker_wrote_to_sqlite() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    let version = store.synced_version.unwrap();
    store
        .db
        .execute_batch("INSERT INTO frequency VALUES ('ciku','词库',1,1,9223372036854775807,1)")?;
    store.sync(false)?;
    assert_eq!(store.latest_use, i64::MAX);
    assert_eq!(store.data_version(), Some(version));
    store.sync(true)?;
    assert!(store.latest_use <= now());
    assert_eq!(store.frequency_revision, 2);
    Ok(())
}

// Account for a queued selection without letting the worker split the test batch.
fn queued(store: &Database, code: &str, word: &str, time: i64) -> Selection {
    let pair = Pair::new(code, word).unwrap();
    let mut counts = store.index.scores.counts.write().unwrap();
    *counts.pending.entry(pair.clone()).or_default() += 1;
    counts.pending_total += 1;
    Selection {
        code: code.into(),
        text: word.into(),
        pair,
        time,
    }
}

#[test]
fn batch_writes_once_per_pair_and_preserves_selection_order() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    let mut reader = Database::open(dir.path(), Arc::default())?;
    store
        .db
        .execute_batch("INSERT INTO frequency VALUES ('ihda','长大',4,4,86400,1)")?;
    let day = 86_400;
    let times = [91 * day, 181 * day, 181 * day - 30, 51 * day, 141 * day];
    let mut events = vec![
        queued(&store, "ihda", "长大", times[0]),
        queued(&store, "vhda", "长大", day),
        queued(&store, "ihda", "长大", times[1]),
        queued(&store, "ihda", "长达", day),
        queued(&store, "ihda", "长大", times[2]),
        queued(&store, "ihda", "长大", times[3]),
        queued(&store, "vhda", "长大", day),
        queued(&store, "ihda", "长大", times[4]),
    ];
    let before = store.db.total_changes();
    store.flush(&mut events)?;
    assert_eq!(store.db.total_changes() - before, 3);
    let expected = times.into_iter().fold(
        Weight {
            mass: 4.,
            last: day,
        },
        Weight::selected,
    );
    reader.sync(true)?;
    let scores = reader.index.scores.counts.read().unwrap();
    assert_eq!(scores.entries.len(), 3);
    let actual = scores.entries[&Pair::new("ihda", "长大").unwrap()];
    assert_eq!((actual.mass, actual.last), (expected.mass, expected.last));
    assert_eq!(scores.entries[&Pair::new("vhda", "长大").unwrap()].mass, 2.);
    assert_eq!(scores.entries[&Pair::new("ihda", "长达").unwrap()].mass, 1.);
    let uses: i64 = store.db.query_row(
        "SELECT uses FROM frequency WHERE code='ihda' AND word='长大'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(uses, 9);
    Ok(())
}

#[test]
fn batch_retry_keeps_only_uncommitted_selections_for_the_same_pair() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Database::open(dir.path(), Arc::default())?;
    store.db.execute_batch(
        "CREATE TRIGGER reject BEFORE INSERT ON frequency WHEN EXISTS(SELECT 1 FROM frequency)
        BEGIN SELECT RAISE(ABORT,'write rejected'); END;",
    )?;
    let mut events: Vec<_> = (0..BATCH_SIZE + 3)
        .map(|_| queued(&store, "ciku", "词库", 42))
        .collect();
    let pair = events[0].pair.clone();
    let before = store.db.total_changes();
    assert!(store.flush(&mut events).is_err());
    assert_eq!(events.len(), 3);
    {
        let counts = store.index.scores.counts.read().unwrap();
        assert_eq!(counts.pending_total, 3);
        assert_eq!(counts.pending[&pair], 3);
    }
    store.db.execute_batch("DROP TRIGGER reject")?;
    store.flush(&mut events)?;
    assert_eq!(store.db.total_changes() - before, 2);
    let uses: i64 = store
        .db
        .query_row("SELECT uses FROM frequency", [], |r| r.get(0))?;
    assert_eq!(uses, BATCH_SIZE as i64 + 3);
    let counts = store.index.scores.counts.read().unwrap();
    assert_eq!(counts.pending_total, 0);
    assert!(counts.pending.is_empty());
    Ok(())
}
