//! Incremental language evidence used only during beam pruning.
mod technical;
pub(crate) use technical::Technical;

use super::{Candidate, Route, WORD, lexicon::LONG_WORD_KEYS, ranking};
use std::collections::HashMap;
use xhim_model::{Evidence, Language, Prefix};

pub(super) struct Analysis<'a> {
    raw: &'a str,
    model: &'a Language,
    terms: &'a Technical,
    pub(super) contexts: Option<ranking::Contexts<'a>>,
    keys: Option<Evidence>,
    phonetic: Option<Vec<[f32; 60]>>,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(raw: &'a str, context: &str, engine: &'a super::Engine) -> Option<Self> {
        let model = engine.language.as_ref()?;
        let contexts = engine.rank.as_ref().and_then(|r| r.contexts(raw));
        if !(6..=64).contains(&raw.len())
            || (contexts.is_none()
                && raw.len() <= 8
                && context.ends_with(|c: char| !c.is_ascii_alphabetic()))
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
        {
            return None;
        }
        let keys = model.keys.evaluate(raw);
        Some(Self {
            raw,
            model,
            terms: &engine.lex.technical,
            contexts,
            keys,
            phonetic: model.phonetic.evaluate(raw, &model.reviewer),
        })
    }

    fn aligned(&self, text: &str) -> ([f64; 4], u64) {
        let mut scores = [0.; 4];
        let mut mask = 0u64;
        let mut pos = 0;
        let raw = self.raw.as_bytes();
        for c in text.chars() {
            if pos >= raw.len() {
                break;
            }
            let evidence = self.keys.as_ref().and_then(|k| k.position(pos));
            if c.is_ascii() {
                mask |= 1u64 << pos;
                if let Some(t) = evidence {
                    let label = if c.is_ascii_lowercase() { 1 } else { 2 };
                    let best = t[1].max(t[2]);
                    scores[1] -= f64::from(best);
                    scores[2] += f64::from((best - t[label]).min(4.));
                }
                pos += 1;
            } else {
                if let Some(t) = evidence
                    && pos + 1 < raw.len()
                {
                    let slot = self.model.reviewer.class(raw[pos], raw[pos + 1], c);
                    scores[0] += slot.map_or(8., |j| -f64::from(t[6 + j]));
                    if mask == 0
                        && let Some(p) = &self.phonetic
                    {
                        scores[3] += slot.map_or(9., |j| f64::from(p[pos / 2][j]));
                    }
                    if let Some(f) = self.keys.as_ref().and_then(|k| k.position(pos + 1)) {
                        scores[1] -= 0.5 * f64::from(t[5] + f[4]);
                    }
                }
                pos += 2;
            }
        }
        (scores, mask)
    }

    pub(super) fn prefixes(&self) -> Vec<Prefix> {
        vec![self.model.grammar.start()]
    }

    // Compare character readings inside a common segmentation first. A Latin
    // word contributes one grammar token but can consume many keys, so its
    // raw surprise cannot be compared directly with several Han characters.
    fn score<'b>(&self, pool: impl Iterator<Item = (&'b mut Candidate, [f64; 3], f64)>) {
        let mut scores = Vec::new();
        let mut min = f64::INFINITY;
        let mut groups = HashMap::new();
        for (row, [wiki, docs, chat], coverage) in pool {
            let ([character, language, case, phonetic], mask) = self.aligned(&row.text);
            let letters = f64::from(mask.count_ones());
            let grammar = wiki.min(docs - 1.6).min(chat + 0.2) + 0.9 * letters;
            let mut reading = character * 0.14 + grammar * 1.05;
            let mut boundary = language * 0.60 + case * 0.28;
            if mask == 0 {
                reading += 0.85 * phonetic;
            } else {
                boundary += self.terms.penalty(&row.text, wiki.min(chat) - docs);
            }
            let best = groups.entry(mask).or_insert(f64::INFINITY);
            *best = best.min(reading);
            min = min.min(reading);
            scores.push((row, reading, boundary, mask, coverage));
        }

        let (mut floor, mut previous) = (f64::INFINITY, f64::INFINITY);
        let factor = 0.31;
        let scale = if self.raw.len() > 24 { 0.55 } else { 1. };
        for (row, reading, boundary, mask, coverage) in &mut scores {
            let best = groups[mask];
            let split = *boundary + 0.25 * (best - min).min(24.);
            previous = previous.min(row.cost);
            // Long dictionary expressions have their own reading and cost.
            // Only the remaining characters need full homophone rescoring.
            let uncovered = 1. - *coverage;
            let homophones = factor * (*reading - best) * uncovered;
            row.cost += scale * (homophones + factor * split);
            floor = floor.min(row.cost);
        }
        // Keep literal, incomplete and personal alternatives on their original scale.
        for (row, _, _, _, _) in scores {
            row.cost -= floor - previous;
        }
    }
    pub(super) fn prune(&self, end: usize, rows: &mut Vec<Route>, prefixes: &mut Vec<Prefix>) {
        if let Some(hints) = &self.contexts {
            hints.retain(rows, end);
        }
        if rows.len() < 2 {
            for r in rows {
                r.search_cost = r.row.cost;
            }
            return;
        }
        let best = rows
            .iter()
            .map(|r| r.row.cost)
            .fold(f64::INFINITY, f64::min);
        rows.retain(|r| r.row.cost <= best + 23.);
        const MAX: usize = 192;
        if rows.len() > MAX {
            rows.select_nth_unstable_by(MAX, |a, b| a.row.cost.total_cmp(&b.row.cost));
            rows.truncate(MAX);
        }
        for r in &mut *rows {
            r.search_cost = r.row.cost;
        }
        self.score(rows.iter_mut().filter(|r| eligible(&r.row)).map(|r| {
            let (state, score) = self.model.grammar.extend(prefixes[r.prefix], &r.row.text);
            r.prefix = prefixes.len();
            prefixes.push(state);
            // A complete long edge must survive beam pruning even when
            // its rare characters are outside the phonetic vocabulary.
            let whole =
                end >= LONG_WORD_KEYS && r.ends.is_power_of_two() && r.ends == r.chinese_ends;
            (&mut r.row, score, f64::from(whole))
        }));
        if let Some(hints) = &self.contexts {
            hints.retain_stem(rows, end);
        }
    }
}

fn eligible(r: &Candidate) -> bool {
    r.kind == "exact" && !r.text.is_ascii()
}

pub(super) fn clause(window: &str) -> &str {
    window
        .rsplit(|c: char| !matches!(c, '一'..='鿿' | ' ' | '\t') && !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .trim_start()
}

#[test]
fn phonetic_costs_use_following_syllables_only_on_complete_input() {
    let engine = crate::Engine::load("../../model").unwrap();
    let language = engine.language.unwrap();
    let evaluate = |keys| language.phonetic.evaluate(keys, &language.reviewer);
    for invalid in [
        "",
        "uiui",
        "uiuib",
        "ui12ba",
        "ui你a",
        "uiuiuiuiuiuiuiuiuiuiuiuiui",
    ] {
        assert!(evaluate(invalid).is_none());
    }
    let original = evaluate("uiuiba").unwrap();
    let changed = evaluate("uiuiqq").unwrap();
    assert_eq!(original.len(), 3);
    assert_ne!(original[0], changed[0]);
    for row in original {
        assert!(row.contains(&0.));
        assert!(row.iter().all(|c| (0.0..=9.0).contains(c)));
    }
    assert_eq!(evaluate(&"ui".repeat(12)).unwrap().len(), 12);
}
