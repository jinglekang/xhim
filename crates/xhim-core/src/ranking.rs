use super::{Candidate, Features, Model, Route};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct Ranker {
    pub weights: Features,
    endings: HashMap<char, f64>,
}

impl Ranker {
    pub fn read(data: &[u8]) -> Result<Self> {
        let model: Self = serde_json::from_slice(data)?;
        ensure!(
            model
                .endings
                .iter()
                .all(|(ch, v)| ('一'..='鿿').contains(ch) && (0.0..=5.0).contains(v)),
            "Invalid ending score"
        );
        Ok(model)
    }

    pub fn rerank(&self, lm: &Model, raw: &str, context: &str, rows: &mut [Candidate]) {
        if !raw.len().is_multiple_of(2) {
            return;
        }
        let Some(first) = best_chinese(rows, raw.len()) else {
            return;
        };
        let unsegmented = first.parts.len() == first.syllables.len();
        if raw.len() >= 4 {
            rerank_chinese(lm, raw, context, rows, unsegmented);
        }
        if raw.len() >= 6 {
            rerank_prefix(lm, raw, rows);
        }
        // A clause may start in the committed text. Two-key input on its
        // own has no evidence for a particle over a standalone character.
        let mut before = context.chars().rev();
        if raw.len() >= 6 || (0..2).all(|_| matches!(before.next(), Some('一'..='鿿'))) {
            self.score_boundary(lm, raw, rows);
        }
    }

