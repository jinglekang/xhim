//! Join committed text to the current keys without changing the document.
use super::{Candidate, Model, is_full_chinese};
use crate::lexicon::{Completion, LONG_WORD_KEYS, Lexicon};
use xhim_model::WORD_POSITIONS;

// A suffix may be absent from the beam or the standalone character list.
// The dictionary certifies the reading of the entire remaining text.
pub(super) fn complete(
    raw: &str,
    rows: &mut Vec<Candidate>,
    tail: &str,
    cost: f64,
    boundary: usize,
) {
    if let Some(row) = rows.iter_mut().find(|r| r.text == tail) {
        if row.kind == "personal" {
            return;
        }
        if is_full_chinese(row, raw.len()) {
            row.cost = row.cost.min(cost);
            return;
        }
    }
    rows.push(Candidate {
        kind: "exact",
        text: tail.to_owned(),
        cost,
        syllables: (0..raw.len()).step_by(2).map(|i| i..i + 2).collect(),
        parts: if boundary > 0 {
            vec![raw[..boundary].to_owned(), raw[boundary..].to_owned()]
        } else {
            vec![raw.to_owned()]
        },
    });
}

// Compare all matches at the strongest boundary. An incomplete phrase is
// provisional: protect English and require consensus on the typed text.
fn long_tail<'a>(
    matches: &[Completion<'a>],
    context: &str,
    raw: &str,
    first: &Candidate,
) -> Option<&'a str> {
    let eligible = matches.iter().filter(|e| {
        if e.code.len() < LONG_WORD_KEYS {
            return false;
        }
        if e.matched == e.code.len() {
            return true;
        }
        // Two preceding characters and one new syllable can match by
        // accident inside a longer clause. Use this early hint only if
        // it starts the clause and the current reading is uncertain.
        !first.text.is_ascii()
            && (e.matched >= 2 * WORD_POSITIONS
                || (first.cost >= 5. && context.chars().count() * 2 + raw.len() == e.matched))
    });
    let priority = |e: &Completion| (e.matched, e.matched == e.code.len());
    let best = eligible.clone().max_by_key(|e| priority(e))?;
    eligible
        .filter(|e| priority(e) == priority(best))
        .all(|e| e.tail == best.tail)
        .then_some(best.tail)
}

