use super::{Command, Dictionary, Index, Pair, Selection, Word, validate};
use crate::frequency::Weight;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};

pub(super) struct Database {
    db: Connection,
    index: Arc<Index>,
    words_revision: i64,
    frequency_revision: i64,
}

impl Database {
    pub fn open(root: &Path, index: Arc<Index>) -> Result<Self> {
        fs::create_dir_all(root)?;
        let db = Connection::open(root.join("user.db"))?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "
            PRAGMA journal_mode=WAL;
            BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS custom_words (
                code TEXT PRIMARY KEY, word TEXT NOT NULL, learned INTEGER NOT NULL,
                revision INTEGER NOT NULL UNIQUE
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS dictionary_revision (
                id INTEGER PRIMARY KEY CHECK (id=1), revision INTEGER NOT NULL, last_removal INTEGER NOT NULL
            );
            INSERT OR IGNORE INTO dictionary_revision VALUES (1,0,0);
            CREATE TABLE IF NOT EXISTS frequency (
                code TEXT NOT NULL, word TEXT NOT NULL, uses INTEGER NOT NULL,
                mass REAL NOT NULL, last_used INTEGER NOT NULL, revision INTEGER NOT NULL UNIQUE,
                PRIMARY KEY(code,word)
            ) WITHOUT ROWID;
            COMMIT;",
        )?;
        let mut store = Self {
            db,
            index,
            words_revision: -1,
            frequency_revision: 0,
        };
        store.sync(true)?;
        Ok(store)
    }

    // Only this worker edits the index. Reuse unshared maps; when a preedit
    // still references an old snapshot, copy it without blocking a new one.
    fn update_words(index: &Index, change: impl FnOnce(&mut Dictionary)) {
        let mut current = index.words.write().unwrap();
        if Arc::strong_count(&current.entries) == 1 && Arc::strong_count(&current.learned) == 1 {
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
        let mut stmt =
            db.prepare_cached("SELECT code,word,learned FROM custom_words WHERE revision>?")?;
        let mut rows = stmt.query([if reset { 0 } else { *seen }])?;
        let mut words = Dictionary::default();
        let mut delta = Vec::new();
        while let Some(row) = rows.next()? {
            let word = Word {
                code: row.get(0)?,
                text: row.get(1)?,
                learned: row.get(2)?,
            };
            validate(&word.code, &word.text)?;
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

    fn edit(&mut self, old: Option<Word>, new: Option<Word>) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::sync_words(&tx, &self.index, &mut self.words_revision)?;
        let revision = self.words_revision + 1;
        if let Some(old) = &old {
            ensure!(
                tx.execute(
                    "DELETE FROM custom_words WHERE code=? AND word=? AND learned=?",
                    params![old.code, old.text, old.learned]
                )? == 1,
                "词条已更新，请重新打开自定义词后操作"
            );
        }
        if let Some(word) = &new {
            let changed = tx.execute(
                "INSERT INTO custom_words VALUES (?1,?2,?3,?4)
                ON CONFLICT(code) DO UPDATE SET word=excluded.word, revision=excluded.revision
                WHERE ?3 AND learned AND word!=excluded.word",
                params![word.code, word.text, word.learned, revision],
            )?;
            if changed == 0 {
                ensure!(
                    word.learned,
                    "按键 {} 已有首选词，请在自定义词列表中编辑",
                    word.code
                );
                return Ok(false);
            }
        }
        let removed = old
            .as_ref()
            .is_some_and(|w| new.as_ref().is_none_or(|n| n.code != w.code));
        tx.execute(
            "UPDATE dictionary_revision SET revision=?1,
            last_removal=CASE WHEN ?2 THEN ?1 ELSE last_removal END WHERE id=1",
            params![revision, removed],
        )?;
        tx.commit()?;
        self.words_revision = revision;
        Self::update_words(&self.index, |snapshot| {
            if let Some(old) = old {
                Arc::make_mut(&mut snapshot.entries).remove(&old.code);
                Arc::make_mut(&mut snapshot.learned).remove(&old.code);
            }
            if let Some(word) = new {
                snapshot.insert(word);
            }
        });
        Ok(true)
    }

    fn sync(&mut self, startup: bool) -> Result<()> {
        let tx = self.db.transaction()?;
        Self::sync_words(&tx, &self.index, &mut self.words_revision)?;
        let scores = &self.index.scores;
        if startup {
            let size: i64 = tx.query_row("SELECT count(*) FROM frequency", [], |r| r.get(0))?;
            scores
                .counts
                .write()
                .unwrap()
                .entries
                .try_reserve(usize::try_from(size)?)?;
        }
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
            let pair = Pair::new(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
            let weight = Weight {
                mass: row.get(2)?,
                last: row.get(3)?,
            };
            ensure!(
                weight.mass.is_finite() && weight.mass >= 0.,
                "个人词频数据无效"
            );
            if let Some(pair) = pair {
                let mut counts = scores.counts.write().unwrap();
                if !counts.pending.contains_key(&pair) {
                    counts.entries.insert(pair, weight);
                    scores.changed();
                }
            }
            self.frequency_revision = self.frequency_revision.max(row.get(4)?);
        }
        Ok(())
    }

    fn persist(&mut self, batch: &[Selection]) -> Result<()> {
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
                "INSERT INTO frequency VALUES(?,?,1,?,?,?)
                ON CONFLICT(code,word) DO UPDATE SET uses=uses+1, mass=excluded.mass,
                last_used=excluded.last_used, revision=excluded.revision",
            )?;
            for event in batch {
                let old = get
                    .query_row(params![event.code, event.text], |r| {
                        Ok(Weight {
                            mass: r.get(0)?,
                            last: r.get(1)?,
                        })
                    })
                    .optional()?
                    .unwrap_or_default();
                let weight = old.selected(event.time);
                revision += 1;
                put.execute(params![
                    event.code,
                    event.text,
                    weight.mass,
                    weight.last,
                    revision
                ])?;
            }
        }
        tx.commit()?;
        let mut counts = self.index.scores.counts.write().unwrap();
        for event in batch {
            if let Some(n) = counts.pending.get_mut(&event.pair) {
                *n -= 1;
                if *n == 0 {
                    counts.pending.remove(&event.pair);
                }
            }
        }
        Ok(())
    }

    pub fn run(mut self, rx: Receiver<Command>) {
        let mut pending = Vec::new();
        let mut next = None;
        loop {
            let cmd = next
                .take()
                .map(Ok)
                .unwrap_or_else(|| rx.recv_timeout(Duration::from_millis(500)));
            let mut reply = None;
            match cmd {
                Ok(Command::Select(event)) => {
                    pending.push(event);
                    while pending.len() < 128 {
                        match rx.try_recv() {
                            Ok(Command::Select(event)) => pending.push(event),
                            Ok(edit) => {
                                next = Some(edit);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }
                Ok(Command::Edit(None, None, tx)) => reply = Some(tx),
                Ok(Command::Edit(old, new, tx)) => {
                    let _ = tx.send(self.edit(old, new));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    if !pending.is_empty() {
                        let _ = self.persist(&pending);
                    }
                    return;
                }
            }
            let result = (|| {
                if !pending.is_empty() {
                    self.persist(&pending)?;
                    pending.clear();
                }
                self.sync(false)
            })();
            if let Some(tx) = reply {
                let _ = tx.send(result.map(|_| false));
            }
        }
    }
}
