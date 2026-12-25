use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use xhim_core::{Composition, Engine, Session};

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub keys: String,
    pub context: String,
    pub correct: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub model: String,
    pub first: String,
    pub rank: Option<usize>,
}
impl Outcome {
    pub fn read(engine: &Engine, composition: &Composition, expected: &str) -> Self {
        Self {
            model: engine.fingerprint.clone(),
            first: composition.text(0),
            rank: composition.rank(expected),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub input: Probe,
    pub expected: String,
    pub original: Outcome,
}
impl Case {
    pub fn run(&self, engine: &Engine) -> Outcome {
        let q = &self.input;
        let result = Session::default().compose(engine, &q.keys, &q.context, q.correct);
        Outcome::read(engine, &result, &self.expected)
    }
}

pub fn summary(results: &[Outcome]) -> String {
    let mut rows = Vec::new();
    for (name, limit) in [("首选", 1), ("前五", 5), ("前十", 10)] {
        let hits = results
            .iter()
            .filter(|o| o.rank.is_some_and(|r| r <= limit))
            .count();
        rows.push(format!(
            "{name}  {hits}/{}  ({:.1}%)",
            results.len(),
            100. * hits as f64 / results.len().max(1) as f64
        ));
    }
    rows.join("      ")
}

fn write_local(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().context("缺少数据目录")?)?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)?;
    Ok(())
}

pub struct Store {
    pub root: PathBuf,
    pub cases: Vec<Case>,
    pub personal: std::sync::Arc<xhim_core::words::Personal>,
    pub words: xhim_core::words::Dictionary,
}
impl Store {
    pub fn load(root: PathBuf) -> Result<Self> {
        let file = root.join("cases.json");
        let cases: Vec<Case> = if file.try_exists()? {
            serde_json::from_slice(&fs::read(&file)?).context("错例库格式错误，原文件未修改")?
        } else {
            vec![]
        };
        let personal =
            xhim_core::words::Personal::open(&root).context("无法打开个人词库 user.db")?;
        let words = personal.words();
        Ok(Self {
            root,
            cases,
            personal,
            words,
        })
    }
    pub fn save(&mut self, case: Case) -> Result<()> {
        ensure!(
            !case.expected.is_empty() && !case.input.keys.is_empty(),
            "请先输入按键和预期结果"
        );
        ensure!(
            !self
                .cases
                .iter()
                .any(|c| c.input == case.input && c.expected == case.expected),
            "这条错例已保存，原始名次已保留"
        );
        let mut next = self.cases.clone();
        next.insert(0, case);
        self.replace(next)
    }
    pub fn remove(&mut self, i: usize) -> Result<()> {
        let mut next = self.cases.clone();
        next.remove(i);
        self.replace(next)
    }
    fn replace(&mut self, next: Vec<Case>) -> Result<()> {
        write_local(
            &self.root.join("cases.json"),
            &serde_json::to_vec_pretty(&next)?,
        )?;
        self.cases = next;
        Ok(())
    }
    pub fn find_words(&self, query: &str) -> Vec<(&str, &str)> {
        let query = query.trim().to_ascii_lowercase();
        self.words
            .entries
            .iter()
            .filter(|(key, text)| {
                query.is_empty()
                    || key.contains(&query)
                    || text.to_ascii_lowercase().contains(&query)
            })
            .map(|(key, text)| (key.as_str(), text.as_str()))
            .collect()
    }
    pub fn save_word(&mut self, original: Option<&str>, code: &str, text: &str) -> Result<()> {
        self.personal.save(&self.words, original, code, text)?;
        self.words = self.personal.words();
        Ok(())
    }
    pub fn remove_word(&mut self, key: &str) -> Result<()> {
        self.personal.remove(&self.words, key)?;
        self.words = self.personal.words();
        Ok(())
    }
    pub fn reload_words(&mut self) -> Result<bool> {
        let words = self.personal.refresh()?;
        if self.words == words {
            return Ok(false);
        }
        self.words = words;
        Ok(true)
    }
}
