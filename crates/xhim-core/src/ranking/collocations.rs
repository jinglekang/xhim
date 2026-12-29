//! Distributional evidence for a single syllable adjoining a two-syllable
//! word. Match the entire reading, including any already committed part.
use super::{Candidate, Model, Ranker, Route, is_full_chinese};
use anyhow::{Result, ensure};
use indexmap::IndexMap;
use serde::Deserialize;
use xhim_model::Grammar;

#[derive(Deserialize)]
pub(super) struct Association(String, u8, f64);

pub(super) type Table = IndexMap<String, Vec<Association>>;
// Keyed by the last committed character and the last typed syllable.
// Keep references to the original groups so competing readings survive.
pub(super) type Joins = Vec<(char, [u8; 2], usize)>;

pub(super) fn index(table: &Table) -> Result<Joins> {
    let mut joins = Vec::with_capacity(2 * table.len());
    for (group, (keys, entries)) in table.iter().enumerate() {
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
        for Association(text, ..) in entries {
            for ch in text.chars().take(2) {
                joins.push((ch, [keys.as_bytes()[4], keys.as_bytes()[5]], group));
            }
        }
    }
    joins.sort_unstable();
    joins.dedup();
    Ok(joins)
}

pub(crate) struct Contexts<'a> {
    raw: &'a str,
    head: &'a [Association],
    tail: &'a [Association],
}

impl Ranker {
    fn nearby(&self, key: (char, [u8; 2])) -> impl Iterator<Item = (&str, &Association)> + Clone {
        let start = self
            .joins
            .partition_point(|&(ch, pair, _)| (ch, pair) < key);
        self.joins[start..]
            .iter()
            .take_while(move |&&(ch, pair, _)| (ch, pair) == key)
            .filter_map(|&(_, _, group)| self.contexts.get_index(group))
            .flat_map(move |(code, entries)| entries.iter().map(|e| (code.as_str(), e)))
    }