    fn score_boundary(&self, lm: &Model, raw: &str, rows: &mut [Candidate]) {
        let Some(first) = best_chinese(rows, raw.len()) else {
            return;
        };
        if !ends_in_single(first) || lm.word_score(raw, &first.text).is_some_and(|s| s >= 6.) {
            return;
        }
        // The end of the current keys is provisional. Keep the original
        // reading close enough to select if the user intends to continue.
        let floor = first.cost - 1.;
        // Only the best supported ending competes with the unfinished
        // reading. Multiple weak prefixes must not fill the candidate list.
        let best = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| is_full_chinese(row, raw.len()) && ends_in_single(row))
            .filter_map(|(i, row)| {
                let bonus = *self.endings.get(&row.text.chars().next_back()?)?;
                // Without a prefix in this composition, only break close ties.
                let bonus = if raw.len() == 2 { bonus * 0.5 } else { bonus };
                let phrase = lm.word_score(raw, &row.text).unwrap_or_default();
                let support = (phrase - 6.).clamp(0., 2.);
                Some((i, row.cost - bonus - support))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        // Never feed a sentence-end score into prefix search: the next
        // keystroke may turn the same syllable into a verb.
        if let Some((i, cost)) = best {
            rows[i].cost = cost.max(floor);
        }
    }
}

fn ends_in_single(row: &Candidate) -> bool {
    row.parts.last().is_some_and(|part| part.len() == 2)
}

// Give a dictionary word a chance to reach the next syllable. Limit the
// credit to its deficit: an already winning prefix needs no protection.
pub(super) fn retain_prefix(lm: &Model, keys: &str, paths: &mut [Route]) {
    let best = paths
        .iter()
        .map(|p| p.row.cost)
        .fold(f64::INFINITY, f64::min);
    for route in paths
        .iter_mut()
        .filter(|p| p.row.parts.len() == 1 && p.chinese_parts == 1 && p.row.kind == "exact")
    {
        let score = prefix_bonus(lm, keys, &route.row.text);
        route.row.cost = (route.row.cost - score).max(best);
    }
}

// A two-character fragment can obscure a complete dictionary entry.
// Compare only a 1+2 or 2+1 split with the corresponding three-syllable
// word, after longer words and pairs have been resolved.
fn rerank_prefix(lm: &Model, raw: &str, rows: &mut [Candidate]) {
    let Some(first) = best_chinese(rows, raw.len()) else {
        return;
    };
    if !matches!(&first.parts[..], [a, b, ..] if a.len() + b.len() == 6)
        || lm.word_score(raw, &first.text).is_some_and(|s| s >= 6.)
    {
        return;
    }
    for row in rows.iter_mut().filter(|r| is_full_chinese(r, raw.len())) {
        if row.parts[0].len() == 6 {
            let end = row
                .text
                .char_indices()
                .nth(3)
                .map_or(row.text.len(), |(i, _)| i);
            row.cost -= prefix_bonus(lm, &raw[..6], &row.text[..end]);
        }
    }
}

fn prefix_bonus(lm: &Model, keys: &str, word: &str) -> f64 {
    match lm.word_score(keys, word) {
        Some(score) if score >= 6. => (score - 2.).min(5.),
        _ => 0.,
    }
}

// A strong two-character word inside a longer sentence can resolve a
// near-tie. Do not reward a different segmentation or accumulate bonuses.
fn interior_score(lm: &Model, row: &Candidate) -> f64 {
    let mut text = row.text.as_str();
    let mut bonus = 0.0_f64;
    for (i, keys) in row.parts.iter().enumerate() {
        let Some((end, _)) = text.char_indices().nth(keys.len() / 2) else {
            break;
        };
        let (word, rest) = text.split_at(end);
        text = rest;
        if i > 0 && keys.len() == 4 {
            let score = lm.word_score(keys, word).unwrap_or_default();
            bonus = bonus.max(((score - 12.) * 0.15).min(0.75));
        }
    }
    bonus
}

fn is_full_chinese(row: &Candidate, len: usize) -> bool {
    row.kind == "exact" && row.syllables.len() * 2 == len
}

fn best_chinese(rows: &[Candidate], len: usize) -> Option<&Candidate> {
    rows.iter()
        .min_by(|a, b| a.cost.total_cmp(&b.cost))
        .filter(|first| is_full_chinese(first, len))
}

// Both spans must be plausible. A strong first word cannot lend all of its
// evidence to an arbitrary ending. Compare this split with the whole word
// as alternatives, never summing their overlapping evidence.
fn pair_evidence(lm: &Model, raw: &str, text: &str) -> Option<f64> {
    let mut positions = text.char_indices().rev();
    let (mid, _) = positions.nth(1)?;
    let (start, _) = positions.nth(1)?;
    let (a, b) = raw[raw.len() - 8..].split_at(4);
    let left = lm.word_score(a, &text[start..mid])?;
    let right = lm.word_score(b, &text[mid..])?;
    let weaker = left.min(right);
    if weaker < 6. {
        return None;
    }
    // Do not split a stronger word across the proposed boundary.
    let (i, _) = text[start..].char_indices().nth(1)?;
    let (j, _) = text[mid..].char_indices().nth(1)?;
    let cross = lm.word_score(
        &raw[raw.len() - 6..raw.len() - 2],
        &text[start + i..mid + j],
    )?;
    (cross < weaker).then(|| (weaker - 3.).min(5.))
}

fn rerank_chinese(lm: &Model, raw: &str, context: &str, rows: &mut [Candidate], unsegmented: bool) {
    let score_whole = raw.len() <= 8 && (unsegmented || raw.len() == 4);
    let whole_bonus = |row: &Candidate| {
        if !score_whole {
            return 0.;
        }
        let floor = if unsegmented { 4. } else { 8. };
        (lm.word_score(raw, &row.text).unwrap_or_default() - floor).clamp(0., 8.)
    };
    if score_whole {
        for row in rows.iter_mut().filter(|r| is_full_chinese(r, raw.len())) {
            row.cost -= whole_bonus(row);
        }
    }
    let Some(first) = best_chinese(rows, raw.len()) else {
        return;
    };
    // Keep recognized longer words intact, including names and idioms.
    if raw.len() > 4 && lm.word_score(raw, &first.text).is_some_and(|s| s >= 6.) {
        return;
    }
    let split_tail = raw.len() >= 8 && first.parts.iter().rev().take(2).all(|p| p.len() == 2);
    if raw.len() == 4 {
        if !context.is_empty() {
            rerank_homophones(lm, raw, context, rows);
        }
        return;
    }
    // A local match at the end is weak evidence for a low-ranked sentence.
    // Restrict suffix scoring to the strongest complete paths.
    const RERANK_LIMIT: usize = 5;
    rows.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    let n = rows.len().min(RERANK_LIMIT);
    let rows = &mut rows[..n];
    if let Some((first, rest)) = rows.split_first_mut()
        && first.parts.len() >= 3
    {
        let reference = interior_score(lm, first);
        for row in rest
            .iter_mut()
            .filter(|r| r.parts == first.parts && is_full_chinese(r, raw.len()))
        {
            row.cost -= (interior_score(lm, row) - reference).max(0.);
        }
    }
    if split_tail {
        for row in rows.iter_mut().filter(|r| is_full_chinese(r, raw.len())) {
            if let Some(phrase) = pair_evidence(lm, raw, &row.text) {
                row.cost -= (phrase - whole_bonus(row)).max(0.);
            }
        }
    }
    rerank_homophones(lm, raw, context, rows);
}

fn rerank_homophones(lm: &Model, raw: &str, context: &str, rows: &mut [Candidate]) {
    let Some(first) = best_chinese(rows, raw.len()) else {
        return;
    };
    let Some((mid, _)) = first.text.char_indices().rev().nth(1) else {
        return;
    };
    let (prefix, ending) = first.text.split_at(mid);
    let scores = lm.homophone_scores(&raw[raw.len() - 4..], context, prefix);
    let score = |text: &str| scores.iter().find(|(w, _)| *w == text).map(|(_, v)| *v);
    let Some(reference) = score(ending) else {
        return;
    };
    // Conditional logits are comparable only for identical left contexts.
    let prefix = prefix.to_owned();
    for row in rows {
        if is_full_chinese(row, raw.len())
            && let Some(tail) = row.text.strip_prefix(&prefix)
            && let Some(logit) = score(tail)
        {
            row.cost -= (logit - reference).clamp(0., 8.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_file_requires_valid_coefficients_and_ending_scores() {
        let mut model = serde_json::json!({"weights":vec![0.; 10], "endings":{"呀":4.8}});
        let valid = |v: &serde_json::Value| Ranker::read(&serde_json::to_vec(v).unwrap()).is_ok();
        assert!(valid(&model));
        for endings in [
            serde_json::json!({"吧":-1}),
            serde_json::json!({"吧":5.1}),
            serde_json::json!({"x":4}),
        ] {
            model["endings"] = endings;
            assert!(!valid(&model));
        }
        model["endings"] = serde_json::json!({});
        model["weights"] = serde_json::json!([1]);
        assert!(!valid(&model));
    }
}
