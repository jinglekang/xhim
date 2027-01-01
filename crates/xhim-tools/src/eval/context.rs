mod daily;
pub use daily::daily_coverage;

use super::{baseline::Baseline, fingerprint, show_changes, show_scores, write_report};
use crate::metrics::{Counts, RUNTIME, Ranks, validate};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use xhim_core::{Choice, Engine, Preedit, QueryOptions, Session};

type Cases = IndexMap<String, Vec<[String; 3]>>;

/// Paired examples give each reading two distinct targets. Count both directions
/// to detect a model that simply promotes one popular word in every context.
pub fn context_coverage() -> Result<Value> {
    let buf = fs::read("data/processed/context_keys.json")
        .context("请先运行 python -m training.corpus.contexts")?;
    run(
        "context",
        "同音词与连打",
        serde_json::from_slice(&buf)?,
        &buf,
    )
}

pub fn continuation_coverage() -> Result<Value> {
    let buf = fs::read("tests/cases/continuation.json")?;
    run(
        "continuation",
        "上屏续打",
        serde_json::from_slice(&buf)?,
        &buf,
    )
}

pub fn colloquial_coverage() -> Result<Value> {
    let buf = fs::read("tests/cases/colloquial.json")?;
    let groups: IndexMap<String, Vec<[String; 2]>> = serde_json::from_slice(&buf)?;
    let mut cases = Cases::new();
    for (group, samples) in groups {
        ensure!(!samples.is_empty(), "口语实测组不能为空");
        for [keys, goal] in samples {
            ensure!(
                !keys.is_empty() && keys.is_ascii() && !goal.is_empty(),
                "无效的口语样本"
            );
            cases
                .entry(group.clone())
                .or_default()
                .push([String::new(), keys, goal]);
        }
    }
    let data = serde_json::to_vec(&cases)?;
    run("colloquial", "日常口语实测", cases, &data)
}

// Reproduce the visible order, including partial selections and the default
// correction setting. A fresh session prevents earlier samples affecting a case.
fn continuation_menu(engine: &Engine, ctx: &str, keys: &str) -> Result<Vec<String>> {
    let mut edit = Preedit::default();
    let mut session = Session::default();
    ensure!(!keys.is_empty() && keys.is_ascii(), "续打按键无效");
    for n in 1..keys.len() {
        edit.sync(&keys[..n], n..n);
        session.compose_edit(engine, &edit, ctx, true);
    }
    edit.sync(keys, keys.len()..keys.len());
    let result = session.compose_edit(engine, &edit, ctx, true);
    validate(keys, &result.items)?;
    Ok(engine
        .choices(&edit, &result)
        .into_iter()
        .take(10)
        .map(|choice| match choice.target {
            Choice::Whole(i) => result.text(i),
            Choice::Prefix(prefix) => prefix.text,
        })
        .collect())
}

fn run(name: &str, title: &str, data: Cases, buf: &[u8]) -> Result<Value> {
    let engine = Engine::load("model")?;
    let version = fingerprint()?;
    let hash = format!("{:x}", Sha256::digest(buf));
    let reports = Path::new("data/reports");
    fs::create_dir_all(reports)?;
    let mut summary = json!({"runtime":RUNTIME, "keysSha256":hash, "version":version});
    let base = if name == "colloquial" {
        Baseline::load(name).ok()
    } else {
        Some(Baseline::load(name)?)
    };
    summary["model"] = json!(engine.fingerprint);
    let mut errors = vec![];
    let mut ranks = Ranks::new();
    let mut daily = (name == "daily").then(daily::Daily::default);
    let continuation = name == "continuation";
    let order = if continuation {
        "候选窗名次"
    } else {
        "整句名次"
    };
    println!("{title}专项（{order}）");
    println!("              样本     首选      前五      前十     忽略大小写   MRR@10");
    for (group, rows) in data {
        let mut counts = Counts::default();
        for (i, [ctx, keys, goal]) in rows.iter().enumerate() {
            let texts = if let Some(daily) = &mut daily {
                daily.query(&engine, &group, keys, goal)?
            } else if continuation {
                continuation_menu(&engine, ctx, keys)?
            } else {
                let candidates = engine.query(keys, ctx, QueryOptions::default());
                validate(keys, &candidates)?;
                candidates.into_iter().take(10).map(|r| r.text).collect()
            };
            let hits: Vec<_> = texts.iter().map(String::as_str).collect();
            let (rank, _) = counts.record(&hits, goal);
            if rank != 1 {
                errors.push(
                    json!({"group":group, "context":ctx, "keys":keys, "goal":goal,
                    "rank":rank,"baselineRank":base.as_ref().and_then(|b| b.rank(&hash,&group,i)),
                    "top5":&hits[..hits.len().min(5)]}),
                );
            }
        }
        let scores = counts.scores()?;
        show_scores(&group, &scores);
        summary["scores"][&group] = json!(scores);
        if matches!(group.as_str(), "pairs" | "dialog") {
            ensure!(
                rows.len().is_multiple_of(2)
                    && rows
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .all(|p| p[0][1] == p[1][1] && p[0][2] != p[1][2] && p[0][0] != p[1][0]),
                "同码对照样本格式错误"
            );
            let both = counts
                .ranks
                .as_chunks::<2>()
                .0
                .iter()
                .filter(|pair| **pair == [1, 1])
                .count();
            println!("  两个上文均首选 {both}/{}", rows.len() / 2);
            summary["bothTop1"][&group] = json!(both);
        }
        ranks.insert(group, counts.ranks);
    }
    if let Some(daily) = daily {
        daily.report(&ranks, &mut summary)?;
    }
    if let Some(base) = base {
        base.report(&ranks, &mut summary)?;
    }
    summary["ranks"] = json!(ranks);
    write_report(&reports.join(format!("{name}.json")), &summary)?;
    write_report(&reports.join(format!("errors-{name}.json")), &errors)?;
    summary.as_object_mut().unwrap().remove("ranks");
    Ok(summary)
}
