//! One row per published release, oldest first. Normal evaluations read only the last row.
use super::{Comparison, Ranks, Reference, compare, fingerprint, show_changes};
use crate::metrics::RUNTIME;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const ARCHIVE: &str = "docs/baseline.jsonl";
const SUITES: [&str; 7] = [
    "dev",
    "test",
    "paired",
    "context",
    "continuation",
    "daily",
    "frequent",
];

pub(super) struct Baseline {
    release: String,
    frequent: bool,
    reference: Reference,
}

impl Baseline {
    pub fn load(suite: &str) -> Result<Self> {
        let mut base = latest(&fs::read_to_string(ARCHIVE)?)?;
        let release = base["release"]
            .as_str()
            .context("基线缺少发布标签")?
            .to_owned();
        let reference = serde_json::from_value(base["suites"][suite].take())
            .with_context(|| format!("{release} 缺少 {suite} 评测名次"))?;
        Ok(Self {
            release,
            reference,
            frequent: suite == "frequent",
        })
    }

    pub fn rank(&self, hash: &str, group: &str, i: usize) -> Option<u8> {
        self.reference.matches(hash).then_some(())?;
        self.reference.ranks.get(group)?.get(i).copied()
    }

    pub fn report(&self, ranks: &Ranks, summary: &mut Value) -> Result<bool> {
        let hash = summary["keysSha256"].as_str().context("评测缺少样本指纹")?;
        let Some(mut diff) = compare(ranks, hash, &self.reference)? else {
            eprintln!("{} 的样本或引擎不一致，跳过名次对比", self.release);
            return Ok(false);
        };
        if self.frequent {
            diff = Comparison::default();
            for n in super::frequent::SIZES {
                for (label, now) in ranks {
                    ensure!(now.len() >= n, "高频词样本不足 {n} 条");
                    diff.add(
                        &format!("{label}{n}"),
                        &now[..n],
                        &self.reference.ranks[label][..n],
                    )?;
                }
            }
        }
        show_changes(&format!("对比 {}", self.release), &diff);
        summary["baselineRelease"] = json!(self.release);
        summary["baseline"] = json!(diff);
        Ok(diff.regressions.is_empty())
    }
}

fn collect(dir: &Path, version: &str, release: &str) -> Result<Value> {
    let mut snapshot = json!({"release":release,"suites":{}});
    for name in SUITES {
        let path = dir.join(format!("{name}.json"));
        let mut row: Value = serde_json::from_slice(
            &fs::read(&path).with_context(|| format!("缺少 {name} 评测报告"))?,
        )?;
        ensure!(
            row["version"] == version && row["runtime"] == RUNTIME,
            "{name} 与当前模型或解码器不一致"
        );
        if name == "dev" {
            ensure!(
                row["model"].as_str().is_some_and(|m| !m.is_empty()),
                "缺少模型指纹"
            );
            snapshot["model"] = row["model"].take();
        } else {
            ensure!(row["model"] == snapshot["model"], "{name} 的模型指纹不一致");
        }
        let mut suite = json!({});
        for key in ["runtime", "version", "keysSha256", "ranks"] {
            suite[key] = row[key].take();
        }
        let checked: Reference = serde_json::from_value(suite.clone())?;
        ensure!(
            checked.keys_sha256.len() == 64
                && checked.keys_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && !checked.ranks.is_empty()
                && checked
                    .ranks
                    .values()
                    .all(|g| !g.is_empty() && g.iter().all(|&n| n <= 10)),
            "{name} 的样本指纹或名次无效"
        );
        if matches!(name, "dev" | "test") {
            ensure!(
                row["split"] == name
                    && row["ranked"].is_object()
                    && row["overall"]["ranked"].is_object(),
                "缺少 {name} 整句指标"
            );
            suite["ranked"] = row["ranked"].take();
            suite["overall"]["ranked"] = row["overall"]["ranked"].take();
        }
        snapshot["suites"][name] = suite;
    }
    Ok(snapshot)
}

fn latest(archive: &str) -> Result<Value> {
    Ok(serde_json::from_str(
        archive.lines().next_back().context("发布基线为空")?,
    )?)
}

fn version(tag: &str) -> Result<[u32; 3]> {
    let parts = tag
        .strip_prefix('v')
        .context("缺少发布标签前缀")?
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()?;
    parts
        .try_into()
        .ok()
        .context("发布标签应为 v主版本.次版本.修订号")
}

fn append(archive: &mut String, snapshot: &Value) -> Result<()> {
    let previous = latest(archive)?;
    let old = previous["release"].as_str().context("基线缺少发布标签")?;
    let new = snapshot["release"].as_str().context("缺少发布标签")?;
    ensure!(
        version(new)? > version(old)?,
        "新标签 {new} 必须晚于已有基线 {old}"
    );
    if !archive.ends_with('\n') {
        archive.push('\n');
    }
    archive.push_str(&serde_json::to_string(snapshot)?);
    archive.push('\n');
    Ok(())
}

fn list(archive: &str, mut out: impl Write) -> Result<()> {
    writeln!(
        out,
        "发布版    模型           开发集  首选 / 前五 / 前十     独立集  首选 / 前五 / 前十"
    )?;
    for line in archive.lines() {
        let row: Value = serde_json::from_str(line)?;
        write!(
            out,
            "{:<10}{:<14}",
            row["release"].as_str().context("缺少发布标签")?,
            row["model"].as_str().context("缺少模型指纹")?
        )?;
        for name in ["dev", "test"] {
            let scores = &row["suites"][name]["overall"]["ranked"];
            write!(out, "{:>5}", scores["n"].as_u64().context("缺少样本数")?)?;
            for key in ["top1", "top5", "top10"] {
                write!(out, "{:>7.2}%", scores[key].as_f64().context("缺少命中率")?)?;
            }
        }
        writeln!(out)?;
    }
    Ok(())
}

