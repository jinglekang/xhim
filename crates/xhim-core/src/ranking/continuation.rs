//! Join committed text to the current keys without changing the document.
use super::{Candidate, Model, is_full_chinese};
use crate::lexicon::{Completion, LONG_WORD_KEYS, Lexicon};
use xhim_model::WORD_POSITIONS;

// A suffix may be absent from the beam or the standalone character list.
// The dictionary certifies the reading of the entire remaining text.
fn complete(raw: &str, rows: &mut Vec<Candidate>, tail: &str, cost: f64) {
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
        parts: vec![raw.to_owned()],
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

pub(crate) fn continue_word(
    lex: &Lexicon,
    lm: &Model,
    raw: &str,
    context: &str,
    rows: &mut Vec<Candidate>,
) {
    if context.is_empty() || !raw.len().is_multiple_of(2) || raw.len() >= lex.max_cn_keys {
        return;
    }
    let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
        return;
    };
    if first.kind == "personal" {
        return;
    }
    let matches = lex.completions(context, raw);
    if let Some(tail) = long_tail(&matches, context, raw, first) {
        complete(raw, rows, tail, first.cost - 1.);
        return;
    }
    let positions = WORD_POSITIONS.saturating_sub(raw.len() / 2);
    if positions == 0 || !is_full_chinese(first, raw.len()) {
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
    // A single-character overlap in a longer context can straddle a word
    // boundary. Compare the strongest match only, never summing overlaps.
    let longer = context.chars().nth_back(1).is_some();
    let strength = |code: &str, text: &str, prior: f64| {
        let score = lm.word_score(code, text).unwrap_or_default();
        let bonus = (score - 6.).clamp(0., 3.).max(prior);
        if code.len() == raw.len() + 2 && longer {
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
