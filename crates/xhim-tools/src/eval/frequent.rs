use super::{fingerprint, show_changes, show_scores, write_report};
use crate::metrics::{Comparison, Counts, RUNTIME, Reference, previous_run, validate};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};
use xhim_core::{Choice, Engine, Preedit, Session};

const SIZES: [usize; 3] = [1000, 5000, 10000];

fn lost(old: u8, rank: u8, cutoff: u8) -> bool {
    (1..=cutoff).contains(&old) && !(1..=cutoff).contains(&rank)
}

fn previous_ranks<'a>(
    previous: Option<&'a Reference>,
    group: &str,
    size: usize,
) -> Result<Option<&'a [u8]>> {
    let Some(reference) = previous else {
        return Ok(None);
    };
    let ranks = reference.ranks.get(group).context("高频词历史缺少分组")?;
    ensure!(
        ranks.len() == size && ranks.iter().all(|&r| r <= 10),
        "高频词历史名次无效"
    );
    Ok(Some(ranks))
}

/// Measure each word once, with and without the prefix selections in the candidate window.
pub fn frequent_words() -> Result<Value> {
    let buf = fs::read("data/processed/frequent_keys.json")
        .context("请先运行 python training/dictionaries.py 生成高频词评测样本")?;
    let words: Vec<(String, String)> = serde_json::from_slice(&buf)?;
    ensure!(words.len() == SIZES[2], "高频词样本数应为 10000");
    let hash = format!("{:x}", Sha256::digest(&buf));
    let version = fingerprint()?;
    let reports = Path::new("data/reports");
    fs::create_dir_all(reports)?;
    let history = reports.join("frequent-history.jsonl");
    let previous = if history.try_exists()? {
        previous_run(&fs::read_to_string(&history)?, &hash, &version)?
    } else {
        None
    };

    let mut summary = json!({"runtime":RUNTIME, "keysSha256":hash, "version":version});
    let mut diff = Comparison::default();
    let mut errors = Vec::new();
    let mut whole = Counts::default();
    let mut screen = Counts::default();
    let mut direct = 0;
    let old_whole = previous_ranks(previous.as_ref(), "whole", words.len())?;
    let old_screen = previous_ranks(previous.as_ref(), "screen", words.len())?;
    let engine = Engine::load("model")?;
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
        for (label, counts, old, rows) in [
            ("whole", &whole, old_whole, &hits),
            ("screen", &screen, old_screen, &shown),
        ] {
            let rank = counts.ranks[i];
            if rank != 1 {
                let before = old.map(|r| r[i]);
                errors.push(json!({
                    "view":label, "number":n, "keys":keys, "goal":goal, "rank":rank, "direct":indexed,
                    "previousRank":before, "lostTop1":before==Some(1),
                    "lostTop5":before.is_some_and(|r|lost(r,rank,5)),
                    "top5":&rows[..rows.len().min(5)]
                }));
            }
            if SIZES.contains(&n) {
                let group = format!("{label}{n}");
                let scores = counts.scores()?;
                show_scores(&group, &scores);
                summary["scores"][&group] = json!(scores);
                if let Some(old) = old {
                    diff.add(&group, &counts.ranks, &old[..n])?;
                }
            }
        }
    }
    if let Some(old) = previous {
        show_changes(&format!("高频词对比上一版本 {:.12}", old.version), &diff);
        summary["previous"] = json!({"version":old.version,"changes":diff.changes});
    }
    write_report(&reports.join("frequent.json"), &summary)?;
    write_report(&reports.join("errors-frequent.json"), &errors)?;
    let record = json!({"runtime":RUNTIME,"keysSha256":hash,"version":version,
        "ranks":{"whole":whole.ranks,"screen":screen.ranks}});
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(history)?;
    writeln!(log, "{record}")?;
    Ok(summary)
}

#[test]
fn top_five_loss_includes_a_missing_word_but_not_an_existing_miss() {
    assert!(lost(5, 6, 5));
    assert!(lost(1, 0, 5));
    assert!(!lost(1, 5, 5));
    assert!(!lost(0, 0, 5));
    assert!(!lost(6, 0, 5));
}
