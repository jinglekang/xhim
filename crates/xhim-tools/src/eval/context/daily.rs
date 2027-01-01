use super::{Cases, run, show_changes};
use crate::metrics::{Comparison, Counts, Ranks, percent, validate};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::fs;
use xhim_core::{Engine, Session};

// Generate a single horizontal QWERTY substitution, independent of the
// engine's own adjacency table. Both halves of a syllable must be sampled.
fn neighbor(keys: &str, sample: usize) -> Result<String> {
    ensure!(
        (4..=14).contains(&keys.len())
            && keys.len().is_multiple_of(2)
            && keys.bytes().all(|b| b.is_ascii_lowercase()),
        "无效的邻键用例"
    );
    let pos = sample % keys.len();
    let key = keys.as_bytes()[pos];
    let mut bytes = keys.as_bytes().to_vec();
    for row in [b"qwertyuiop".as_slice(), b"asdfghjkl", b"zxcvbnm"] {
        if let Some(i) = row.iter().position(|b| *b == key) {
            bytes[pos] = if i == 0 || (i + 1 < row.len() && (sample / keys.len()).is_multiple_of(2))
            {
                row[i + 1]
            } else {
                row[i - 1]
            };
            return Ok(String::from_utf8(bytes)?);
        }
    }
    anyhow::bail!("键位不在 QWERTY 键盘中")
}

pub fn daily_coverage() -> Result<Value> {
    let buf = fs::read("tests/cases/daily.json")?;
    let groups: IndexMap<String, Vec<[String; 2]>> = serde_json::from_slice(&buf)?;
    let mut cases = Cases::new();
    for (group, samples) in groups {
        ensure!(!samples.is_empty(), "日常输入组不能为空");
        for (i, [keys, goal]) in samples.into_iter().enumerate() {
            ensure!(
                !keys.is_empty() && keys.is_ascii() && !goal.is_empty(),
                "无效的日常样本"
            );
            if group == "typo" {
                let wrong = neighbor(&keys, i)?;
                for (name, code) in [
                    ("clean", &keys),
                    ("guard", &keys),
                    ("noise", &wrong),
                    ("corrected", &wrong),
                ] {
                    cases.entry(name.into()).or_default().push([
                        String::new(),
                        code.clone(),
                        goal.clone(),
                    ]);
                }
            } else {
                cases
                    .entry(group.clone())
                    .or_default()
                    .push([String::new(), keys, goal]);
            }
        }
    }
    let data = serde_json::to_vec(&cases)?;
    run("daily", "日常逐键输入", cases, &data)
}

fn type_keys(engine: &Engine, keys: &str, correct: bool) -> Result<Vec<String>> {
    let mut session = Session::default();
    for n in 1..keys.len() {
        session.compose(engine, &keys[..n], "", correct);
    }
    let result = session.compose(engine, keys, "", correct);
    validate(&result.code, &result.items)?;
    ensure!(result.parts(0).concat() == keys, "分句未能还原按键");
    Ok((0..result.items.len().min(10))
        .map(|i| result.text(i))
        .collect())
}

// Score the same suffix alone and after the preceding clause. A miss in
// the prefix must not count as a second miss in the suffix.
#[derive(Default)]
struct Boundary {
    alone: Counts,
    joined: Counts,
}

fn record_boundary(
    groups: &mut IndexMap<&'static str, Boundary>,
    engine: &Engine,
    keys: &str,
    goal: &str,
    joined: &[String],
) -> Result<()> {
    let (name, mark, key) = [
        ("comma", '，', ','),
        ("period", '。', '.'),
        ("newline", '\n', '\n'),
    ]
    .into_iter()
    .find(|(_, mark, _)| goal.contains(*mark))
    .context("缺少分句符号")?;
    let (_, suffix) = goal.split_once(mark).context("缺少目标分句")?;
    let (_, code) = keys.split_once(key).context("缺少分句按键")?;
    ensure!(!suffix.is_empty() && !code.is_empty(), "末句为空");
    let boundary = groups.entry(name).or_default();
    let alone = type_keys(engine, code, false)?;
    let items: Vec<_> = alone.iter().map(String::as_str).collect();
    boundary.alone.record(&items, suffix);
    let tails: Vec<_> = joined
        .iter()
        .map(|s| s.rsplit_once(mark).map_or("", |(_, tail)| tail))
        .collect();
    boundary.joined.record(&tails, suffix);
    Ok(())
}

