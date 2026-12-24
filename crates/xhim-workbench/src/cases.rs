use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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
    root: PathBuf,
    pub cases: Vec<Case>,
    pub words: BTreeMap<String, String>,
}
impl Store {
    pub fn load(root: PathBuf) -> Result<Self> {
        let file = root.join("cases.json");
        let cases: Vec<Case> = if file.try_exists()? {
            serde_json::from_slice(&fs::read(&file)?).context("错例库格式错误，原文件未修改")?
        } else {
            vec![]
        };
        let mut words = BTreeMap::new();
        let file = root.join("user.tsv");
        if file.try_exists()? {
            for line in fs::read_to_string(file)?
                .trim_start_matches('\u{feff}')
                .lines()
                .filter(|x| !x.is_empty())
            {
                let (keys, text) = line
                    .split_once('\t')
                    .context("自定义词格式错误，原文件未修改")?;
                words.insert(keys.to_ascii_lowercase(), text.to_owned());
            }
        }
        Ok(Self { root, cases, words })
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
        ensure!(
            (1..=64).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric()),
            "请输入 1–64 个字母或数字"
        );
        ensure!(!text.trim().is_empty(), "请输入首选词");
        ensure!(
            !text.contains(['\r', '\n', '\t']) && text.chars().count() <= 128,
            "首选词应为单行，最多 128 个字"
        );
        let key = code.to_ascii_lowercase();
        ensure!(
            original == Some(key.as_str()) || !self.words.contains_key(&key),
            "按键 {key} 已有首选词，请在自定义词列表中编辑"
        );
        let mut next = self.words.clone();
        if let Some(old) = original {
            ensure!(next.remove(old).is_some(), "原词条不存在");
        }
        next.insert(key, text.into());
        self.replace_words(next)
    }
    pub fn remove_word(&mut self, key: &str) -> Result<()> {
        let mut next = self.words.clone();
        ensure!(next.remove(key).is_some(), "词条不存在");
        self.replace_words(next)
    }
    fn replace_words(&mut self, next: BTreeMap<String, String>) -> Result<()> {
        let data = next
            .iter()
            .map(|(k, v)| format!("{k}\t{v}\n"))
            .collect::<String>();
        write_local(&self.root.join("user.tsv"), data.as_bytes())?;
        self.words = next;
        Ok(())
    }
}
