mod collocations;
mod compounds;
mod continuation;
mod dialogue;
mod quality;
pub(super) use collocations::Contexts;
pub(super) use compounds::recover;
pub(super) use quality::qualify;

use super::{Candidate, Features, Model, Route};
use anyhow::{Result, ensure};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(super) struct Ranker {
    pub weights: Features,
    endings: HashMap<char, f64>,
    dialogue: dialogue::Dialogue,
    #[serde(default)]
    contexts: collocations::Table,
    #[serde(skip)]
    joins: collocations::Joins,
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
        model.joins = collocations::index(&model.contexts)?;
        dialogue::validate(&model.dialogue)?;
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
        let evidence = (19. - chat).clamp(0., 8.);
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

    // A late sentence reranker can displace the final particle, or pruning
    // can remove it entirely. Reconsider only a completed single syllable,
    // keeping the winning prefix, including its spelling and segmentation.
    pub(super) fn finish_clause(
        &self,
        engine: &super::Engine,
        raw: &str,
        context: &str,
        rows: &mut Vec<Candidate>,
    ) {
        joined_prefix(engine, raw, context, rows);
        let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
            return;
        };
        let Some(last) = first.syllables.last() else {
            return;
        };
        if first.kind != "exact"
            || last.end != raw.len()
            || last.len() != 2
            || !ends_in_single(first)
        {
            return;
        }
        let Some((at, ch)) = first.text.char_indices().next_back() else {
            return;
        };
        if self.endings.contains_key(&ch) {
            return;
        }
        let Some((particle, bonus)) = engine
            .lex
            .chinese_edges(&raw[last.clone()])
            .iter()
            .filter_map(|(s, _)| self.endings.get(&s.chars().next()?).map(|b| (s, *b)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            return;
        };
        let (Some(language), Some(lm)) = (&engine.language, &engine.lm) else {
            return;
        };
        // The LM may recognise a multi-syllable term even when the
        // dictionary path ends in a single character.
        for (i, (span, (start, _))) in first
            .syllables
            .iter()
            .rev()
            .zip(first.text.char_indices().rev())
            .take(4)
            .enumerate()
        {
            if raw.len() - span.start != 2 * (i + 1) {
                break;
            }
            if i > 0
                && lm
                    .word_score(&raw[span.start..], &first.text[start..])
                    .is_some_and(|s| s >= 6.)
            {
                return;
            }
        }
        let prefix = &first.text[..at];
        let prior = prefix.chars().rev().chain(context.chars().rev());
        let mut tail: Vec<_> = prior.take(4).collect();
        // With no prefix in this composition, a confident continuation
        // of the committed text should outrank the isolated particle.
        if tail.len() < 2 || (prefix.is_empty() && first.cost < 7.) {
            return;
        }
        tail.reverse();
        let mut text: String = tail.into_iter().collect();
        text.push(ch);
        let current = language.grammar.score(&text, true)[2];
        text.pop();
        text.push_str(particle);
        let proposed = language.grammar.score(&text, true)[2];
        // Require actual conversational support as well as the learned
        // boundary odds. A name continued across commits can end here too.
        if current - proposed + bonus < 6. {
            return;
        }
        let mut replacement = first.clone();
        replacement.text.truncate(at);
        replacement.text.push_str(particle);
        replacement.cost -= 1.;
        if let Some(row) = rows.iter_mut().find(|r| r.text == replacement.text) {
            if row.kind == "exact" {
                *row = replacement;
            }
        } else {
            rows.push(replacement);
        }
    }

    // A short clause ending in a learned particle is already ranked for a
    // pause. Keep its closest same-prefix alternative available until the
    // next key provides context for the provisional last syllable.
    pub(super) fn keep_short_particle(&self, raw: &str, rows: &mut [Candidate]) -> bool {
        if raw.len() != 6 {
            return false;
        }
        let Some(first) = best_chinese(rows, raw.len()) else {
            return false;
        };
        let Some((at, last)) = first.text.char_indices().next_back() else {
            return false;
        };
        if !ends_in_single(first) || !self.endings.contains_key(&last) {
            return false;
        }
        let prefix = &first.text[..at];
        let cost = first.cost;
        if let Some((i, _)) = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                is_full_chinese(r, raw.len())
                    && r.cost < cost + 1.25
                    && r.text != first.text
                    && r.text.starts_with(prefix)
            })
            .min_by(|(_, a), (_, b)| a.cost.total_cmp(&b.cost))
        {
            rows[i].cost = rows[i].cost.min(cost + 0.5);
        }
        true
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

// When two characters take the place of a single word after an
// established boundary, compare that exact reading. Text-only evidence
// can be for another pronunciation, or for two adjacent fragments.
fn splits_pair(lm: &Model, first: &Candidate, other: &Candidate) -> bool {
    if other.parts.len() != first.parts.len() + 1 {
        return false;
    }
    let Some(i) = first
        .parts
        .iter()
        .zip(&other.parts)
        .position(|(a, b)| a != b)
    else {
        return false;
    };
    let code = &first.parts[i];
    if i == 0
        || first.parts[i - 1].len() < 4
        || code.len() != 4
        || other.parts[i].len() != 2
        || other.parts[i + 1].len() != 2
        || first.parts[i + 1..] != other.parts[i + 2..]
    {
        return false;
    }
    let start = first.parts[..i].iter().map(String::len).sum::<usize>() / 2;
    let (prefix, rest) = split(&first.text, start);
    let (word, suffix) = split(rest, 2);
    let Some(alt) = other
        .text
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
    else {
        return false;
    };
    lm.word_score(code, word).is_some_and(|s| s >= 6.)
        && lm.word_score(code, alt).is_some_and(|s| s < 5.)
}

