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
    collections::{BTreeMap, VecDeque},
    ops::Bound,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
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
    ensure!(!text.trim().is_empty(), "请输入词条内容");
    ensure!(
        !text.contains(['\r', '\n', '\t', '\0']) && text.chars().count() <= 128,
        "词条内容应为单行，最多 128 个字"
    );
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub text: String,
    pub learned: bool,
}

/// Each bucket keeps insertion order as the stable tie break for equal scores.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Dictionary {
    entries: Arc<BTreeMap<String, Vec<Entry>>>,
    // Only a reader's snapshot has these buckets. Never clone the entire
    // committed dictionary on a key event while a write is awaiting retry.
    pending: BTreeMap<String, Vec<Entry>>,
}

impl Dictionary {
    pub fn get(&self, code: &str) -> &[Entry] {
        self.pending
            .get(code)
            .or_else(|| self.entries.get(code))
            .map_or(&[], Vec::as_slice)
    }

    pub fn find(&self, code: &str, text: &str) -> Option<(&str, &Entry)> {
        let (code, group) = self
            .pending
            .get_key_value(code)
            .or_else(|| self.entries.get_key_value(code))?;
        Some((code, group.iter().find(|item| item.text == text)?))
    }

    // Merge in key order for both the settings list and prefix completions.
    pub(super) fn groups(
        &self,
        start: Bound<&str>,
    ) -> impl Iterator<Item = (&String, &Vec<Entry>)> {
        let range = (start, Bound::Unbounded);
        let mut stored = self.entries.range::<str, _>(range).peekable();
        let mut pending = self.pending.range::<str, _>(range).peekable();
        std::iter::from_fn(move || {
            if let (Some((a, _)), Some((b, _))) = (stored.peek(), pending.peek()) {
                if a == b {
                    stored.next();
                    return pending.next();
                }
                if b < a {
                    return pending.next();
                }
            }
            stored.next().or_else(|| pending.next())
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.groups(Bound::Unbounded)
            .flat_map(|(key, group)| group.iter().map(move |entry| (key.as_str(), entry)))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.pending.is_empty()
    }

    fn preview(&mut self, word: &Word) {
        if self.find(&word.code, &word.text).is_some() {
            return;
        }
        let group = self
            .pending
            .entry(word.code.clone())
            .or_insert_with(|| self.entries.get(&word.code).cloned().unwrap_or_default());
        group.push(Entry {
            text: word.text.clone(),
            learned: true,
        });
    }

    fn original(&self, code: &str, text: &str) -> Result<Word> {
        let (code, entry) = self.find(code, text).context("原词条不存在")?;
        Ok(Word {
            code: code.into(),
            text: entry.text.clone(),
            learned: entry.learned,
        })
    }

    fn insert(&mut self, word: Word) {
        Arc::make_mut(&mut self.entries)
            .entry(word.code)
            .or_default()
            .push(Entry {
                text: word.text,
                learned: word.learned,
            });
    }

    fn remove(&mut self, word: &Word) {
        let entries = Arc::make_mut(&mut self.entries);
        if let Some(group) = entries.get_mut(&word.code) {
            group.retain(|item| item.text != word.text);
            if group.is_empty() {
                entries.remove(&word.code);
            }
        }
    }
}

impl FromIterator<(String, String)> for Dictionary {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(words: T) -> Self {
        let mut dictionary = Self::default();
        for (mut code, text) in words {
            code.make_ascii_lowercase();
            if dictionary.find(&code, &text).is_none() {
                dictionary.insert(Word {
                    code,
                    text,
                    learned: false,
                });
            }
        }
        dictionary
    }
}

#[derive(Clone)]
struct Word {
    code: String,
    text: String,
    learned: bool,
}

// Includes both the channel and batches held by the SQLite worker.
const MAX_PENDING_SELECTIONS: usize = 1024;
const MAX_PENDING_WORDS: usize = 1024;

struct Selection {
    code: String,
    text: String,
    pair: Pair,
    time: i64,
}

type EditDone = Box<dyn FnOnce(Result<bool>) + Send>;

enum Command {
    Select(Selection),
    // Authorizes the worker to persist one more entry from pending_words.
    Learn,
    // Both None requests a dictionary refresh, even during a frequency retry.
    Edit(Option<Word>, Option<Word>, EditDone),
}

#[derive(Default)]
struct Index {
    words: RwLock<Dictionary>,
    pending_words: Mutex<VecDeque<Word>>,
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
        let pending = self.index.pending_words.lock().unwrap();
        let mut snapshot = self.index.words.read().unwrap().clone();
        for word in pending.iter() {
            snapshot.preview(word);
        }
        snapshot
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
        original: Option<(&str, &str)>,
        code: &str,
        text: &str,
    ) -> Result<()> {
        validate(code, text)?;
        let old = original
            .map(|(key, word)| snapshot.original(key, word))
            .transpose()?;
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
        text: &str,
        done: impl FnOnce(bool) + Send + 'static,
    ) -> Result<()> {
        self.queue_edit(
            Some(snapshot.original(code, text)?),
            None,
            Box::new(move |result| done(result.is_ok())),
        )
    }

    pub fn remove(&self, snapshot: &Dictionary, code: &str, text: &str) -> Result<()> {
        self.edit(Some(snapshot.original(code, text)?), None)?;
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

    /// Admit a confirmed automatic word without waiting for SQLite. Explicit
    /// editor operations still report whether their transaction committed.
    pub fn queue_learn(&self, code: &str, text: &str) -> Result<bool> {
        validate(code, text)?;
        let code = code.to_ascii_lowercase();
        let mut pending = self.index.pending_words.lock().unwrap();
        if self.index.words.read().unwrap().find(&code, text).is_some()
            || pending
                .iter()
                .any(|word| word.code == code && word.text == text)
        {
            return Ok(false);
        }
        ensure!(pending.len() < MAX_PENDING_WORDS, "自动词条写入队列已满");
        // Serialize sends and pushes together. Only the worker removes entries,
        // and it never holds this lock while waiting for a database operation.
        self.queue
            .as_ref()
            .unwrap()
            .send(Command::Learn)
            .map_err(|_| anyhow::anyhow!("个人词库不可用"))?;
        pending.push_back(Word {
            code,
            text: text.into(),
            learned: true,
        });
        Ok(true)
    }

    /// Called only after the host acknowledged an explicit alternative.
    pub fn record(&self, code: &str, text: &str) {
        // Only saved entries may use arbitrary shortcuts, long codes or pure English.
        let pair = Pair::new(code, text).or_else(|| {
            let pending = self.index.pending_words.lock().unwrap();
            if self.index.words.read().unwrap().find(code, text).is_none()
                && !pending
                    .iter()
                    .any(|word| word.code == code && word.text == text)
            {
                return None;
            }
            Pair::custom(code, text)
        });
        let Some(pair) = pair else {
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
