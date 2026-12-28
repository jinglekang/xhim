//! A valid spelling is sufficient for manual composition. Whole alternatives
//! also need support for the proposed words, readings and sentence boundary.
use super::{Ranker, compounds, ends_in_single, is_full_chinese};
use crate::{Candidate, Engine};
use xhim_model::{Language, Model};

struct Evidence<'a> {
    engine: &'a Engine,
    lm: &'a Model,
    language: &'a Language,
    rank: &'a Ranker,
    spoken: Option<(usize, &'a super::dialogue::Readings)>,
}

fn split(s: &str, n: usize) -> (&str, &str) {
    s.split_at(s.char_indices().nth(n).map_or(s.len(), |(i, _)| i))
}

// Several unrelated Latin fragments with only isolated characters between
// them are not a known spelling. A real Chinese word can anchor a mixed path.
fn fragmented(row: &Candidate) -> bool {
    if row.parts.len() < 3 || !matches!(row.kind, "exact" | "partial" | "predict") {
        return false;
    }
    let mut pos = 0;
    let mut joins = 0;
    let mut latin = false;
    let mut spans = row.syllables.iter().peekable();
    for part in &row.parts {
        let han = spans.next_if(|s| s.start == pos).is_some();
        if han && part.len() >= 4 {
            return false;
        }
        if !han && latin {
            joins += 1;
        }
        latin = !han;
        pos += part.len();
    }
    joins >= 2
}

