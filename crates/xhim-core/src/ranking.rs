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
        self.rerank_chinese_paths(lm, raw, context, rows);
        // Keep single words and short-code frequency learning independent
        // of the sentence model.
        if raw.len() > 8 {
            rerank_sentence(lm, rows);
            review_substitutions(lm, raw, context, rows);
        }
    }

    fn rerank_chinese_paths(&self, lm: &Model, raw: &str, context: &str, rows: &mut [Candidate]) {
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

// Only compare local Han substitutions. An English spelling change, a
// different language boundary or several unrelated edits is a different path.
fn local_alternative(first: &str, other: &str) -> bool {
    if first.len() != other.len() {
        return false;
    }
    let mut start = None;
    for (i, (a, b)) in first.chars().zip(other.chars()).enumerate() {
        if a == b {
            continue;
        }
        if i == 0
            || !('一'..='鿿').contains(&a)
            || !('一'..='鿿').contains(&b)
            || i - *start.get_or_insert(i) > 1
        {
            return false;
        }
    }
    start.is_some()
}

// Only reconsider the first five results. A local substitution is meaningful
// when both paths consume exactly the same Chinese syllables.
fn review_substitutions(lm: &Model, raw: &str, context: &str, rows: &mut [Candidate]) {
    const MAX_BONUS: f64 = 3.;
    rows.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    let Some((first, rest)) = rows.split_first_mut() else {
        return;
    };
    if first.kind != "exact"
        || first.syllables.is_empty()
        || first.syllables.len() + super::WORD.find_iter(&first.text).count() < 4
    {
        return;
    }
    let mut margin = lm.substitution_scorer(context, &first.text);
    for row in rest.iter_mut().take(4) {
        if row.cost >= first.cost + MAX_BONUS {
            break;
        }
        if row.kind == "exact"
            && row.syllables == first.syllables
            && let Some(delta) = margin(&row.text)
        {
            let bonus = (0.5 * delta).clamp(0., MAX_BONUS);
            if row.cost - bonus >= first.cost || !breaks_word(lm, raw, first, &row.text) {
                row.cost -= bonus;
            }
        }
    }
}

// The sentence model can prefer a frequent character inside a rare name
// or technical term. Guard a confident three- or four-syllable reading
// when the competing spelling has little support at the same position.
fn breaks_word(lm: &Model, raw: &str, first: &Candidate, other: &str) -> bool {
    for n in [3, 4] {
        for (i, span) in first.syllables.windows(n).enumerate() {
            let start = span[0].start;
            let end = span[n - 1].end;
            if end - start != 2 * n {
                continue;
            }
            // Each previous Han character occupies three UTF-8 bytes for
            // two keys. Literal English and digits keep their byte length.
            let bytes = start + i..end + i + n;
            if let (Some(word), Some(alt)) = (first.text.get(bytes.clone()), other.get(bytes))
                && word != alt
                && lm
                    .word_score(&raw[start..end], word)
                    .is_some_and(|s| s >= 6.)
                && lm.word_score(&raw[start..end], alt).unwrap_or_default() < 5.
            {
                return true;
            }
        }
    }
    false
}

fn rerank_sentence(lm: &Model, rows: &mut [Candidate]) {
    const MIN_TOKENS: usize = 5;
    const WEIGHT: f64 = 0.75;
    if rows.len() < 2 {
        return;
    }
    rows.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    let (first, rest) = rows.split_first_mut().unwrap();
    if first.kind != "exact"
        || first.syllables.is_empty()
        || first.syllables.len() + super::WORD.find_iter(&first.text).count() < MIN_TOKENS
    {
        return;
    }
    // Keep the first page conservative. Beyond it, require much stronger
    // evidence from the right context before promoting a local correction.
    let mut reference = None;
    for (rank, row) in (2..=32).zip(rest) {
        // A reverse score alone should not break an existing word into
        // several fragments, even if each character is common.
        if row.kind == "exact"
            && row.parts.len() <= first.parts.len()
            && row.syllables == first.syllables
            && local_alternative(&first.text, &row.text)
        {
            let base = *reference.get_or_insert_with(|| lm.reverse_score(&first.text));
            let gain = lm.reverse_score(&row.text) - base;
            let margin = if rank <= 5 { 0. } else { 3. };
            row.cost -= WEIGHT * (gain - margin).clamp(0., 5.);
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
    row.is_exact() && row.syllables.len() * 2 == len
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
    fn sentence_alternatives_keep_the_prefix_and_english_spelling() {
        assert!(local_alternative("连接以打开", "连接已打开"));
        assert!(local_alternative(
            "你这个本字那里买的",
            "你这个本子哪里买的"
        ));
        assert!(local_alternative("通过API接收", "通过API接受"));
        for (a, b) in [
            ("他到了", "她到了"),
            ("他买花了", "他买花了"),
            ("用AI写代码", "用Ai写代码"),
            ("他在这里", "他再这理"),
            ("我来北京", "我莱背景"),
            ("我用Git", "我用它"),
            ("好呀", "好"),
        ] {
            assert!(!local_alternative(a, b), "{a} / {b}");
        }
    }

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
