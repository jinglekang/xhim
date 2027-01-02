mod collocations;
mod short;
use super::{Candidate, Features, Model, Route};
use anyhow::{Result, ensure};
pub(super) use collocations::Contexts;
use serde::Deserialize;
use std::collections::HashMap;

// Four-key alternatives need either a supported reading of the exact
// spelling or substantial corpus evidence for a corrected spelling.
pub(super) const WORD_SUPPORT: f64 = 8.;
pub(super) const COMMON_PAIR_COUNT: f32 = 1024.;

const CHAT_CEILING: f64 = 19.;

#[derive(Deserialize)]
pub(super) struct Ranker {
    pub weights: Features,
    endings: HashMap<char, f64>,
    #[serde(default)]
    contexts: collocations::Table,
    #[serde(skip)]
    committed: collocations::Suffixes,
}

// Only called for an exact four-syllable dictionary edge. A repeated
// two-syllable word is independently verified when building the index.
pub(super) fn strong_compound(lm: &Model, raw: &str, word: &str) -> bool {
    let repeated = |text: &str| {
        text.split_at_checked(text.len() / 2)
            .is_some_and(|(a, b)| a == b)
    };
    lm.word_score(raw, word).is_some_and(|value| value >= 6.) || repeated(raw) && repeated(word)
}

// Without explicit entries, require at least one plausible whole word.
// If complete homophones already exceed a page, preserve their fine-grained
// ranking and the effect of personal selection counts.
pub(super) fn sparse_pair(lm: &Model, raw: &str, pool: &[Route]) -> bool {
    let mut han = pool
        .iter()
        .filter(|r| r.row.kind == "exact" && r.chinese_ends == r.ends);
    match han.clone().filter(|r| r.ends.is_power_of_two()).count() {
        0 => han.any(|r| lm.word_score(raw, &r.row.text).is_some_and(|s| s >= 6.)),
        1..=5 => true,
        _ => false,
    }
}

impl Ranker {
    pub fn read(data: &[u8]) -> Result<Self> {
        let mut model: Self = serde_json::from_slice(data)?;
        ensure!(
            model
                .endings
                .iter()
                .all(|(ch, v)| ('一'..='鿿').contains(ch) && (0.0..=5.0).contains(v)),
            "Invalid ending score"
        );
        collocations::validate(&model.contexts)?;
        model.committed = collocations::by_suffix(&model.contexts);
        Ok(model)
    }

    // A standalone word need not be a likely sentence opening. Use more
    // conversational evidence for pairs without their own dictionary entry.
    pub(super) fn pair_prior(&self, language: &xhim_model::Language, route: &Route) -> f64 {
        if route.chinese_ends != route.ends {
            return 0.;
        }
        let whole = route.ends.is_power_of_two();
        // A phrase ending in a particle needs preceding text to justify
        // a dialogue bonus over a standalone noun.
        if !whole
            && route
                .row
                .text
                .ends_with(|ch| self.endings.contains_key(&ch))
        {
            return 0.;
        }
        let [_, _, chat] = language.grammar.score(&route.row.text, true);
        let evidence = (CHAT_CEILING - chat).clamp(0., 8.);
        let prior = 0.6 * (route.lm - 11.).clamp(0., 10.);
        if whole {
            prior + 0.2 * evidence + 0.1 * (14. - route.lex).clamp(0., 8.)
        } else {
            prior + 0.4 * evidence
        }
    }

    pub fn rerank(
        &self,
        lm: &Model,
        raw: &str,
        context: &str,
        rows: &mut [Candidate],
        calibrate: bool,
    ) {
        if !raw.len().is_multiple_of(2) {
            return;
        }
        // A bare English word and a common two-character dictionary word
        // can be nearly tied. Consult word evidence whichever one led the
        // linear ranking, but keep the other reading close for selection.
        if raw.len() == 4
            && context.is_empty()
            && let Some(cost) = rows
                .iter()
                .find(|r| r.kind == "exact" && r.text == raw)
                .map(|r| r.cost)
            && let Some(han) = rows
                .iter_mut()
                .filter(|r| is_full_chinese(r, 4))
                .min_by(|a, b| a.cost.total_cmp(&b.cost))
            && han.kind == "exact"
            && han.parts.len() == 1
            && (han.cost - cost).abs() < 1.
            && lm.word_score(raw, &han.text).is_some_and(|s| s >= 10.)
        {
            han.cost = (han.cost - 1.).max(cost - 1.);
            return;
        }
        let Some(first) = best_chinese(rows, raw.len()) else {
            return;
        };
        let unsegmented = first.parts.len() == first.syllables.len();
        if raw.len() >= 4 {
            rerank_chinese(lm, raw, context, rows, unsegmented, calibrate);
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

    // For a mixed clause, only reconsider the final independent syllable.
    // Keep the English spelling, numbers and all previous characters fixed.
    pub(super) fn score_mixed_ending(&self, raw: &str, rows: &mut [Candidate]) {
        let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
            return;
        };
        if first.kind != "exact"
            || is_full_chinese(first, raw.len())
            || first.syllables.len() < 2
            || !ends_in_single(first)
            || first.syllables.last().is_none_or(|r| r.end != raw.len())
        {
            return;
        }
        let Some((pos, _)) = first.text.char_indices().next_back() else {
            return;
        };
        let prefix = &first.text[..pos];
        let floor = first.cost - 1.;
        let candidate = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                if row.kind != "exact" || row.syllables != first.syllables || !ends_in_single(row) {
                    return None;
                }
                let mut ending = row.text.strip_prefix(prefix)?.chars();
                let score = self.endings.get(&ending.next()?)?;
                ending.next().is_none().then_some((i, row.cost - score))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, cost)) = candidate {
            rows[i].cost = cost.max(floor);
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
        .filter(|p| p.ends.is_power_of_two() && p.chinese_ends != 0 && p.row.kind == "exact")
    {
        let score = prefix_bonus(lm, keys, &route.row.text);
        route.row.cost = (route.row.cost - score).max(best);
    }
}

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
    row.is_exact() && row.syllables.len() * 2 == len
}

