//! Distributional evidence for a single syllable adjoining a two-syllable
//! word. Only exact paths already produced by the lexicon can receive it.
use super::{Candidate, Model, Ranker, Route, is_full_chinese};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::HashMap;
use xhim_model::Grammar;

#[derive(Deserialize)]
pub(super) struct Association(String, u8, f64);

type Table = HashMap<String, Vec<Association>>;

pub(super) fn validate(table: &Table) -> Result<()> {
    for (keys, entries) in table {
        ensure!(
            keys.len() == 6
                && keys.bytes().all(|b| b.is_ascii_lowercase())
                && !entries.is_empty()
                && entries.iter().all(|Association(text, split, weight)| {
                    text.chars().count() == 3
                        && text.chars().all(|ch| ('一'..='鿿').contains(&ch))
                        && matches!(split, 1 | 2)
                        && (0.0..=10.).contains(weight)
                }),
            "Invalid collocation score"
        );
    }
    Ok(())
}

pub(crate) struct Contexts<'a> {
    raw: &'a str,
    head: &'a [Association],
    tail: &'a [Association],
}

impl Ranker {
    pub(crate) fn contexts<'a>(&'a self, raw: &'a str, context: &str) -> Option<Contexts<'a>> {
        if !(6..=12).contains(&raw.len())
            || !raw.len().is_multiple_of(2)
            || !context.is_empty()
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
        {
            return None;
        }
        let lookup = |key: &str| self.contexts.get(key).map_or(&[][..], Vec::as_slice);
        let head = lookup(&raw[..6]);
        let tail = if raw.len() > 6 {
            lookup(&raw[raw.len() - 6..])
        } else {
            &[]
        };
        let hints = Contexts { raw, head, tail };
        (head.iter().any(|e| hints.applies(e, 6)) || !tail.is_empty()).then_some(hints)
    }
}

impl Contexts<'_> {
    // A final single (2+1) loses its sentence-final evidence when the next
    // syllable arrives. It can now be the beginning of a new word.
    fn applies(&self, entry: &Association, end: usize) -> bool {
        end == self.raw.len() || entry.1 == 1
    }

    fn weight(&self, word: &str, end: usize) -> Option<f64> {
        let entries = if end == 6 { self.head } else { self.tail };
        entries
            .iter()
            .filter(|e| e.0 == word && self.applies(e, end))
            .map(|e| e.2)
            .reduce(f64::max)
    }

    pub(crate) fn retain(&self, routes: &mut [Route], end: usize) {
        if end != 6 && end != self.raw.len() {
            return;
        }
        for r in routes {
            if r.row.kind == "exact"
                && r.chinese_ends == r.ends
                && let Some(word) = r.row.text.get((end - 6) / 2 * 3..)
                && let Some(score) = self.weight(word, end)
            {
                r.row.cost -= 5. + score;
            }
        }
    }

    // A tail may also change its left neighbour when the overlapping
    // word and the full dialogue reading independently prefer that change.
    fn confirms_prefix(&self, lm: &Model, grammar: &Grammar, leader: &str, text: &str) -> bool {
        let keys = &self.raw[..self.raw.len() - 4];
        let score = |s: &str| lm.word_score(keys, s.get(..keys.len() / 2 * 3)?);
        let Some(new) = score(text) else { return false };
        new >= 6.
            && new >= score(leader).unwrap_or_default() + 2.
            && grammar.score(text, true)[2] + 6. <= grammar.score(leader, true)[2]
    }

    pub(crate) fn adjust(
        &self,
        ranker: &Ranker,
        lm: &Model,
        grammar: &Grammar,
        rows: &mut [Candidate],
    ) {
        let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
            return;
        };
        let n = self.raw.len();
        if first.kind != "exact"
            || first.parts.len() == 1
            || first.syllables.is_empty()
            || n > 6
                && lm
                    .word_score(self.raw, &first.text)
                    .is_some_and(|s| s >= 6.)
        {
            return;
        }
        let leader = first.text.clone();
        let cost = first.cost;
        for (end, entries) in [(6, self.head), (n, self.tail)] {
            if entries.is_empty() {
                continue;
            }
            let keys = &self.raw[end - 6..end];
            let Some((top, rest)) = split(&leader, n, end) else {
                continue;
            };
            let guard = lm.word_score(keys, top).unwrap_or_default().max(0.);
            for row in rows
                .iter_mut()
                .filter(|r| r.kind == "exact" && is_full_chinese(r, n))
            {
                let Some((word, other)) = split(&row.text, n, end) else {
                    continue;
                };
                let Some(score) = self.weight(word, end) else {
                    continue;
                };
                // Outside the window, allow a final particle or an
                // independently supported word that crosses the boundary.
                let particle =
                    n == 8 && end == 6 && other.ends_with(|c| ranker.endings.contains_key(&c));
                if !particle {
                    if word == top {
                        continue;
                    }
                    if other != rest {
                        let overlap = end == n && entries.iter().any(|e| e.0 == word && e.1 == 1);
                        if !overlap || !self.confirms_prefix(lm, grammar, &leader, &row.text) {
                            continue;
                        }
                    }
                }
                // A strongly supported whole word outranks a much weaker
                // pairing. Limit the margin so personal choices still matter.
                let strength = lm.word_score(keys, word).unwrap_or_default().clamp(-2., 8.);
                let gap = if guard >= 6. && guard - strength > 2. {
                    1.
                } else {
                    (0.72 * (guard - strength) - score).clamp(-2., 3.)
                        - if particle { 0.5 } else { 0. }
                };
                row.cost = row.cost.min(cost + gap);
            }
        }
    }
}