// The sentence model can prefer a frequent character inside a rare name
// or technical term. Guard a confident three- or four-syllable reading
// when the competing spelling has little support at the same position.
pub(super) fn breaks_word(lm: &Model, raw: &str, first: &Candidate, other: &Candidate) -> bool {
    if is_full_chinese(first, raw.len())
        && first.syllables == other.syllables
        && splits_pair(lm, first, other)
    {
        return true;
    }
    // A different Latin suffix must not bypass protection of an earlier
    // word. Byte offsets remain comparable only while syllables align.
    let shared = first
        .syllables
        .iter()
        .zip(&other.syllables)
        .take_while(|(a, b)| a == b)
        .count();
    for n in [3, 4] {
        for (i, span) in first.syllables[..shared].windows(n).enumerate() {
            let start = span[0].start;
            let end = span[n - 1].end;
            if end - start != 2 * n {
                continue;
            }
            // Each previous Han character occupies three UTF-8 bytes for
            // two keys. Literal English and digits keep their byte length.
            let bytes = start + i..end + i + n;
            if let (Some(word), Some(alt)) = (first.text.get(bytes.clone()), other.text.get(bytes))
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

fn split(s: &str, n: usize) -> (&str, &str) {
    s.split_at(s.char_indices().nth(n).map_or(s.len(), |(i, _)| i))
}

// The sentence scorer can prefer two frequent characters over a word
// that is clear in isolation. Compare just that boundary when both
// readings lead to the same following dictionary word.
fn joined_prefix(engine: &super::Engine, raw: &str, context: &str, rows: &mut [Candidate]) {
    if raw.len() < 8 || !raw.is_ascii() {
        return;
    }
    let (Some(first), Some(lm), Some(language)) = (
        best_chinese(rows, raw.len()),
        engine.lm.as_ref(),
        engine.language.as_ref(),
    ) else {
        return;
    };
    if first.kind != "exact" {
        return;
    }
    let Some(i) = first
        .parts
        .windows(3)
        .rposition(|w| w[0].len() == 2 && w[1].len() == 2 && w[2].len() >= 4)
    else {
        return;
    };
    let start = first.parts[..i].iter().map(String::len).sum::<usize>();
    let Some(code) = raw.get(start..start + 4) else {
        return;
    };
    let (before, rest) = split(&first.text, start / 2);
    let (current, after) = split(rest, 2);
    if lm.word_score(code, current).is_some_and(|v| v >= 6.)
        || language.grammar.observed(split(rest, 3).0) > 0.
    {
        return;
    }
    let tail_code = &first.parts[i + 2];
    let tail = split(after, tail_code.len() / 2).0;
    if !engine.has_direct_word(tail_code, tail) {
        return;
    }
    let mut scorer = xhim_model::Scorer::default();
    let state = if before.is_empty() {
        lm.start(context)
    } else {
        lm.start(&format!("{context}{before}"))
    };
    let mut compare = |word: &str| {
        let (right, cost) = scorer.advance(lm, state, word);
        (cost, scorer.advance(lm, right, tail).1)
    };
    let mut reference = None;
    let winner = rows
        .iter()
        .enumerate()
        .filter_map(|(j, row)| {
            if row.kind != "exact"
                || !is_full_chinese(row, raw.len())
                || row.parts.get(i)? != code
                || row.parts[..i] != first.parts[..i]
                || row.parts[i + 1..] != first.parts[i + 2..]
            {
                return None;
            }
            let word = row.text.strip_prefix(before)?.strip_suffix(after)?;
            let strength = lm.word_score(code, word)?;
            if strength < 10.
                || language
                    .topics
                    .similarity(word, tail)
                    .is_some_and(|s| s < 0.)
            {
                return None;
            }
            let (left, right) = *reference.get_or_insert_with(|| compare(current));
            let (head, next) = compare(word);
            // With left context, require a joint improvement larger than
            // the promotion margin. At a fresh start the following word is
            // the only contextual evidence; its fit must not get worse.
            let gain = if context.is_empty() && before.is_empty() {
                if next > right {
                    return None;
                }
                strength - 6. + left - head
            } else {
                (left + right) - (head + next) - 1.
            };
            (gain > 0.).then_some((j, gain))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((j, gain)) = winner {
        rows[j].cost = first.cost - gain.min(1.);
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
    if rank
        .dialogue
        .get(raw)
        .is_some_and(|v| v.iter().any(|(word, _)| word == &first.text))
        || first.text.ends_with(|ch| rank.endings.contains_key(&ch))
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
        let mut model =
            serde_json::json!({"weights":vec![0.; 10], "endings":{"呀":4.8}, "dialogue":{}});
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
