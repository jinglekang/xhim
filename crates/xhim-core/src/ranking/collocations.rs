//! Distributional evidence for a single syllable adjoining a two-syllable
//! word. Match the entire reading, including any already committed part.
use super::{Ranker, Route};
use anyhow::{Result, ensure};
use indexmap::IndexMap;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Association(String, u8, f64);

pub(super) type Table = IndexMap<String, Vec<Association>>;
// The same learned spelling can straddle a commit. Index the untyped
// suffix by committed text, without guessing readings for that text.
pub(super) type Suffixes = std::collections::HashMap<String, Vec<(String, f64)>>;

pub(super) fn by_suffix(table: &Table) -> Suffixes {
    let mut suffixes = Suffixes::new();
    for (keys, entries) in table {
        for Association(word, _, weight) in entries {
            for offset in [1, 2] {
                let (prefix, tail) = word.split_at(offset * 3);
                let k = format!("{prefix}{}", &keys[offset * 2..]);
                suffixes
                    .entry(k)
                    .or_default()
                    .push((tail.to_owned(), *weight));
            }
        }
    }
    suffixes
}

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
    pub(crate) fn continuations(&self, context: &str, raw: &str) -> &[(String, f64)] {
        if !matches!(raw.len(), 2 | 4) || context.is_empty() {
            return &[];
        }
        let bytes = (3 - raw.len() / 2) * 3;
        let Some(tail) = context
            .len()
            .checked_sub(bytes)
            .and_then(|start| context.get(start..))
        else {
            return &[];
        };
        self.committed
            .get(&format!("{tail}{raw}"))
            .map_or(&[], Vec::as_slice)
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(entries: Value) -> Result<Ranker> {
        let model = json!({"weights": vec![0.;10], "endings": {}, "contexts": entries,"fusion":[0.4,0.5,0.5,0.]});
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