fn score_words(
    lex: &Lexicon,
    lm: &Model,
    raw: &str,
    context: &str,
    rows: &mut [Candidate],
    matches: &[Completion<'_>],
) {
    let positions = WORD_POSITIONS.saturating_sub(raw.len() / 2);
    if positions == 0 {
        return;
    }

    // Beyond dictionary matches, the word model can score a new combination
    // if the committed characters have unambiguous readings.
    let mut codes = String::from(raw);
    let mut starts = Vec::new();
    for (start, ch) in context.char_indices().rev().take(positions) {
        let Some(code) = lex.unique_reading(ch) else {
            break;
        };
        codes.insert_str(0, code);
        starts.push(start);
    }
    // For a single new syllable the adjacent pair may be the only word.
    // Longer input has its own internal structure, so discount incidental
    // one-character overlaps. Never add up overlapping bonuses.
    let longer = context.chars().nth_back(1).is_some();
    let strength = |code: &str, text: &str, prior: f64| {
        let score = lm.word_score(code, text).unwrap_or_default();
        let bonus = (score - 6.).clamp(0., 3.).max(prior);
        if raw.len() != 2 && code.len() == raw.len() + 2 && longer {
            0.3 * bonus
        } else {
            bonus
        }
    };
    let mut text = String::new();
    for row in rows
        .iter_mut()
        .filter(|r| r.kind == "exact" && is_full_chinese(r, raw.len()))
    {
        let mut bonus = 0f64;
        for entry in matches
            .iter()
            .filter(|e| e.code.len() < LONG_WORD_KEYS && e.tail == row.text)
        {
            let prior = entry.code.len() as f64 / 2. - 1.5 + 0.25 * (15. - entry.cost).max(0.);
            bonus = bonus.max(strength(entry.code, entry.word, prior));
        }
        for (i, &start) in starts.iter().enumerate() {
            text.clear();
            text.push_str(&context[start..]);
            text.push_str(&row.text);
            let code = &codes[codes.len() - raw.len() - 2 * (i + 1)..];
            bonus = bonus.max(strength(code, &text, 0.));
        }
        row.cost -= bonus;
    }
}

impl super::Ranker {
    pub(crate) fn continue_input(
        &self,
        engine: &crate::Engine,
        lm: &Model,
        raw: &str,
        context: &str,
        rows: &mut Vec<Candidate>,
    ) {
        if !raw.len().is_multiple_of(2) {
            return;
        }
        let lex = &engine.lex;
        if !context.is_empty() && raw.len() < lex.max_cn_keys {
            let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
                return;
            };
            if first.kind == "personal" {
                return;
            }
            let matches = lex.completions(context, raw);
            if let Some(tail) = long_tail(&matches, context, raw, first) {
                complete(raw, rows, tail, first.cost - 1., 0);
                return;
            }
            if !is_full_chinese(first, raw.len()) {
                return;
            }
            score_words(lex, lm, raw, context, rows, &matches);
            if !matches!(raw.len(), 2 | 4) {
                return;
            }
            // A dictionary match that crosses the boundary outweighs
            // analogy to a different phrase with a similar ending.
            if let Some(leader) = super::best_chinese(rows, raw.len())
                && matches
                    .iter()
                    .any(|e| e.tail == leader.text && (e.cost < 14. || e.code.len() > 4))
            {
                return;
            }
            self.continue_context(lm, raw, context, rows);
        }
        if raw.len() == 4 || raw.len() == 2 && !context.is_empty() {
            self.short_reply(engine, lm, raw, context, rows);
        }
    }

    // A two-syllable reply may cross a commit boundary. Distinguish a
    // complete utterance from frequent text inside a longer expression.
    fn short_reply(
        &self,
        engine: &crate::Engine,
        lm: &Model,
        raw: &str,
        context: &str,
        rows: &mut [Candidate],
    ) {
        let Some(language) = &engine.language else {
            return;
        };
        let grammar = &language.grammar;
        let Some(first) = super::best_chinese(rows, raw.len()) else {
            return;
        };
        let particle = |row: &Candidate| self.endings.get(&row.text.chars().next_back()?);
        if first.kind != "exact"
            || particle(first).is_some()
            || !rows.iter().any(|r| particle(r).is_some())
        {
            return;
        }
        let lex = &engine.lex;
        let (prefix, code) = if raw.len() == 2 {
            let Some((at, ch @ '一'..='鿿')) = context.char_indices().next_back() else {
                return;
            };
            (
                &context[at..],
                lex.unique_reading(ch).map(|key| format!("{key}{raw}")),
            )
        } else {
            if lex
                .chinese_edges(raw)
                .iter()
                .any(|(w, c)| w == &first.text && *c < 14.)
            {
                return;
            }
            ("", Some(raw.to_owned()))
        };
        let current = format!("{prefix}{}", first.text);
        let strength = |word: &str| {
            code.as_ref()
                .and_then(|keys| lm.word_score(keys, word))
                .unwrap_or_default()
        };
        let guard = strength(&current);
        // A four-gram can depend on at most three tokens to the left.
        // When more than the pair is available, require the surrounding
        // clause to support the change independently of the pair score.
        let earlier = &context[..context.len() - prefix.len()];
        let start = earlier.char_indices().nth_back(2).map_or(0, |(i, _)| i);
        let chat = |word: &str| grammar.score(&format!("{}{word}", &earlier[start..]), true)[2];
        let mut previous = None;
        let cost = first.cost;
        let best = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let ending = particle(row)?;
                if row.kind != "exact" || !is_full_chinese(row, raw.len()) {
                    return None;
                }
                let word = format!("{prefix}{}", row.text);
                if !context.is_empty() && word.chars().next() != current.chars().next()
                    || grammar.observed(&word) == 0.
                {
                    return None;
                }
                // Do not guess the reading of an already committed polyphone.
                let score = strength(&word);
                if code.is_some() && (score < 6. || score < guard) {
                    return None;
                }
                let old = *previous.get_or_insert_with(|| chat(&current));
                let dialogue = old - chat(&word) + ending;
                if !earlier.is_empty() && dialogue < 6. {
                    return None;
                }
                let gain = dialogue - 5. + (score - guard).clamp(0., 4.);
                (gain > 0.).then_some((i, gain))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, _)) = best {
            rows[i].cost = cost - if raw.len() == 2 { 0.5 } else { 1. };
        }
    }
}
