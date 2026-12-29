use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use xhim_core::words::Personal;
use xhim_core::{Composition, Engine, Session};

#[cfg(test)]
mod tests;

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

    fn outranks(&self, other: Option<usize>) -> bool {
        self.rank
            .is_some_and(|rank| other.is_none_or(|previous| rank < previous))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Case {
    pub input: Probe,
    pub expected: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best: Option<Outcome>,
}
impl Case {
    pub fn best_rank(&self) -> Option<usize> {
        self.best.as_ref().and_then(|o| o.rank)
    }

    pub fn regressed(&self, current: &Outcome) -> bool {
        self.best
            .as_ref()
            .is_some_and(|best| best.outranks(current.rank))
    }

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
    pub personal: Arc<Personal>,
}
impl Store {
    pub fn load(root: PathBuf) -> Result<Self> {
        let file = root.join("cases.json");
        let cases: Vec<Case> = if file.try_exists()? {
            serde_json::from_slice(&fs::read(&file)?).context("错例库格式错误，原文件未修改")?
        } else {
            vec![]
        };
        let personal = Personal::open(&root).context("无法打开个人词库 user.db")?;
        Ok(Self {
            root,
            cases,
            personal,
        })
    }
    pub fn contains(&self, input: &Probe, expected: &str) -> bool {
        self.cases
            .iter()
            .any(|c| &c.input == input && c.expected == expected)
    }
    pub fn save(&mut self, case: Case) -> Result<()> {
        ensure!(
            !case.expected.is_empty() && !case.input.keys.is_empty(),
            "请先输入按键和预期结果"
        );
        ensure!(
            !self.contains(&case.input, &case.expected),
            "这条错例已保存"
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

    pub fn record_results(&mut self, results: &[Outcome]) -> Result<()> {
        ensure!(
            results.len() == self.cases.len(),
            "复测结果与错例数量不符，未更新历史最佳"
        );
        let mut next = None;
        for (i, (case, result)) in self.cases.iter().zip(results).enumerate() {
            if result.outranks(case.best_rank()) {
                let cases = next.get_or_insert_with(|| self.cases.clone());
                cases[i].best = Some(result.clone());
            }
        }
        if let Some(cases) = next {
            self.replace(cases)?;
        }
        Ok(())
    }

    fn replace(&mut self, next: Vec<Case>) -> Result<()> {
        write_local(
            &self.root.join("cases.json"),
            &serde_json::to_vec_pretty(&next)?,
        )?;
        self.cases = next;
        Ok(())
    }
}