#[derive(Default)]
pub(super) struct Daily {
    boundaries: IndexMap<&'static str, Boundary>,
}

impl Daily {
    pub(super) fn query(
        &mut self,
        engine: &Engine,
        group: &str,
        keys: &str,
        goal: &str,
    ) -> Result<Vec<String>> {
        let texts = type_keys(engine, keys, matches!(group, "guard" | "corrected"))?;
        if group == "punctuation" {
            record_boundary(&mut self.boundaries, engine, keys, goal, &texts)?;
        }
        Ok(texts)
    }

    pub(super) fn report(self, ranks: &Ranks, summary: &mut Value) -> Result<()> {
        for (label, boundary) in self.boundaries {
            let mut change = Comparison::default();
            change.add(label, &boundary.joined.ranks, &boundary.alone.ranks)?;
            let alone = boundary.alone.scores()?;
            let joined = boundary.joined.scores()?;
            println!(
                "  {label} 末句首选（单独输入 → 连打） {:.2}% → {:.2}%",
                alone.top1, joined.top1
            );
            summary["boundaries"][label] = json!({
                "alone": alone, "joined": joined, "changes":change.changes[label]
            });
        }
        for (key, off, on) in [("clean", "clean", "guard"), ("typo", "noise", "corrected")] {
            let before = ranks.get(off).context("缺失纠错对照组")?;
            let after = ranks.get(on).context("缺失纠错实验组")?;
            let mut change = Comparison::default();
            change.add(key, after, before)?;
            show_changes("开启邻键纠错的影响", &change);
            summary["correction"][key] = json!(change.changes[key]);
            let top = &change.changes[key]["top1"];
            let (label, count, eligible) = if key == "clean" {
                (
                    "正确首选被改错",
                    top.lost,
                    before.iter().filter(|&&r| r == 1).count(),
                )
            } else {
                (
                    "误触后恢复首选",
                    top.gained,
                    before.iter().filter(|&&r| r != 1).count(),
                )
            };
            let rate = (eligible > 0).then(|| percent(count as i64, eligible));
            summary["correction"][key]["effect"] = json!({
                "count":count, "eligible":eligible, "percent":rate
            });
            if let Some(value) = rate {
                println!("  {label} {count}/{eligible}  {value:.2}%");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_rates_only_count_opportunities_to_improve_or_regress() {
        let mut ranks = Ranks::from([
            ("clean".into(), vec![1, 1, 2]),
            ("guard".into(), vec![1, 0, 1]),
            ("noise".into(), vec![2, 0, 1]),
            ("corrected".into(), vec![1, 0, 2]),
        ]);
        let mut report = json!({});
        Daily::default().report(&ranks, &mut report).unwrap();
        for key in ["clean", "typo"] {
            assert_eq!(
                report["correction"][key]["effect"],
                json!({"count":1, "eligible":2, "percent":50.})
            );
        }
        ranks["clean"].fill(0);
        ranks["noise"].fill(1);
        Daily::default().report(&ranks, &mut report).unwrap();
        for key in ["clean", "typo"] {
            assert_eq!(
                report["correction"][key]["effect"],
                json!({"count":0, "eligible":0, "percent":null})
            );
        }
    }

    #[test]
    fn substitutions_are_single_horizontal_neighbors() {
        for (i, expected) in ["wpal", "qoal", "qpsl", "qpak"].iter().enumerate() {
            assert_eq!(neighbor("qpal", i).unwrap(), *expected);
        }
        assert_eq!(neighbor("wuqi", 0).unwrap(), "euqi");
        assert_eq!(neighbor("wuqi", 4).unwrap(), "quqi");
        for bad in ["", "ni", "1234", "中文", "abcde"] {
            assert!(neighbor(bad, 0).is_err());
        }
    }
}
