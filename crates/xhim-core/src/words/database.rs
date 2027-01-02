#[cfg(test)]
mod tests;

use super::{Command, Dictionary, Index, Pair, PersonalError, Selection, Word, validate};
use crate::{
    diagnostics::record,
    frequency::{CLOCK_TOLERANCE, Lengths, Weight, now},
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

const SCHEMA_VERSION: i32 = 2;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
const BATCH_SIZE: usize = 128;

pub(super) struct Database {
    db: Connection,
    root: PathBuf,
    index: Arc<Index>,
    words_revision: i64,
    frequency_revision: i64,
    latest_use: i64,
    synced_version: Option<i64>,
    version_failed: bool,
    words_failed: bool,
    frequencies_failed: bool,
}

impl Database {
    pub fn open(root: &Path, index: Arc<Index>) -> Result<Self> {
        fs::create_dir_all(root)?;
        let mut db = Connection::open(root.join("user.db"))?;
        db.busy_timeout(WRITE_TIMEOUT)?;
        Self::initialize(&mut db)?;
        let mut store = Self {
            db,
            root: root.to_owned(),
            index,
            words_revision: -1,
            frequency_revision: 0,
            latest_use: 0,
            synced_version: None,
            version_failed: false,
            words_failed: false,
            frequencies_failed: false,
        };
        let version = store.data_version();
        store.refresh_words()?;
        store.sync_frequencies(true)?;
        store.synced_version = version;
        Ok(store)
    }

    fn schema_ready(db: &Connection) -> Result<bool> {
        let version: i32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match version {
            SCHEMA_VERSION => Ok(true),
            0 | 1 => Ok(false),
            _ => Err(PersonalError("不支持的个人词库版本").into()),
        }
    }

    fn initialize(db: &mut Connection) -> Result<()> {
        // Switching to WAL requires an exclusive lock outside a transaction.
        // Concurrent first opens can get SQLITE_BUSY without a busy-handler call.
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let mode: String = loop {
            if Self::schema_ready(db)? {
                return Ok(());
            }
            match db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0)) {
                Ok(mode) => break mode,
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        };
        ensure!(mode == "wal", PersonalError("个人词库无法启用 WAL"));
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another process may have initialized the file while we waited for the writer.
        if !Self::schema_ready(&tx)? {
            // Upgrade the released single-word schema in the same transaction as
            // the version change. A failed copy leaves the old dictionary intact.
            let existing = tx.table_exists(None, "custom_words")?;
            if existing {
                tx.execute_batch("ALTER TABLE custom_words RENAME TO previous_custom_words")?;
            }
            tx.execute_batch(
                "CREATE TABLE custom_words (
                    code TEXT NOT NULL COLLATE NOCASE, word TEXT NOT NULL, learned INTEGER NOT NULL,
                    revision INTEGER NOT NULL UNIQUE, PRIMARY KEY(code,word)
                ) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS dictionary_revision (
                    id INTEGER PRIMARY KEY CHECK (id=1), revision INTEGER NOT NULL, last_removal INTEGER NOT NULL
                );
                INSERT OR IGNORE INTO dictionary_revision VALUES (1,0,0);
                CREATE TABLE IF NOT EXISTS frequency (
                    code TEXT NOT NULL, word TEXT NOT NULL, uses INTEGER NOT NULL,
                    mass REAL NOT NULL, last_used INTEGER NOT NULL, revision INTEGER NOT NULL UNIQUE,
                    PRIMARY KEY(code,word)
                ) WITHOUT ROWID;",
            )?;
            if existing {
                tx.execute_batch(
                    "INSERT INTO custom_words SELECT code,word,learned,revision FROM previous_custom_words;
                     DROP TABLE previous_custom_words",
                )?;
            }
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    // Only this worker edits the index. Reuse unshared maps; when a preedit
    // still references an old snapshot, copy it without blocking a new one.
    fn update_words(index: &Index, change: impl FnOnce(&mut Dictionary)) {
        let mut current = index.words.write().unwrap();
        if Arc::strong_count(&current.entries) == 1 {
            change(&mut current);
        } else {
            let mut copy = current.clone();
            drop(current);
            change(&mut copy);
            *index.words.write().unwrap() = copy;
        }
    }

    // Additions and corrections have a revision index. After a deletion in
    // another process, rebuild off the typing path instead of keeping tombstones.
    fn sync_words(db: &Connection, index: &Index, seen: &mut i64) -> Result<()> {
        let (latest, removed): (i64, i64) = db.query_row(
            "SELECT revision,last_removal FROM dictionary_revision WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if *seen == latest {
            return Ok(());
        }
        let reset = *seen < removed;
        let mut stmt = db.prepare_cached(
            "SELECT code,word,learned FROM custom_words WHERE revision>? ORDER BY revision",
        )?;
        let mut rows = stmt.query([if reset { 0 } else { *seen }])?;
        let mut words = Dictionary::default();
        let mut delta = Vec::new();
        while let Some(row) = rows.next()? {
            let mut word = Word {
                code: row.get(0)?,
                text: row.get(1)?,
                learned: row.get(2)?,
            };
            word.code.make_ascii_lowercase();
            validate(&word.code, &word.text).map_err(|_| PersonalError("自定义词数据无效"))?;
            if reset {
                words.insert(word);
            } else {
                delta.push(word);
            }
        }
        if reset {
            let previous = std::mem::replace(&mut *index.words.write().unwrap(), words);
            drop(previous);
        } else {
            Self::update_words(index, |snapshot| {
                for word in delta {
                    snapshot.insert(word);
                }
            });
        }
        *seen = latest;
        Ok(())
    }

    fn edit(&mut self, old: Option<Word>, new: &[Word]) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::sync_words(&tx, &self.index, &mut self.words_revision)?;
        if let Some(old) = &old {
            ensure!(
                tx.execute(
                    "DELETE FROM custom_words WHERE code=? AND word=? AND learned=?",
                    params![old.code, old.text, old.learned]
                )? == 1,
                "词条已更新，请重新打开自定义词后操作"
            );
        }
        let mut added = Vec::new();
        let mut revision = self.words_revision;
        for word in new {
            let changed = tx.execute(
                "INSERT INTO custom_words VALUES (?1,?2,?3,?4)
                ON CONFLICT(code,word) DO NOTHING",
                params![word.code, word.text, word.learned, revision + 1],
            )?;
            if changed == 0 {
                ensure!(word.learned, "相同按键和内容的词条已存在");
                continue;
            }
            revision += 1;
            added.push(word);
        }
        if added.is_empty() {
            if old.is_none() {
                return Ok(false);
            }
            revision += 1;
        }
        tx.execute(
            "UPDATE dictionary_revision SET revision=?1,
            last_removal=CASE WHEN ?2 THEN ?1 ELSE last_removal END WHERE id=1",
            params![revision, old.is_some()],
        )?;
        tx.commit()?;
        self.words_revision = revision;
        Self::update_words(&self.index, |snapshot| {
            if let Some(old) = old {
                snapshot.remove(&old);
            }
            for word in added {
                snapshot.insert(word.clone());
            }
        });
        Ok(true)
    }

    // The front of the shared queue corresponds to Learn commands already
    // received. Entries after this prefix were posted after the current edit.
    fn flush_words(&mut self, ready: &mut usize) -> Result<()> {
        while *ready > 0 {
            let n = (*ready).min(BATCH_SIZE);
            let batch: Vec<_> = self
                .index
                .pending_words
                .lock()
                .unwrap()
                .iter()
                .take(n)
                .cloned()
                .collect();
            self.edit(None, &batch)?;
            self.index.pending_words.lock().unwrap().drain(..n);
            *ready -= n;
        }
        Ok(())
    }

    fn explicit_edit(
        &mut self,
        old: Option<Word>,
        new: Option<Word>,
        ready: &mut usize,
    ) -> Result<bool> {
        let pending = old.as_ref().and_then(|old| {
            self.index
                .pending_words
                .lock()
                .unwrap()
                .iter()
                .take(*ready)
                .position(|w| w.code == old.code && w.text == old.text)
        });
        // A just-created word can be deleted even while the database is busy.
        // Cancel a deferred insert only after a replacement has succeeded.
        let old = old.filter(|w| {
            pending.is_none()
                || !w.learned
                || self
                    .index
                    .words
                    .read()
                    .unwrap()
                    .find(&w.code, &w.text)
                    .is_some()
        });
        let changed = if old.is_none() && new.is_none() {
            true
        } else {
            self.edit(old, new.as_slice())?
        };
        if let Some(i) = pending {
            self.index.pending_words.lock().unwrap().remove(i);
            *ready -= 1;
        }
        Ok(changed)
    }

    fn data_version(&mut self) -> Option<i64> {
        let result = self
            .db
            .prepare_cached("PRAGMA main.data_version")
            .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
            .map_err(anyhow::Error::from);
        report(
            &self.root,
            "检查个人词库版本",
            &mut self.version_failed,
            &result,
        );
        result.ok()
    }

    fn sync(&mut self, idle: bool) -> Result<()> {
        // Sample before both reads. A concurrent commit must be visible to the
        // next poll, even if it came between the two snapshots.
        let version = if idle {
            let observed = self.data_version();
            if observed.is_some()
                && observed == self.synced_version
                && self.latest_use <= now().saturating_add(CLOCK_TOLERANCE)
            {
                return Ok(());
            }
            observed
        } else {
            // Commands and local flushes always sync. SQLite only changes
            // data_version for commits made on other connections.
            self.synced_version
        };

        // A failed frequency write must not hide another process's edits.
        let words = self.refresh_words();
        report(&self.root, "同步自定义词", &mut self.words_failed, &words);
        let frequencies = self.sync_frequencies(false);
        report(
            &self.root,
            "同步词频",
            &mut self.frequencies_failed,
            &frequencies,
        );
        self.synced_version = if words.is_ok() && frequencies.is_ok() {
            version
        } else {
            None
        };
        words
    }

    fn refresh_words(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::sync_words(&tx, &self.index, &mut self.words_revision)
    }

    fn sync_frequencies(&mut self, startup: bool) -> Result<()> {
        let time = now();
        let limit = time.saturating_add(CLOCK_TOLERANCE);
        if self.latest_use > limit {
            // Only a clock rollback warrants a scan. Give corrected rows fresh
            // revisions so other processes and existing sessions see the same epoch.
            self.db.execute(
                "WITH fixes AS MATERIALIZED (
                    SELECT revision, (SELECT MAX(revision) FROM frequency)
                        + ROW_NUMBER() OVER () AS next FROM frequency WHERE last_used > ?1
                 )
                 UPDATE frequency SET last_used=?2, revision=fixes.next
                    FROM fixes WHERE frequency.revision=fixes.revision",
                params![limit, time],
            )?;
            self.latest_use = time;
        }
        let tx = self.db.transaction()?;
        let scores = &self.index.scores;
        // Build the final map before exposing it to sessions. A failed scan
        // discards it without changing the shared index or its version.
        let mut initial = if startup {
            let size: i64 = tx.query_row("SELECT count(*) FROM frequency", [], |r| r.get(0))?;
            let mut entries = HashMap::new();
            entries.try_reserve(usize::try_from(size)?)?;
            Some((entries, Lengths::default()))
        } else {
            None
        };
        // Initial load scans the primary table in storage order. Subsequent
        // reads seek the revision index and touch only changed pairs.
        let mut stmt = tx.prepare_cached(if startup {
            "SELECT code,word,mass,last_used,revision FROM frequency"
        } else {
            "SELECT code,word,mass,last_used,revision FROM frequency WHERE revision>? ORDER BY revision"
        })?;
        let mut rows = if startup {
            stmt.query([])?
        } else {
            stmt.query([self.frequency_revision])?
        };
        while let Some(row) = rows.next()? {
            let code = row.get_ref(0)?.as_str()?;
            let text = row.get_ref(1)?.as_str()?;
            let pair = Pair::stored(code, text);
            let weight = Weight {
                mass: row.get(2)?,
                last: row.get(3)?,
            };
            ensure!(
                weight.mass.is_finite() && weight.mass >= 0.,
                PersonalError("个人词频权重无效")
            );
            self.latest_use = self.latest_use.max(weight.last);
            self.frequency_revision = self.frequency_revision.max(row.get(4)?);
            let Some(pair) = pair else { continue };
            if let Some((entries, lengths)) = &mut initial {
                lengths.insert(code);
                entries.insert(pair, weight);
                continue;
            }
            // During incremental sync, never hold the lock across a SQLite read.
            let mut counts = scores.counts.write().unwrap();
            if !counts.pending.contains_key(&pair) {
                counts.lengths.insert(code);
                counts.entries.insert(pair, weight);
                scores.changed();
            }
        }
        if let Some((entries, lengths)) = initial.filter(|(map, _)| !map.is_empty()) {
            let mut counts = scores.counts.write().unwrap();
            counts.entries = entries;
            counts.lengths = lengths;
            scores.changed();
        }
        Ok(())
    }

    fn persist(&mut self, batch: &mut [Selection]) -> Result<()> {
        // Group before taking the SQLite write lock. Stable order matters for
        // decay and clock corrections, even when timestamps go backwards.
        batch.sort_by(|a, b| a.pair.cmp(&b.pair));
        let groups = || batch.chunk_by(|a, b| a.pair == b.pair);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut revision: i64 =
            tx.query_row("SELECT coalesce(max(revision),0) FROM frequency", [], |r| {
                r.get(0)
            })?;
        {
            let mut get =
                tx.prepare_cached("SELECT mass,last_used FROM frequency WHERE code=? AND word=?")?;
            let mut put = tx.prepare_cached(
                "INSERT INTO frequency VALUES(?,?,?,?,?,?)
                ON CONFLICT(code,word) DO UPDATE SET uses=uses+excluded.uses, mass=excluded.mass,
                last_used=excluded.last_used, revision=excluded.revision",
            )?;
            let time = now();
            for group in groups() {
                let key = &group[0];
                let old = get
                    .query_row(params![key.code, key.text], |r| {
                        Ok(Weight {
                            mass: r.get(0)?,
                            last: r.get(1)?,
                        })
                    })
                    .optional()?
                    .unwrap_or_default();
                let weight = group
                    .iter()
                    .fold(old, |weight, event| weight.selected(event.time.min(time)));
                revision += 1;
                put.execute(params![
                    key.code,
                    key.text,
                    group.len() as i64,
                    weight.mass,
                    weight.last,
                    revision
                ])?;
            }
        }
        tx.commit()?;
        let mut counts = self.index.scores.counts.write().unwrap();
        counts.pending_total -= batch.len();
        for group in groups() {
            let pair = &group[0].pair;
            if let Some(n) = counts.pending.get_mut(pair) {
                *n -= group.len();
                if *n == 0 {
                    counts.pending.remove(pair);
                }
            }
        }
        Ok(())
    }

    fn flush(&mut self, pending: &mut Vec<Selection>) -> Result<()> {
        while !pending.is_empty() {
            let n = pending.len().min(BATCH_SIZE);
            self.persist(&mut pending[..n])?;
            pending.drain(..n);
        }
        Ok(())
    }

    // Short write attempts keep the worker responsive to edits. On exit, give
    // each remaining queue a final attempt with the normal timeout.
    fn try_write(&mut self, write: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.db.busy_timeout(Duration::from_millis(50))?;
        let result = write(self);
        self.db.busy_timeout(WRITE_TIMEOUT)?;
        result
    }

    pub fn run(mut self, rx: Receiver<Command>) {
        let mut pending = Vec::new();
        let mut ready = 0;
        let mut selections = Retry::default();
        let mut words = Retry::default();
        let mut next = None;
        loop {
            let cmd = next
                .take()
                .map(Ok)
                .unwrap_or_else(|| rx.recv_timeout(POLL_INTERVAL));
            let mut reply = None;
            let mut idle = false;
            match cmd {
                Ok(cmd @ (Command::Select(_) | Command::Learn)) => {
                    for event in std::iter::once(cmd).chain(rx.try_iter()).take(BATCH_SIZE) {
                        match event {
                            Command::Select(event) => pending.push(event),
                            Command::Learn => ready += 1,
                            edit => {
                                next = Some(edit);
                                break;
                            }
                        }
                    }
                }
                Ok(Command::Edit(None, None, done)) => reply = Some(done),
                Ok(Command::Edit(old, new, done)) => {
                    done(self.explicit_edit(old, new, &mut ready));
                    if ready == 0 {
                        words.reset();
                    }
                }
                Err(RecvTimeoutError::Timeout) => idle = true,
                Err(RecvTimeoutError::Disconnected) => {
                    let saved = self.flush_words(&mut ready);
                    words.finish(&self.root, "退出时写入自动词条", "写入自动词条", &saved);
                    let saved = self.flush(&mut pending);
                    selections.finish(&self.root, "退出时写入词频", "写入词频", &saved);
                    return;
                }
            }
            if ready > 0 && words.due() {
                idle = false;
                let result = self.try_write(|db| db.flush_words(&mut ready));
                words.update(&self.root, "写入自动词条", &result);
            }
            if !pending.is_empty() && selections.due() {
                idle = false;
                let result = self.try_write(|db| db.flush(&mut pending));
                selections.update(&self.root, "写入词频", &result);
            }
            let words = self.sync(idle);
            if let Some(done) = reply {
                done(
                    words
                        .map(|_| false)
                        .map_err(|e| PersonalError::classify(&e).into()),
                );
            }
        }
    }
}

