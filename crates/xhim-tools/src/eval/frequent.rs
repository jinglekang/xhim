use super::{fingerprint, show_scores, write_report};
use crate::metrics::{Counts, RUNTIME, Ranks, validate};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use xhim_core::{Choice, Engine, Preedit, Session};

pub(super) const SIZES: [usize; 3] = [1000, 5000, 10000];

/// Measure each word once, with and without the prefix selections in the candidate window.
pub fn frequent_words() -> Result<Value> {
    let buf = fs::read("data/processed/frequent_keys.json")
        .context("请先运行 python -m training.corpus.dictionaries 生成高频词评测样本")?;
    let words: Vec<(String, String)> = serde_json::from_slice(&buf)?;
    ensure!(words.len() == SIZES[2], "高频词样本数应为 10000");
    let hash = format!("{:x}", Sha256::digest(&buf));
    let version = fingerprint()?;
    let reports = Path::new("data/reports");
    fs::create_dir_all(reports)?;
    let mut summary = json!({"runtime":RUNTIME, "keysSha256":hash, "version":version});
    let base = super::baseline::Baseline::load("frequent")?;
    let mut errors = Vec::new();
    let mut whole = Counts::default();
    let mut screen = Counts::default();
    let mut direct = 0;
    let engine = Engine::load("model")?;
    summary["model"] = json!(engine.fingerprint);
    println!("高频二字词（whole 整词，screen 含分步选字的实际候选）");
    println!("              样本     首选      前五      前十     忽略大小写   MRR@10");
    for (i, (keys, goal)) in words.iter().enumerate() {
        ensure!(
            keys.len() == 4
                && keys.bytes().all(|b| b.is_ascii_lowercase())
                && goal.chars().count() == 2,
            "第 {} 个高频词格式无效",
            i + 1
        );
        let indexed = engine.has_direct_word(keys, goal);
        direct += usize::from(indexed);
        let mut edit = Preedit::default();
        edit.sync(keys, keys.len()..keys.len());
        let result = Session::default().compose_edit(&engine, &edit, "", false);
        validate(keys, &result.items)?;
        let choices = engine.choices(&edit, &result);
        let hits: Vec<_> = result
            .items
            .iter()
            .take(10)
            .map(|r| r.text.as_str())
            .collect();
        let shown: Vec<_> = choices
            .iter()
            .take(10)
            .map(|c| match &c.target {
                Choice::Whole(n) => result.items[*n].text.as_str(),
                Choice::Prefix(prefix) => prefix.text.as_str(),
            })
            .collect();
        whole.record(&hits, goal);
        screen.record(&shown, goal);
        let n = i + 1;
        if SIZES.contains(&n) {
            summary["direct"][n.to_string()] = json!({"hits":direct,"missing":n-direct});
            println!("整词直达 {direct}/{n}，未直达 {}", n - direct);
        }
        for (label, counts, rows) in [("whole", &whole, &hits), ("screen", &screen, &shown)] {
            let rank = counts.ranks[i];
            if rank != 1 {
                let old = base.rank(&hash, label, i);
                errors.push(json!({
                    "baselineRank":old,"lostTop1":old.map(|n|n==1),
                    "lostTop5":old.map(|n|(1..=5).contains(&n) && !(1..=5).contains(&rank)),
                    "view":label, "number":n, "keys":keys, "goal":goal, "rank":rank, "direct":indexed,
                    "top5":&rows[..rows.len().min(5)]
                }));
            }
            if SIZES.contains(&n) {
                let group = format!("{label}{n}");
                let scores = counts.scores()?;
                show_scores(&group, &scores);
                summary["scores"][&group] = json!(scores);
            }
        }
    }
    let ranks = Ranks::from([
        ("whole".into(), whole.ranks),
        ("screen".into(), screen.ranks),
    ]);
    base.report(&ranks, &mut summary)?;
    summary["ranks"] = json!(ranks);
    write_report(&reports.join("frequent.json"), &summary)?;
    write_report(&reports.join("errors-frequent.json"), &errors)?;
    summary.as_object_mut().unwrap().remove("ranks");
    Ok(summary)
}