    // Compare only the uncommitted suffix. The spelling of a polyphonic
    // prefix comes from each matching association, never from guessing it.
    pub(crate) fn continue_context(
        &self,
        lm: &Model,
        raw: &str,
        context: &str,
        rows: &mut Vec<Candidate>,
    ) {
        let mut prior = context.char_indices().rev();
        let (Some((pos, ch)), Some(&last)) = (prior.next(), raw.as_bytes().last_chunk::<2>())
        else {
            return;
        };
        let prefix = match raw.len() {
            2 => prior.next().map(|(start, _)| &context[start..]),
            4 => Some(&context[pos..]),
            _ => return,
        };
        let entries = self.nearby((ch, last));
        if entries.clone().next().is_none() {
            return;
        }
        let matches = entries
            .clone()
            .filter(|(k, e)| k.ends_with(raw) && prefix.is_some_and(|p| e.0.starts_with(p)));
        let Some(first) = super::best_chinese(rows, raw.len()).filter(|r| r.kind == "exact") else {
            return;
        };
        // When the entire triple is unseen, a learned ending may still
        // overlap by one character. Require independent word evidence for
        // the pair before considering it against the current reading.
        let Some(prefix) = prefix.filter(|_| matches.clone().next().is_some()) else {
            if raw.len() != 2 {
                return;
            }
            let before = &context[pos..];
            let old = format!("{before}{}", first.text);
            let best = entries
                .filter_map(|(code, entry)| {
                    if entry.1 != 2 {
                        return None;
                    }
                    let pair = &entry.0[3..];
                    let suffix = pair.strip_prefix(before)?;
                    let prior = lm.word_score(&code[2..], &old).unwrap_or_default();
                    let support = lm.word_score(&code[2..], pair)?;
                    (support >= 6. && support > prior).then_some((suffix, support - prior))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((suffix, gain)) = best {
                super::continuation::complete(
                    raw,
                    rows,
                    suffix,
                    first.cost - 0.5 * gain / (1. + gain),
                    0,
                );
            }
            return;
        };
        let leader = format!("{prefix}{}", first.text);
        let base = first.cost;
        let supported = matches.clone().any(|(_, entry)| entry.0 == leader);
        let whole = lm.word_score(raw, &first.text).unwrap_or_default();
        for (code, entry) in matches {
            if entry.0 == leader {
                continue;
            }
            let tail = &entry.0[prefix.len()..];
            // Preserve the contextual choice between two supported homophones
            // and strong standalone words when the overlap is weak.
            let guard = whole >= 10. && whole - lm.word_score(raw, tail).unwrap_or_default() > 2.;
            let gap = if supported || guard {
                1.
            } else {
                let diff = entry.gap(lm, code, &leader);
                let scale = if raw.len() == 2 { 0.5 } else { 1. };
                scale * diff / (1. + diff.abs())
            };
            let boundary = (2 * entry.1 as usize).saturating_sub(code.len() - raw.len());
            super::continuation::complete(raw, rows, tail, base + gap, boundary);
        }
    }

    pub(crate) fn contexts<'a>(&'a self, raw: &'a str) -> Option<Contexts<'a>> {
        if raw.len() < 6
            || !raw.len().is_multiple_of(2)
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

impl Association {
    fn gap(&self, lm: &Model, code: &str, leader: &str) -> f64 {
        let guard = lm.word_score(code, leader).unwrap_or_default().max(0.);
        let strength = lm
            .word_score(code, &self.0)
            .unwrap_or_default()
            .clamp(-2., 8.);
        if guard >= 6. && guard - strength > 2. {
            1.
        } else {
            0.72 * (guard - strength) - self.2
        }
    }
}

impl Contexts<'_> {
    // A final single (2+1) loses its sentence-final evidence when the next
    // syllable arrives. It can now be the beginning of a new word.
    fn applies(&self, entry: &Association, end: usize) -> bool {
        end == self.raw.len() || entry.1 == 1
    }

    fn matching(&self, word: &str, end: usize) -> Option<&Association> {
        let entries = if end == 6 { self.head } else { self.tail };
        entries
            .iter()
            .filter(|e| e.0 == word && self.applies(e, end))
            .max_by(|a, b| a.2.total_cmp(&b.2))
    }

    // A rare first component may be pruned before the second one is
    // available. Reserve space only while searching, not in the final cost.
    pub(crate) fn retain_stem(&self, routes: &mut [Route], end: usize) {
        if self.tail.is_empty() || !matches!(self.raw.len() - end, 2 | 4) {
            return;
        }
        let start = self.raw.len() - 6;
        for r in routes {
            if r.row.kind == "exact"
                && r.chinese_ends == r.ends
                && let Some(stem) = r.row.text.get(start / 2 * 3..)
                && let Some(weight) = self
                    .tail
                    .iter()
                    .filter(|e| 2 * e.1 as usize == end - start && e.0.starts_with(stem))
                    .map(|e| e.2)
                    .reduce(f64::max)
            {
                r.row.cost -= 5. + weight;
            }
        }
    }

    pub(crate) fn retain(&self, routes: &mut [Route], end: usize) {
        if end != 6 && end != self.raw.len() {
            return;
        }
        for r in routes {
            if r.row.kind == "exact"
                && r.chinese_ends == r.ends
                && let Some(word) = r.row.text.get((end - 6) / 2 * 3..)
                && let Some(entry) = self.matching(word, end)
            {
                r.row.cost -= 5. + entry.2;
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
        };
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
            for row in rows
                .iter_mut()
                .filter(|r| r.kind == "exact" && is_full_chinese(r, n))
            {
                let Some((word, other)) = split(&row.text, n, end) else {
                    continue;
                };
                let Some(entry) = self.matching(word, end) else {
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
                let gap = entry.gap(lm, keys, top).clamp(-2., 3.) - if particle { 0.5 } else { 0. };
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
        for raw in ["aabbc", "aabbccd", "aabbccDD", "xxaabbccyy", "ddeeffxx"] {
            assert!(model.contexts(raw).is_none(), "{raw}");
        }
        assert!(model.contexts("aabbccddeeffgg").is_some());
        let both = model.contexts("aabbccddeeff").unwrap();
        assert_eq!(both.matching("甲乙丙", 6).map(|e| e.2), Some(3.));
        assert_eq!(both.matching("甲乙丁", 6).map(|e| e.2), None);
        assert_eq!(both.matching("丁香花", 12).map(|e| e.2), Some(4.));
        let repeated = model.contexts("ddeeffddeeff").unwrap();
        assert_eq!(repeated.matching("丁香花", 6).map(|e| e.2), None);
        assert_eq!(repeated.matching("丁香花", 12).map(|e| e.2), Some(4.));
    }
}