// Keep the two retry schedules independent. A failure in the frequency table
// must not prevent new custom words from being saved and vice versa.
#[derive(Default)]
struct Retry {
    next: Option<(Instant, Duration)>,
    failed: bool,
}

impl Retry {
    fn due(&self) -> bool {
        self.next.is_none_or(|(due, _)| Instant::now() >= due)
    }

    fn reset(&mut self) {
        self.next = None;
    }

    fn update(&mut self, root: &Path, operation: &'static str, result: &Result<()>) {
        report(root, operation, &mut self.failed, result);
        self.next = result.as_ref().err().map(|_| {
            let delay = self.next.map_or(POLL_INTERVAL, |(_, previous)| {
                (previous * 2).min(MAX_RETRY_DELAY)
            });
            (Instant::now() + delay, delay)
        });
    }

    fn finish(
        &self,
        root: &Path,
        exit: &'static str,
        operation: &'static str,
        result: &Result<()>,
    ) {
        if let Err(e) = result {
            record(root, exit, Some(PersonalError::classify(e).0));
        } else if self.failed {
            record(root, operation, None);
        }
    }
}

// A poll or retry can run on every selection. Only log state changes.
fn report<T>(root: &Path, operation: &'static str, failed: &mut bool, result: &Result<T>) {
    if *failed != result.is_err() {
        *failed = result.is_err();
        let reason = result.as_ref().err().map(|e| PersonalError::classify(e).0);
        record(root, operation, reason);
    }
}