fn best_chinese(rows: &[Candidate], len: usize) -> Option<&Candidate> {
    rows.iter()
        .min_by(|a, b| a.cost.total_cmp(&b.cost))
        .filter(|first| is_full_chinese(first, len))
}

// The word ranker compares readings of a single spelling. Move all
// corrections by the same amount so that these within-spelling bonuses
// do not turn a weak collection of characters into a confident word.
pub(super) fn correction_offset(
    engine: &super::Engine,
    raw: &str,
    rows: &[Candidate],
    anchor: f64,
    calibrated: bool,
    leading_correction_lex: Option<f64>,
) -> f64 {
    let (Some(first), Some(lm), Some(rank)) = (
        rows.iter()
            .min_by(|a, b| a.cost.total_cmp(&b.cost))
            .filter(|r| r.kind == "exact" && !r.syllables.is_empty()),
        &engine.lm,
        &engine.rank,
    ) else {
        return 0.;
    };
    let movement = (first.cost - anchor).min(0.);
    if !is_full_chinese(first, raw.len()) {
        // A guessed Latin fragment can improve the segmentation score
        // without explaining a typo. Keep established terms competitive.
        return if leading_correction_lex.is_some() && !engine.lex.has_pinned_term(&first.text) {
            movement
        } else {
            0.
        };
    }
    let direct = engine.has_direct_word(raw, &first.text)
        || rows.iter().any(|r| {
            r.kind == "exact"
                && r.parts.len() == 1
                && r.cost <= first.cost + 0.5
                && is_full_chinese(r, raw.len())
        });
    if direct {
        // Only break a near tie with a leading correction. Sparse pairs
        // already have a lexical prior, so count only excess word evidence.
        let Some(lex) = leading_correction_lex else {
            return 0.;
        };
        if calibrated {
            // Demand stronger evidence to overturn a common correction.
            // A rare neighbor has a higher lexical cost.
            let threshold = 10. - (lex - 10.).clamp(0., 2.);
            return movement
                + lm.word_score(raw, &first.text)
                    .map_or(0., |s| (s - threshold).clamp(0., 1.));
        }
        return 1.;
    }
    if first.text.ends_with(|ch| rank.endings.contains_key(&ch))
        && engine
            .language
            .as_ref()
            .is_some_and(|l| l.grammar.observed(&first.text) > 0.)
    {
        return 0.;
    }
    // Only a known weak word score counts against the typed reading.
    // The whole-word model need not cover a longer phrase.
    movement
        - lm.word_score(raw, &first.text)
            .map_or(0., |s| 0.5 * (6. - s).clamp(0., 2.))
}

// Both spans must be plausible. A strong first word cannot lend all of its
// evidence to an arbitrary ending. Compare this split with the whole word
// as alternatives, never summing their overlapping evidence.
pub(super) fn pair_evidence(lm: &Model, raw: &str, text: &str) -> Option<f64> {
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

fn rerank_chinese(
    lm: &Model,
    raw: &str,
    context: &str,
    rows: &mut [Candidate],
    unsegmented: bool,
    calibrate: bool,
) {
    // The learned whole-word model ends at four syllables. For longer
    // dictionary expressions only break near-ties against fragmented paths.
    if raw.len() > 8 {
        for row in rows
            .iter_mut()
            .filter(|r| r.kind == "exact" && r.parts.len() == 1 && is_full_chinese(r, raw.len()))
        {
            row.cost -= 1.;
        }
    }
    let score_whole = raw.len() <= 8 && (unsegmented || raw.len() == 4);
    let whole_bonus = |row: &Candidate| {
        if !score_whole {
            return 0.;
        }
        let floor = if unsegmented { 4. } else { 8. };
        let score = lm.word_score(raw, &row.text).unwrap_or_default();
        let bonus = (score - floor).clamp(0., 8.);
        // Keep chance pairings behind well-supported standalone words.
        if calibrate && row.kind == "exact" {
            bonus - 0.5 * (10. - score).clamp(0., 12.)
        } else {
            bonus
        }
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