impl Evidence<'_> {
    // When a pair of single characters displaces a complete word at
    // the same position, require evidence for that reading as a unit.
    fn breaks_word(&self, row: &Candidate, first: &Candidate) -> bool {
        let mut remaining = row.text.as_str();
        let mut parts = row.parts.iter().peekable();
        let mut end = 0;
        let mut cursor = 0;
        for code in &first.parts {
            let (other, tail) = split(remaining, code.len() / 2);
            remaining = tail;
            let aligned = cursor == end;
            end += code.len();
            if aligned
                && code.len() == 4
                && parts.peek().is_some_and(|part| part.len() == 2)
                && parts.clone().nth(1).is_some_and(|part| part.len() == 2)
                && !self.word(code, other)
            {
                return true;
            }
            while cursor < end {
                let Some(part) = parts.next() else {
                    return false;
                };
                cursor += part.len();
            }
        }
        false
    }

    fn word(&self, code: &str, text: &str) -> bool {
        self.engine.has_direct_word(code, text)
            || self.lm.word_score(code, text).is_some_and(|s| s >= 6.)
    }

    fn particle(&self, text: &str) -> bool {
        text.ends_with(|ch| self.rank.endings.contains_key(&ch))
    }

    // Text-only associations must not license incompatible readings.
    fn linked(&self, code: &str, text: &str, minimum: f64) -> bool {
        let (left, right) = split(text, 2);
        self.language
            .topics
            .similarity(left, right)
            .is_some_and(|s| s >= minimum)
            && self.word(&code[..4], left)
            && self.word(&code[4..], right)
    }

    fn supports_four(&self, code: &str, text: &str) -> bool {
        self.word(code, text)
            || self.linked(code, text, 0.25)
            || self.language.grammar.observed(text) > 0.
            || self.word(&code[..6], split(text, 3).0)
            || self.word(&code[2..], split(text, 1).1)
    }

    // Overlapping words can corroborate a new three- or four-syllable term.
    fn connected(&self, code: &str, text: &str) -> bool {
        (0..code.len() / 2 - 1).all(|i| {
            let pair = split(split(text, i).1, 2).0;
            self.word(&code[2 * i..2 * i + 4], pair)
        })
    }

    fn prefer_supported(&self, code: &str, rows: &mut [Candidate]) {
        let first = &rows[0];
        if !matches!(code.len(), 6 | 8)
            || !is_full_chinese(first, code.len())
            || first.kind != "exact"
            || self.word(code, &first.text)
            || self.particle(&first.text)
            || self.language.grammar.observed(&first.text) > 0.
            || self.connected(code, &first.text)
            || code.len() == 8 && self.linked(code, &first.text, compounds::RELATED)
        {
            return;
        }
        // For two competing word pairs require an independent language
        // domain to favour the new pair in addition to topic proximity.
        let domain = |s: &str| {
            self.language
                .grammar
                .score(s, true)
                .into_iter()
                .fold(f64::INFINITY, f64::min)
        };
        let strong = |r: &Candidate| {
            self.connected(code, &r.text)
                || code.len() == 8
                    && self.linked(code, &r.text, compounds::RELATED)
                    && self.word(code, &r.text)
                    && domain(&r.text) < domain(&first.text)
        };
        if let Some(i) = rows
            .iter()
            .take_while(|r| r.cost <= first.cost + 1.5)
            .position(|r| r.kind == "exact" && r.syllables == first.syllables && strong(r))
        {
            rows[i].cost = first.cost - 1.;
            rows[..=i].rotate_right(1);
        }
    }

    // Compare the actual tail, even after English. An n-gram observed inside
    // a longer word is insufficient evidence that this word ends here.
    fn ending(&self, code: &str, row: &Candidate, first: &Candidate) -> bool {
        if self.particle(&row.text) || !ends_in_single(row) {
            return true;
        }
        if row.syllables.last().is_none_or(|s| s.end != code.len()) {
            let left = first
                .text
                .trim_end_matches(|c| self.rank.endings.contains_key(&c));
            return self
                .language
                .grammar
                .collocation(left, &code[code.len() - 2..], "")
                > 0.;
        }
        // A different dictionary prefix can form an independent noun.
        if code.len() == 6
            && row.parts.len() == 2
            && !row.text.starts_with(split(&first.text, 2).0)
            && self
                .engine
                .has_direct_word(&code[..4], split(&row.text, 2).0)
            && self.lm.word_score(code, &row.text).is_some_and(|v| v >= 4.)
        {
            return true;
        }
        for (i, (at, ch)) in row.text.char_indices().rev().take(4).enumerate() {
            if ch.is_ascii() || 2 * (i + 1) > code.len() {
                break;
            }
            if i == 0 {
                continue;
            }
            let tail = &row.text[at..];
            let keys = &code[code.len() - 2 * (i + 1)..];
            if self.engine.has_direct_word(keys, tail)
                || (i >= 2
                    && self.language.grammar.observed(tail) >= 4.
                    && self.lm.word_score(keys, tail).is_some_and(|s| s >= 3.))
            {
                return true;
            }
        }
        false
    }

    // A known final word or a shared particle is not by itself evidence
    // for changing the rest of a conversational phrase.
    fn spoken_alternative(&self, keys: &str, tail: &str, original: &str) -> bool {
        if self.engine.has_direct_word(keys, tail) {
            return true;
        }
        // Keep the same stem with a different final word, or an independent
        // phrase with evidence beyond the isolated last pair.
        let (body, last) = split(tail, keys.len() / 2 - 1);
        if original.starts_with(body) {
            return true;
        }
        if self.particle(last) {
            return self.word(&keys[..keys.len() - 2], body)
                || self.language.grammar.observed(body) > 0.;
        }
        let triple = split(tail, keys.len() / 2 - 3).1;
        self.language.grammar.observed(triple) > 0. || self.word(&keys[keys.len() - 6..], triple)
    }

    fn short_alternative(&self, raw: &str, text: &str, first: &str, gap: f64) -> bool {
        if self.word(raw, text) {
            return true;
        }
        let seen = self.language.grammar.observed(text);
        if raw.len() == 4 {
            return seen >= 4.
                && gap < 8.
                && self.lm.word_score(raw, text).is_some_and(|v| v >= 1.);
        }
        if seen >= 4. || self.particle(text) || self.connected(raw, text) {
            return true;
        }
        // Sparse names and unknown phrases may have no supported winner.
        // In that case keep the model's alternatives for manual selection.
        let connected = self.connected(raw, first);
        if !connected
            && !self.particle(first)
            && !self.engine.has_direct_word(raw, first)
            && self.language.grammar.observed(first) < 4.
            && self.lm.word_score(raw, first).is_none_or(|s| s < 4.)
        {
            return true;
        }
        if raw.len() == 6 {
            let (head, last) = split(text, 2);
            let (one, tail) = split(text, 1);
            let left = self.word(&raw[..4], head);
            let right = self.word(&raw[2..], tail);
            return (!connected && left && first.ends_with(last))
                || (right
                    && first.starts_with(one)
                    && (!connected || self.engine.has_direct_word(&raw[2..], tail)))
                || (left
                    && first.starts_with(one)
                    && self.language.grammar.observed(tail) >= 100.)
                || self.lm.word_score(raw, text).is_some_and(|s| s >= 4.);
        }
        self.supports_four(raw, text)
            || gap < 4.
            || self.word(&raw[..4], split(text, 2).0) && self.word(&raw[4..], split(text, 2).1)
    }

    fn admits(
        &self,
        raw: &str,
        row: &Candidate,
        first: &Candidate,
        anchors: &[compounds::Window],
    ) -> bool {
        if !matches!(row.kind, "exact" | "partial" | "predict") || row.parts.len() == 1 {
            return true;
        }
        let gap = row.cost - first.cost;
        if row.syllables.is_empty() {
            return row.text.eq_ignore_ascii_case(raw)
                && !(ends_in_single(first) && self.particle(&first.text));
        }
        if ends_in_single(first) && self.particle(&first.text) && !self.ending(raw, row, first) {
            return false;
        }
        if row.syllables != first.syllables {
            if first.syllables.is_empty()
                && self.engine.lex.en.contains_key(raw)
                && raw.len() > 4
                && !is_full_chinese(row, raw.len())
            {
                return false;
            }
            // A weak partial spelling should not displace an already complete
            // Chinese reading. Continue searching it normally on the next key.
            if is_full_chinese(first, raw.len())
                && matches!(row.kind, "predict" | "partial")
                && gap > 10.
            {
                return false;
            }
            return !(first.kind == "exact"
                && raw.len() <= 8
                && gap > 9.
                && row.kind == "exact"
                && first.syllables.len() > row.syllables.len()
                && !self.engine.lex.en.contains_key(raw));
        }
        if let Some((start, readings)) = self.spoken {
            let (prefix, tail) = split(&row.text, start / 2);
            if first.text.starts_with(prefix) && readings.iter().any(|(s, _)| s == tail) {
                return true;
            }
            if self.particle(&first.text)
                && !self.spoken_alternative(&raw[start..], tail, split(&first.text, start / 2).1)
            {
                return false;
            }
        }
        if gap > 12.
            && raw.len() > 8
            && is_full_chinese(first, raw.len())
            && is_full_chinese(row, raw.len())
            && self.breaks_word(row, first)
        {
            return false;
        }
        for w in anchors {
            let tail = split(&row.text, first.text[..w.offset].chars().count()).1;
            let other = split(tail, 4).0;
            if other != w.text && !self.supports_four(w.code, other) {
                return false;
            }
        }
        !is_full_chinese(row, raw.len())
            || raw.len() > 8
            || self.short_alternative(raw, &row.text, &first.text, gap)
    }
}

