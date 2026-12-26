use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use xhim_core::Candidate;

#[cfg(test)]
mod tests;

pub type Ranks = IndexMap<String, Vec<u8>>;
pub const RUNTIME: &str = "rust";

pub fn validate(keys: &str, candidates: &[Candidate]) -> Result<()> {
    ensure!(!candidates.is_empty(), "候选为空");
    let mut seen = HashSet::new();
    for row in candidates {
        ensure!(
            !row.text.is_empty()
                && seen.insert(&row.text)
                && row.cost.is_finite()
                && row.parts.concat() == keys,
            "候选为空、重复、代价异常或按键无法还原"
        );
        let mut end = 0;
        for span in &row.syllables {
            ensure!(
                span.start >= end
                    && (1..=2).contains(&span.len())
                    && keys
                        .get(span.clone())
                        .is_some_and(|s| s.bytes().all(|b| b.is_ascii_alphabetic())),
                "双拼音节范围异常 {span:?}"
            );
            end = span.end;
        }
    }
    Ok(())
}

pub fn percent(count: i64, n: usize) -> f64 {
    (10000. * count as f64 / n as f64).round() / 100.
}

fn hit(rank: u8, k: u8) -> bool {
    (1..=k).contains(&rank)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scores {
    pub n: usize,
    pub unencoded: usize,
    pub case_insensitive: f64,
    pub top1: f64,
    pub top5: f64,
    pub top10: f64,
    pub mrr10: f64,
}

#[derive(Default)]
pub struct Counts {
    pub ranks: Vec<u8>,
    pub folded: usize,
    pub unencoded: usize,
}

impl Counts {
    // Preserve the full rank for diagnosis. Only the first ten count towards
    // the published hit rates and per-example history.
    pub fn record(&mut self, hits: &[&str], goal: &str) -> (usize, usize) {
        let rank = hits
            .iter()
            .position(|&text| text == goal)
            .map_or(0, |i| i + 1);
        let folded = hits
            .iter()
            .position(|text| text.eq_ignore_ascii_case(goal))
            .map_or(0, |i| i + 1);
        self.ranks.push(if rank <= 10 { rank as u8 } else { 0 });
        self.folded += usize::from(folded == 1);
        (rank, folded)
    }

    pub fn add(&mut self, other: &Self) {
        self.ranks.extend_from_slice(&other.ranks);
        self.folded += other.folded;
        self.unencoded += other.unencoded;
    }

    pub fn scores(&self) -> Result<Scores> {
        let n = self.ranks.len();
        ensure!(n > 0, "评测组为空");
        let rate = |k| percent(self.ranks.iter().filter(|&&r| hit(r, k)).count() as i64, n);
        let reciprocal: f64 = self
            .ranks
            .iter()
            .filter(|&&r| hit(r, 10))
            .map(|&r| 1. / r as f64)
            .sum();
        Ok(Scores {
            n,
            unencoded: self.unencoded,
            case_insensitive: percent(self.folded as i64, n),
            top1: rate(1),
            top5: rate(5),
            top10: rate(10),
            mrr10: (reciprocal / n as f64 * 1e5).round() / 1e5,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mismatch {
    CaseOnly,
    SameSyllables,
    LanguageBoundary,
    NonExact,
}

impl Mismatch {
    // The held-out encoder emits two keys per Han character and one per
    // literal. Compare spans, not word boundaries: synonymous segmentations
    // of one Chinese phrase can have different Candidate::parts.
    pub fn between(keys: &str, goal: &str, first: &Candidate) -> Result<Self> {
        if first.text.eq_ignore_ascii_case(goal) {
            return Ok(Self::CaseOnly);
        }
        if first.kind != "exact" && first.kind != "raw" {
            return Ok(Self::NonExact);
        }
        let mut offset = 0;
        let mut actual = first.syllables.iter();
        let mut aligned = true;
        for ch in goal.chars() {
            if ch.is_ascii_alphanumeric() {
                ensure!(
                    keys.as_bytes()
                        .get(offset)
                        .is_some_and(|b| b.eq_ignore_ascii_case(&(ch as u8))),
                    "目标原文与按键不符"
                );
                offset += 1;
            } else {
                ensure!(('一'..='鿿').contains(&ch), "无法核对目标音节");
                aligned &= actual.next() == Some(&(offset..offset + 2));
                offset += 2;
            }
        }
        ensure!(offset == keys.len(), "目标与按键长度不符");
        Ok(if aligned && actual.next().is_none() {
            Self::SameSyllables
        } else {
            Self::LanguageBoundary
        })
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    pub rank2to5: usize,
    pub rank6to32: usize,
    pub casing: usize,
    pub outside32: usize,
    pub no_path: usize,
    pub first: BTreeMap<Mismatch, usize>,
    pub pruned: usize,
}

impl Diagnostics {
    pub fn classify(
        &mut self,
        rank: usize,
        folded: usize,
        reachable: impl FnOnce() -> bool,
    ) -> Option<&'static str> {
        if rank == 1 {
            return None;
        }
        let (name, count) = match rank {
            2..=5 => ("rank2to5", &mut self.rank2to5),
            6.. => ("rank6to32", &mut self.rank6to32),
            _ if folded > 0 => ("casing", &mut self.casing),
            _ if reachable() => ("outside32", &mut self.outside32),
            _ => ("noPath", &mut self.no_path),
        };
        *count += 1;
        Some(name)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    #[serde(default)]
    pub runtime: String,
    pub keys_sha256: String,
    #[serde(default)]
    pub version: String,
    pub ranks: Ranks,
}

impl Reference {
    fn matches(&self, keys_hash: &str) -> bool {
        self.runtime == RUNTIME && self.keys_sha256 == keys_hash && !self.version.is_empty()
    }
}

pub fn previous_run(history: &str, keys_hash: &str, version: &str) -> Result<Option<Reference>> {
    for line in history.lines().rev().filter(|s| !s.trim().is_empty()) {
        let row: Reference = serde_json::from_str(line).context("无法读取评测历史")?;
        if row.matches(keys_hash) && row.version != version {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub gained: usize,
    pub lost: usize,
    pub delta_points: f64,
}

#[derive(Default, Serialize)]
pub struct Comparison {
    pub changes: IndexMap<String, IndexMap<String, Change>>,
    pub regressions: Vec<String>,
}

impl Comparison {
    pub(super) fn add(&mut self, group: &str, now: &[u8], old: &[u8]) -> Result<()> {
        ensure!(
            !now.is_empty() && now.len() == old.len(),
            "{group} 的名次记录长度不一致"
        );
        ensure!(old.iter().all(|&r| r <= 10), "{group} 对照名次无效");
        let mut changes = IndexMap::new();
        for k in [1, 5, 10] {
            let (mut gained, mut lost) = (0, 0);
            for (&a, &b) in now.iter().zip(old) {
                match (hit(a, k), hit(b, k)) {
                    (true, false) => gained += 1,
                    (false, true) => lost += 1,
                    _ => (),
                }
            }
            let name = format!("top{k}");
            if group != "overall" && lost > gained {
                self.regressions.push(format!("{group}.{name}"));
            }
            let delta_points = percent(gained as i64 - lost as i64, now.len());
            changes.insert(
                name,
                Change {
                    gained,
                    lost,
                    delta_points,
                },
            );
        }
        self.changes.insert(group.into(), changes);
        Ok(())
    }
}

pub fn compare(
    current: &Ranks,
    keys_hash: &str,
    reference: &Reference,
) -> Result<Option<Comparison>> {
    if !reference.matches(keys_hash) {
        return Ok(None);
    }
    ensure!(current.len() == reference.ranks.len(), "对照报告缺少评测组");
    let mut diff = Comparison::default();
    let (mut all, mut previous) = (Vec::new(), Vec::new());
    for (name, ranks) in current {
        let old = reference
            .ranks
            .get(name)
            .with_context(|| format!("对照报告缺少 {name}"))?;
        diff.add(name, ranks, old)?;
        all.extend_from_slice(ranks);
        previous.extend_from_slice(old);
    }
    diff.add("overall", &all, &previous)?;
    Ok(Some(diff))
}
