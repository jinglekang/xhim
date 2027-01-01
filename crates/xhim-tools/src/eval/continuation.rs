//! Measure pauses, continuations and backspaces on a single uncommitted input.
use super::{fingerprint, write_report};
use crate::metrics::{Counts, RUNTIME, Ranks, validate};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};
use xhim_core::{Choice, Engine, Preedit, Session};

type Cases = IndexMap<String, Vec<[String; 5]>>;

pub(super) fn parse(data: &[u8]) -> Result<Cases> {
    let cases: Cases = serde_json::from_slice(data)?;
    ensure!(!cases.is_empty(), "续打对照为空");
    let mut seen = HashSet::new();
    for (group, rows) in &cases {
        ensure!(!rows.is_empty(), "{group} 没有样本");
        for (i, [context, start, goal, suffix, full]) in rows.iter().enumerate() {
            ensure!(
                [start, suffix]
                    .iter()
                    .all(|k| !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphabetic()))
                    && !goal.is_empty()
                    && !full.is_empty()
                    && goal != full
                    && seen.insert((context, start, suffix)),
                "{group}[{i}] 按键或目标无效，或与其他样本重复"
            );
        }
    }
    Ok(cases)
}

struct Step {
    rank: u8,
    first: String,
}

fn replay(
    engine: &Engine,
    [context, start, goal, suffix, full]: &[String; 5],
) -> Result<[Step; 3]> {
    let mut session = Session::default();
    let mut edit = Preedit::default();
    let keys = format!("{start}{suffix}");
    let mut advance =
        |lengths: std::ops::RangeInclusive<usize>, reverse: bool, expected: &str| -> Result<Step> {
            let mut result = None;
            for n in lengths {
                let pos = if reverse { keys.len() - n } else { n };
                ensure!(edit.sync(&keys[..pos], pos..pos), "输入区失去同步");
                result = Some(session.compose_edit(engine, &edit, context, true));
            }
            let result = result.context("缺少逐键输入")?;
            validate(edit.keys(), &result.items)?;
            let choices = engine.choices(&edit, &result);
            // Prefix selections occupy visible slots but cannot commit a whole result.
            let rank = choices
                .iter()
                .take(10)
                .position(|c| matches!(&c.target, Choice::Whole(i) if result.text(*i) == expected))
                .map_or(0, |i| (i + 1) as u8);
            let first = match &choices.first().context("候选窗为空")?.target {
                Choice::Whole(i) => result.text(*i),
                Choice::Prefix(p) => p.text.clone(),
            };
            Ok(Step { rank, first })
        };
    Ok([
        advance(1..=start.len(), false, goal)?,
        advance(start.len() + 1..=keys.len(), false, full)?,
        advance(1..=suffix.len(), true, goal)?,
    ])
}

fn joint(ranks: [u8; 3]) -> u8 {
    if ranks.contains(&0) {
        0
    } else {
        ranks.into_iter().max().unwrap()
    }
}

#[derive(Default)]
struct Results {
    pause: Counts,
    extended: Counts,
    restored: Counts,
    all: Counts,
    changed: usize,
}

impl Results {
    fn record(&mut self, steps: &[Step; 3]) {
        let [pause, extended, restored] = steps.each_ref().map(|s| s.rank);
        self.pause.ranks.push(pause);
        self.extended.ranks.push(extended);
        self.restored.ranks.push(restored);
        self.all.ranks.push(joint([pause, extended, restored]));
        self.changed += usize::from(steps[0].first != steps[2].first);
    }

    fn summary(&self, group: &str) -> Result<Value> {
        let pause = self.pause.scores()?.top1;
        let extended = self.extended.scores()?.top1;
        let restored = self.restored.scores()?.top1;
        let all = self.all.scores()?;
        println!(
            "{group:<12} {:4}   {pause:6.2}  {extended:6.2}  {restored:6.2}   {:6.2}   {:6.2}   {:6.2}   {:3}",
            all.n, all.top1, all.top5, all.top10, self.changed
        );
        Ok(
            json!({"n":all.n,"pauseTop1":pause,"extendedTop1":extended,"restoredTop1":restored,
            "top1":all.top1,"top5":all.top5,"top10":all.top10,"changedAfterBackspace":self.changed}),
        )
    }
}

pub fn paired_coverage() -> Result<Value> {
    let buf = fs::read("tests/cases/paired.json")?;
    let cases = parse(&buf)?;
    let hash = format!("{:x}", Sha256::digest(buf));
    let version = fingerprint()?;
    let engine = Engine::load("model")?;
    let reports = Path::new("data/reports");
    fs::create_dir_all(reports)?;
    let mut summary = json!({"runtime":RUNTIME,"version":version,"keysSha256":hash});
    let base = super::baseline::Baseline::load("paired")?;
    summary["model"] = json!(engine.fingerprint);
    let mut total = Results::default();
    let mut errors = vec![];
    let mut ranks = Ranks::new();
    println!("停下、续打、回删专项（候选窗名次，三步均命中）");
    println!(
        "                样本     停下    续打    回删   联合首选  联合前五 联合前十 回删变首选"
    );
    for (group, rows) in cases {
        let mut results = Results::default();
        for (i, row) in rows.iter().enumerate() {
            let steps = replay(&engine, row).with_context(|| format!("{group}[{i}]"))?;
            results.record(&steps);
            total.record(&steps);
            if steps.iter().any(|s| s.rank != 1) {
                errors.push(json!({"group":group,"index":i,"case":row,
                    "baselineRank":base.rank(&hash,&group,i),"ranks":steps.each_ref().map(|s| s.rank),"first":steps.each_ref().map(|s| &s.first)}));
            }
        }
        summary["scores"][&group] = results.summary(&group)?;
        ranks.insert(group, results.all.ranks);
    }
    summary["overall"] = total.summary("总计")?;
    base.report(&ranks, &mut summary)?;
    summary["ranks"] = json!(ranks);
    write_report(&reports.join("paired.json"), &summary)?;
    write_report(&reports.join("errors-paired.json"), &errors)?;
    summary.as_object_mut().unwrap().remove("ranks");
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_steps_must_reach_the_same_cutoff() {
        assert_eq!(joint([1, 1, 1]), 1);
        assert_eq!(joint([2, 5, 1]), 5);
        assert_eq!(joint([1, 1, 6]), 6);
        for missing in [[0, 1, 1], [1, 0, 1], [1, 1, 0]] {
            assert_eq!(joint(missing), 0);
        }
    }

    #[test]
    fn detect_backspace_changes_independently_of_the_target_rank() {
        let mut results = Results::default();
        let steps = ["前", "前进", "钱"].map(|word| Step {
            rank: 2,
            first: word.into(),
        });
        results.record(&steps);
        assert_eq!(results.changed, 1);
        assert_eq!(results.all.ranks, [2]);
    }

    #[test]
    fn samples_are_unique_and_cover_changes_and_stable_prefixes() -> Result<()> {
        let cases = parse(include_bytes!("../../../../tests/cases/paired.json"))?;
        for (name, stable) in [("verb", false), ("particle", false), ("stable", true)] {
            for [_, _, short, _, long] in &cases[name] {
                assert_eq!(long.starts_with(short), stable, "{short} → {long}");
            }
        }
        assert!(parse(br#"{"bad":[["","a","A","","AB"]]}"#).is_err());
        assert!(parse(br#"{"bad":[["","a","A","b","AB"],["","a","a","b","ab"]]}"#).is_err());
        Ok(())
    }
}