pub(crate) fn qualify(
    raw: &str,
    context: &str,
    rows: &mut Vec<Candidate>,
    engine: &Engine,
    selected: impl Fn(&str) -> bool,
) {
    if raw.len() < 4 || rows.is_empty() {
        return;
    }
    let (Some(lm), Some(language), Some(rank)) = (&engine.lm, &engine.language, &engine.rank)
    else {
        return;
    };
    let mut ev = Evidence {
        engine,
        lm,
        language,
        rank,
        spoken: None,
    };
    rows.retain(|r| !fragmented(r) || selected(&r.text));
    if rows.is_empty() {
        return;
    }
    if context.is_empty() && !selected(&rows[0].text) {
        ev.prefer_supported(raw, rows);
    }
    let (first, others) = rows.split_first_mut().unwrap();
    if is_full_chinese(first, raw.len()) {
        ev.spoken = rank
            .spoken_suffix(raw)
            .filter(|(_, group)| group.iter().any(|(text, _)| first.text.ends_with(text)));
    }
    let mut anchors = if first.syllables.len() >= 4 {
        compounds::windows(raw, first)
    } else {
        vec![]
    };
    anchors.retain(|w| ev.linked(w.code, w.text, compounds::RELATED));
    let mut used = 0;
    for i in 0..others.len() {
        if ev.admits(raw, &others[i], first, &anchors) || selected(&others[i].text) {
            others.swap(used, i);
            used += 1;
        }
    }
    rows.truncate(used + 1);
}
