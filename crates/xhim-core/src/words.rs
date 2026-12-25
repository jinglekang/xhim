//! Local custom words and frequency learning shared by native clients.
mod database;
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

pub fn user_dir() -> Result<PathBuf> {
    let root = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("HOME"))
            .context("无法定位本地数据目录")?,
    );
    ensure!(root.is_absolute(), "本地数据目录需要绝对路径");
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

struct Selection {
    code: String,
    text: String,
    pair: Pair,
    time: i64,
}

enum Command {
    Select(Selection),
    // Both None is a barrier: flush earlier selections and read external edits.
    Edit(Option<Word>, Option<Word>, Sender<Result<bool>>),
}

#[derive(Default)]
struct Index {
    words: RwLock<Dictionary>,
    scores: Arc<Frequencies>,
}

/// One worker owns the database connection. Composition threads only take
/// in-memory snapshots. The last owner drains accepted selections on exit.
pub struct Personal {
    index: Arc<Index>,
    queue: Option<Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

impl Personal {
    pub fn open(root: &Path) -> Result<Arc<Self>> {
        let index = Arc::new(Index::default());
        let database = Database::open(root, index.clone())?;
        let (tx, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("xhim-personal".into())
            .spawn(move || database.run(rx))?;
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
        Session::with_dictionary(self.words().entries).with_frequencies(self.index.scores.clone())
    }

    fn edit(&self, old: Option<Word>, new: Option<Word>) -> Result<bool> {
        let (tx, rx) = mpsc::channel();
        self.queue
            .as_ref()
            .unwrap()
            .send(Command::Edit(old, new, tx))
            .map_err(|_| anyhow::anyhow!("个人词库不可用"))?;
        rx.recv().context("个人词库不可用")?
    }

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
        let time = now();
        self.index.scores.record(pair, time);
        let _ = self
            .queue
            .as_ref()
            .unwrap()
            .send(Command::Select(Selection {
                code: code.into(),
                text: text.into(),
                pair,
                time,
            }));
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