// Outside the three-syllable window each Han character occupies three
// UTF-8 bytes. Inside it the previous leader can include a Latin spelling.
fn split(s: &str, n: usize, end: usize) -> Option<(&str, &str)> {
    let outside = 3 * (n / 2 - 3);
    if end == 6 {
        s.split_at_checked(s.len().checked_sub(outside)?)
    } else {
        let (rest, word) = s.split_at_checked(outside)?;
        Some((word, rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(entries: Value) -> Result<Ranker> {
        let model =
            json!({"weights": vec![0.;10], "endings": {}, "contexts": entries,"dialogue":{}});
        Ranker::read(&serde_json::to_vec(&model)?)
    }

    #[test]
    fn rejects_unusable_collocation_scores() {
        for entries in [
            json!({"aabb": [["甲乙丙", 1, 3.]]}),
            json!({"aabbc1": [["甲乙丙", 1, 3.]]}),
            json!({"aabbcc": []}),
            json!({"aabbcc": [["甲乙", 1, 3.]]}),
            json!({"aabbcc": [["甲乙a", 1, 3.]]}),
            json!({"aabbcc": [["甲乙丙", 0, 3.]]}),
            json!({"aabbcc": [["甲乙丙", 1, 11.]]}),
        ] {
            assert!(read(entries).is_err());
        }
    }

    #[test]
    fn only_current_complete_windows_receive_evidence() {
        let model = read(json!({
            "aabbcc": [["甲乙丙", 1, 3.]],
            "ddeeff": [["丁香花", 2, 4.]]
        }))
        .unwrap();
        for raw in [
            "aabbc",
            "aabbccd",
            "aabbccDD",
            "xxaabbccyy",
            "aabbccddeeffgg",
            "ddeeffxx",
        ] {
            assert!(model.contexts(raw, "").is_none(), "{raw}");
        }
        assert!(model.contexts("aabbcc", "已输入").is_none());
        let both = model.contexts("aabbccddeeff", "").unwrap();
        assert_eq!(both.weight("甲乙丙", 6), Some(3.));
        assert_eq!(both.weight("甲乙丁", 6), None);
        assert_eq!(both.weight("丁香花", 12), Some(4.));
        let repeated = model.contexts("ddeeffddeeff", "").unwrap();
        assert_eq!(repeated.weight("丁香花", 6), None);
        assert_eq!(repeated.weight("丁香花", 12), Some(4.));
    }
}
