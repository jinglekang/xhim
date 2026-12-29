//! Recover conversational readings at a pause. The lookup uses the complete
//! spelling, so a continuation can supersede the provisional ending.
use super::{Candidate, Ranker, best_chinese};
use crate::Engine;
use anyhow::{Result, ensure};
use std::collections::HashMap;
use xhim_model::{Model, Scorer};

pub(super) type Readings = [(String, f64)];
pub(super) type Dialogue = HashMap<String, Box<Readings>>;

pub(super) fn validate(entries: &Dialogue) -> Result<()> {
    for (code, words) in entries {
        ensure!(
            code.len() >= 4
                && code.bytes().all(|b| b.is_ascii_lowercase())
                && !words.is_empty()
                && words
                    .iter()
                    .all(|(s, weight)| s.chars().count() * 2 == code.len()
                        && s.chars().all(|c| ('一'..='鿿').contains(&c))
                        && (0.0..=6.).contains(weight)),
            "Invalid dialogue reading"
        );
    }
    Ok(())
}

impl Ranker {
    pub(super) fn spoken_suffix(&self, code: &str) -> Option<(usize, &Readings)> {
        if !code.len().is_multiple_of(2) || !code.is_ascii() {
            return None;
        }
        (0..=code.len().checked_sub(6)?)
            .step_by(2)
            .find_map(|i| self.dialogue.get(&code[i..]).map(|v| (i, v.as_ref())))
    }

    pub(crate) fn dialogue_tail(
        &self,
        engine: &Engine,
        lm: &Model,
        code: &str,
        context: &str,
        rows: &mut Vec<Candidate>,
    ) {
        // A standalone reply is evidence for the whole composition only.
        // Never borrow it from the end of a longer word or an earlier commit.
        if code.len() == 4 {
            if context.is_empty()
                && !engine.lex.en.contains_key(code)
                && let Some(readings) = self.dialogue.get(code)
            {
                rank_replies(lm, code, rows, readings);
            }
            return;
        }
        let Some((start, entries)) = self.spoken_suffix(code) else {
            return;
        };
        let Some(first) = best_chinese(rows, code.len()) else {
            return;
        };
        if first.kind != "exact" {
            return;
        }

        // Preserve the words preceding the match, including their segmentation.
        let mut offset = 0;
        let Some(part) = first.parts.iter().position(|p| {
            let boundary = offset == start;
            offset += p.len();
            boundary
        }) else {
            return;
        };
        let Some((at, _)) = first.text.char_indices().nth(start / 2) else {
            return;
        };
        let (prefix, old) = first.text.split_at(at);
        let keys = &code[start..];
        let incumbent = entries.iter().find(|(s, _)| s == old);
        if incumbent.is_some() {
            if entries.len() == 1 {
                return;
            }
        } else if first.parts.len() == 1 || engine.has_direct_word(keys, old) {
            return;
        }

        // Compare all spellings against the same history. Keep the original
        // leader when it has direct support, but restore its close alternatives.
        let state = lm.start(&format!("{context}{prefix}"));
        let mut scorer = Scorer::default();
        let base = scorer.advance(lm, state, old).1;
        let first = first.clone();
        for (phrase, weight) in entries {
            if phrase == &first.text[at..] {
                continue;
            }
            let gap = scorer.advance(lm, state, phrase).1 - base;
            // Bound the margin to one cost unit so personal selections can
            // break a close contest. Preserve order even for strong evidence.
            let margin = if let Some((_, prior)) = incumbent {
                1. / (1. + (weight - prior - gap).exp())
            } else {
                let advantage = 4. + weight - gap.max(0.);
                if advantage <= 0. {
                    continue;
                }
                -advantage / (1. + advantage)
            };
            let mut row = first.clone();
            row.text.truncate(at);
            row.text.push_str(phrase);
            row.parts.truncate(part);
            if phrase.ends_with(|c| self.endings.contains_key(&c)) {
                let (stem, last) = keys.split_at(keys.len() - 2);
                row.parts.extend([stem.into(), last.into()]);
            } else {
                row.parts.push(keys.into());
            }
            row.cost += margin;
            if let Some(existing) = rows.iter_mut().find(|r| r.text == row.text) {
                if existing.kind == "exact" {
                    *existing = row;
                }
            } else {
                rows.push(row);
            }
        }
    }
}

fn rank_replies(lm: &Model, code: &str, rows: &mut [Candidate], readings: &Readings) {
    let Some(first) = best_chinese(rows, code.len()).filter(|r| r.kind == "exact") else {
        return;
    };
    let support = |text: &str| {
        readings
            .iter()
            .find(|(word, _)| word == text)
            .filter(|_| lm.word_score(code, text).is_some_and(|s| s >= 6.))
            .map_or(0., |(_, weight)| *weight)
    };
    let best = first.cost;
    let prior = support(&first.text);
    for row in rows {
        if row.kind == "exact" && row.syllables.len() == 2 {
            // Only the extra support over the current leader matters. Leave
            // room for a learned selection to win a close contest.
            let gain = (support(&row.text) - prior).max(0.);
            row.cost = (row.cost - gain).max(best - 1.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_supported_leader_does_not_hide_a_pruned_homophone() {
        let engine =
            Engine::load(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"))
                .unwrap();
        let rank = engine.rank.as_ref().unwrap();
        let lm = engine.lm.as_ref().unwrap();
        let first = Candidate {
            text: "很想你".into(),
            parts: vec!["hfxlni".into()],
            syllables: vec![0..2, 2..4, 4..6],
            kind: "exact",
            cost: 20.,
        };
        let mut rows = vec![first.clone()];
        for _ in 0..2 {
            rank.dialogue_tail(&engine, lm, "hfxlni", "", &mut rows);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0], first);
            assert_eq!(rows[1].text, "很像你");
            assert!(rows[1].cost > first.cost && rows[1].cost <= first.cost + 1.);
            assert_eq!(rows[1].syllables, first.syllables);
        }
    }

    #[test]
    fn reject_invalid_phonetic_spans_and_support() {
        for data in [
            json!({"aa":[["甲",3.]]}),
            json!({"aabbcc":[]}),
            json!({"aabbcc":[["甲乙",3.]]}),
            json!({"aaBbcc":[["甲乙丙",3.]]}),
            json!({"aabbcc":[["甲乙X",3.]]}),
            json!({"aabbcc":[["甲乙丙",7.]]}),
        ] {
            assert!(validate(&serde_json::from_value(data).unwrap()).is_err());
        }
    }
}
