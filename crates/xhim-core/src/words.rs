//! Local custom words and frequency learning shared by native clients.
mod database;
mod error;
pub use error::PersonalError;
#[cfg(test)]
mod tests;
use crate::{
    Session,
    frequency::{Frequencies, Pair, now},
};
use anyhow::{Context, Result, ensure};
use database::Database;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
};

pub fn user_dir() -> Result<PathBuf, PersonalError> {
    let root = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("HOME"))
            .ok_or(PersonalError::DIRECTORY)?,
    );
    if !root.is_absolute() {
        return Err(PersonalError::DIRECTORY);
    }
    Ok(root.join("xhim"))
}

pub fn validate(code: &str, text: &str) -> Result<()> {
    ensure!(super::is_code(code), "请输入 1–64 个字母或数字");
    ensure!(!text.trim().is_empty(), "请输入首选词");
    ensure!(
        !text.contains(['\r', '\n', '\t', '\0']) && text.chars().count() <= 128,
        "首选词应为单行，最多 128 个字"
    );
    Ok(())
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Dictionary {
    pub entries: Arc<BTreeMap<String, String>>,
    learned: Arc<BTreeSet<String>>,
}

impl Dictionary {
    pub fn is_learned(&self, key: &str) -> bool {
        self.learned.contains(key)
    }

    fn original(&self, code: &str) -> Result<Word> {
        Ok(Word {
            code: code.into(),
            text: self.entries.get(code).context("原词条不存在")?.clone(),
            learned: self.is_learned(code),
        })
    }

    fn insert(&mut self, word: Word) {
        if word.learned {
            Arc::make_mut(&mut self.learned).insert(word.code.clone());
        } else {
            Arc::make_mut(&mut self.learned).remove(&word.code);
        }
        Arc::make_mut(&mut self.entries).insert(word.code, word.text);
    }
}

struct Word {
    code: String,
    text: String,
    learned: bool,
}

// Includes both the channel and batches held by the SQLite worker.
const MAX_PENDING_SELECTIONS: usize = 1024;

struct Selection {
    code: String,
    text: String,
    pair: Pair,
    time: i64,
}

type EditDone = Box<dyn FnOnce(Result<bool>) + Send>;

enum Command {
    Select(Selection),
    // Both None requests a dictionary refresh, even during a frequency retry.
    Edit(Option<Word>, Option<Word>, EditDone),
}

#[derive(Default)]
struct Index {
    words: RwLock<Dictionary>,
    scores: Arc<Frequencies>,
}

/// One worker owns the database connection. Composition threads only take
/// in-memory snapshots. The last owner retries outstanding writes once on exit.
pub struct Personal {
    index: Arc<Index>,
    queue: Option<Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

impl Personal {
    pub fn open(root: &Path) -> Result<Arc<Self>, PersonalError> {
        Self::try_open(root).map_err(|error| {
            let fault = PersonalError::classify(&error);
            crate::diagnostics::record(root, "打开 user.db", Some(fault.0));
            fault
        })
    }

    fn try_open(root: &Path) -> Result<Arc<Self>> {
        let index = Arc::new(Index::default());
        let database = Database::open(root, index.clone())?;
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("xhim-personal".into())
            .spawn(move || database.run(rx))
            .map_err(|_| PersonalError("无法启动个人词库工作线程"))?;
        Ok(Arc::new(Self {
            index,
            queue: Some(tx),
            worker: Some(worker),
        }))
    }

    pub fn words(&self) -> Dictionary {
        self.index.words.read().unwrap().clone()
    }

    pub fn session(&self) -> Session {
        let mut session = Session::default().with_frequencies(self.index.scores.clone());
        session.set_words(self.words());
        session
    }

    fn queue_edit(&self, old: Option<Word>, new: Option<Word>, done: EditDone) -> Result<()> {
        self.queue
            .as_ref()
            .unwrap()
            .send(Command::Edit(old, new, done))
            .map_err(|_| anyhow::anyhow!("个人词库不可用"))
    }

    fn edit(&self, old: Option<Word>, new: Option<Word>) -> Result<bool> {
        let (tx, rx) = mpsc::channel();
        self.queue_edit(
            old,
            new,
            Box::new(move |result| {
                let _ = tx.send(result);
            }),
        )?;
        rx.recv().context("个人词库不可用")?
    }

    /// Read external word edits. Success does not guarantee frequency durability.
    pub fn refresh(&self) -> Result<Dictionary> {
        self.edit(None, None)?;
        Ok(self.words())
    }

    pub fn save(
        &self,
        snapshot: &Dictionary,
        original: Option<&str>,
        code: &str,
        text: &str,
    ) -> Result<()> {
        validate(code, text)?;
        let old = original.map(|key| snapshot.original(key)).transpose()?;
        self.edit(
            old,
            Some(Word {
                code: code.to_ascii_lowercase(),
                text: text.into(),
                learned: false,
            }),
        )?;
        Ok(())
    }

    /// The popup also services the editor's IPC. Only post a notification
    /// from this callback, which runs on the SQLite worker after the edit.
    #[cfg(windows)]
    pub fn remove_async(
        &self,
        snapshot: &Dictionary,
        code: &str,
        done: impl FnOnce(bool) + Send + 'static,
    ) -> Result<()> {
        self.queue_edit(
            Some(snapshot.original(code)?),
            None,
            Box::new(move |result| done(result.is_ok())),
        )
    }

    pub fn remove(&self, snapshot: &Dictionary, code: &str) -> Result<()> {
        self.edit(Some(snapshot.original(code)?), None)?;
        Ok(())
    }

    pub fn learn(&self, code: &str, text: &str) -> Result<bool> {
        validate(code, text)?;
        self.edit(
            None,
            Some(Word {
                code: code.to_ascii_lowercase(),
                text: text.into(),
                learned: true,
            }),
        )
    }

    /// Called only after the host acknowledged an explicit alternative.
    pub fn record(&self, code: &str, text: &str) {
        let Some(pair) = Pair::new(code, text) else {
            return;
        };
        // Reserve space before allocating or changing the local ranking. The worker
        // takes this same lock after commit, so it cannot acknowledge a send early.
        let scores = &self.index.scores;
        let mut counts = scores.counts.write().unwrap();
        if counts.pending_total >= MAX_PENDING_SELECTIONS {
            return;
        }
        let time = now();
        let event = Selection {
            code: code.into(),
            text: text.into(),
            pair: pair.clone(),
            time,
        };
        let queue = self.queue.as_ref().unwrap();
        if queue.send(Command::Select(event)).is_err() {
            return;
        }
        counts.lengths.insert(code);
        let weight = counts.entries.entry(pair.clone()).or_default();
        *weight = weight.selected(time);
        *counts.pending.entry(pair).or_default() += 1;
        counts.pending_total += 1;
        scores.changed();
    }
}

impl Drop for Personal {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