pub fn baseline(export: bool) -> Result<()> {
    let mut archive = fs::read_to_string(ARCHIVE)?;
    if !export {
        let mut table = Vec::new();
        list(&archive, &mut table)?;
        return match io::stdout().lock().write_all(&table) {
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            result => Ok(result?),
        };
    }
    let dir = Path::new("data/reports");
    let label = concat!("v", env!("CARGO_PKG_VERSION"));
    let snapshot = collect(dir, &fingerprint()?, label)?;
    append(&mut archive, &snapshot)?;
    fs::write(dir.join("baseline.jsonl"), archive)?;
    println!("已导出含 {label} 的 data/reports/baseline.jsonl。正式发布并核验后再更新 {ARCHIVE}。");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_history_is_append_only_and_compares_against_the_last_release() -> Result<()> {
        let first = json!({"release":"v0.2.9"});
        let second = json!({"release":"v0.2.10"});
        let mut archive = first.to_string();
        append(&mut archive, &second)?;
        assert_eq!(archive.lines().next(), Some(first.to_string().as_str()));
        assert_eq!(latest(&archive)?, second);
        let expected = archive.clone();
        for bad in [
            first,
            second,
            json!({"release":"v0.3"}),
            json!({"release":"v0.3.0-rc1"}),
        ] {
            assert!(append(&mut archive, &bad).is_err());
            assert_eq!(archive, expected);
        }
        assert!(latest("").is_err());
        assert!(latest("invalid").is_err());
        Ok(())
    }

    #[test]
    fn snapshot_requires_all_suites_from_the_same_model_and_decoder() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        let tag = "v1.2.3";
        let version = "a".repeat(64);
        let mut row = json!({"runtime":RUNTIME,"version":version,"model":"model-a",
            "keysSha256":"b".repeat(64),"ranks":{"group":[0,1,7]},
            "ranked":{},"overall":{"ranked":{}},"baseline":{"not":"included"}});
        for name in SUITES {
            assert!(collect(path, &version, tag).is_err());
            row["split"] = json!(name);
            fs::write(path.join(format!("{name}.json")), serde_json::to_vec(&row)?)?;
        }
        let snapshot = collect(path, &version, tag)?;
        assert_eq!(snapshot["release"], tag);
        assert_eq!(snapshot["model"], "model-a");
        assert_eq!(snapshot["suites"].as_object().unwrap().len(), SUITES.len());
        assert_eq!(snapshot["suites"]["dev"]["ranks"], row["ranks"]);
        assert!(snapshot["suites"]["dev"].get("baseline").is_none());
        assert!(collect(path, &"c".repeat(64), tag).is_err());
        for (key, bad) in [
            ("model", json!("model-b")),
            ("ranks", json!({"group":[11]})),
            ("runtime", json!("other")),
        ] {
            let mut stale = row.clone();
            stale[key] = bad;
            fs::write(path.join("frequent.json"), serde_json::to_vec(&stale)?)?;
            assert!(collect(path, &version, tag).is_err());
        }
        Ok(())
    }

    #[test]
    fn baseline_ranks_reconstruct_published_metrics() -> Result<()> {
        use crate::metrics::Counts;
        let archive = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(ARCHIVE),
        )?;
        let mut table = Vec::new();
        list(&archive, &mut table)?;
        assert_eq!(
            String::from_utf8(table)?.lines().count(),
            archive.lines().count() + 1
        );
        let mut previous = [0; 3];
        for line in archive.lines() {
            let release: Value = serde_json::from_str(line)?;
            let number = version(release["release"].as_str().unwrap())?;
            assert!(number > previous);
            previous = number;
            assert_eq!(release["model"].as_str().unwrap().len(), 12);
            for required in ["dev", "test"] {
                assert!(release["suites"][required].is_object());
            }
            for (split, report) in release["suites"].as_object().unwrap() {
                let split = split.as_str();
                assert!(SUITES.contains(&split));
                let base: Reference = serde_json::from_value(report.clone()).unwrap();
                assert_eq!(base.runtime, RUNTIME);
                for hash in [&base.keys_sha256, &base.version] {
                    assert_eq!(hash.len(), 64);
                    assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
                }
                assert_eq!(base.version, release["suites"]["dev"]["version"]);
                assert!(!base.ranks.is_empty());
                assert!(
                    base.ranks
                        .values()
                        .all(|r| !r.is_empty() && r.iter().all(|&v| v <= 10))
                );
                if !matches!(split, "dev" | "test") {
                    continue;
                }
                assert_eq!(
                    base.ranks.len(),
                    report["ranked"].as_object().unwrap().len()
                );
                let all = base.ranks.values().flatten().copied().collect();
                for (name, ranks) in base.ranks.into_iter().chain([("overall".into(), all)]) {
                    assert!(ranks.iter().all(|&r| r <= 10));
                    let s = Counts {
                        ranks,
                        ..Default::default()
                    }
                    .scores()
                    .unwrap();
                    let expected = if name == "overall" {
                        &report["overall"]["ranked"]
                    } else {
                        &report["ranked"][&name]
                    };
                    assert_eq!(Some(s.n as u64), expected["n"].as_u64());
                    for (key, value) in [
                        ("top1", s.top1),
                        ("top5", s.top5),
                        ("top10", s.top10),
                        ("mrr10", s.mrr10),
                    ] {
                        assert_eq!(Some(value), expected[key].as_f64(), "{split} {name} {key}");
                    }
                }
            }
        }
        let current = latest(&archive)?;
        for suite in SUITES {
            assert!(current["suites"][suite].is_object(), "最新版本缺少 {suite}");
        }
        Ok(())
    }
}
