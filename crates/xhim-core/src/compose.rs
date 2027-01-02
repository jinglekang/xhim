mod choices;
mod preedit;
pub use choices::{Choice, ChoiceKind, RankedChoice};
pub use preedit::{Preedit, WordPrefix};

use super::{
    Candidate, Engine, QueryOptions, add_raw,
    frequency::Frequencies,
    is_code,
    words::{Dictionary, Entry},
};
use regex::Regex;
use std::ops::{Bound, Range};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
};

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i-u:https?://[a-z0-9._~:/?#@!$&*+=%-]*[a-z0-9_~/#=%-]|",
        r"[a-z0-9_+.-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+|",
        r"(?:[a-z0-9-]+\.)+(?:com|cn|org|net|edu|io|dev|app|js|py|json|md|txt)\b|",
        r"[a-z0-9]+(?:_[a-z0-9]+)+(?:\.\d+)*|[a-z0-9]+|\.{3})|(?s:.)"
    ))
    .unwrap()
});

/// Chinese typography shared by converted text and direct punctuation keys.
/// Infer quote direction from the current document, never from another session.
#[derive(Default)]
pub struct ChinesePunctuation {
    double_open: bool,
    single_open: bool,
}

impl ChinesePunctuation {
    pub fn after(context: &str) -> Self {
        let line = context.rsplit(['\r', '\n']).next().unwrap_or_default();
        Self {
            double_open: line.rmatches(['“', '”']).next() == Some("“"),
            single_open: line.rmatches(['‘', '’']).next() == Some("‘"),
        }
    }

    pub fn convert(&mut self, key: char) -> Option<&'static str> {
        Some(match key {
            ',' => "，",
            '.' => "。",
            '?' => "？",
            '!' => "！",
            ';' => "；",
            ':' => "：",
            '(' => "（",
            ')' => "）",
            '[' => "【",
            ']' => "】",
            '<' => "《",
            '>' => "》",
            '\\' => "、",
            '^' => "……",
            '_' => "——",
            '$' => "￥",
            '"' => {
                self.double_open = !self.double_open;
                if self.double_open { "“" } else { "”" }
            }
            '\'' => {
                self.single_open = !self.single_open;
                if self.single_open { "‘" } else { "’" }
            }
            _ => return None,
        })
    }

    fn mark<'a>(&mut self, value: &'a str) -> &'a str {
        match value.as_bytes() {
            [key] => self.convert(*key as char).unwrap_or(value),
            b"..." => "……",
            _ => value,
        }
    }
}
fn number_tail(input: &str) -> usize {
    let mut pos = 0;
    while let Some(&b) = input.as_bytes().get(pos) {
        if !matches!(b, b'.' | b':' | b',') {
            break;
        }
        let n = input[pos + 1..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if n == 0 || b == b',' && n != 3 {
            break;
        }
        pos += n + 1;
    }
    pos
}

fn split(input: &str) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        if pos > 0 && input.as_bytes()[pos - 1].is_ascii_digit() {
            let tail = number_tail(&input[pos..]);
            if tail > 0 {
                out.push((pos + tail, false));
                pos += tail;
                continue;
            }
        }
        let m = TOKEN.find_at(input, pos).unwrap();
        let s = m.as_str();
        out.push((m.end(), s.bytes().all(|b| b.is_ascii_alphanumeric())));
        pos = m.end();
    }
    out
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Composition {
    /// Raw key range whose alternatives appear in `items`.
    pub active: std::ops::Range<usize>,
    pub prefix: String,
    pub suffix: String,
    pub code: String,
    pub items: Arc<[Candidate]>,
    pub prefix_parts: Vec<String>,
    pub suffix_parts: Vec<String>,
    prefix_syllables: Vec<Range<usize>>,
    suffix_syllables: Vec<Range<usize>>,
    pub prefix_cost: f64,
    personal_prefixes: Vec<WordPrefix>,
    model_default: usize,
}

// Limit scoring to the current sentence. Keep the original editor history
// intact so deleting a sentence mark restores the preceding context.
pub(super) fn context_tail(prefix: &str, context: &str) -> String {
    let mut chars = prefix
        .chars()
        .rev()
        .chain(context.chars().rev())
        .take(128)
        .peekable();
    let mut tail = Vec::new();
    while let Some(c) = chars.next() {
        match c {
            '一'..='鿿' | ' ' | '\t' | ',' | '，' | ';' | '；' | ':' | '：' => {}
            c if c.is_ascii_alphanumeric() => {}
            // Decimal points, versions and filenames can span the two inputs.
            '.' if tail.last().is_some_and(char::is_ascii_alphanumeric)
                && chars.peek().is_some_and(char::is_ascii_alphanumeric) => {}
            _ => break,
        }
        tail.push(c);
    }
    tail.into_iter()
        .rev()
        .skip_while(|c| c.is_whitespace())
        .collect()
}

impl Engine {
    // Recreate the syllable boundaries of a manually assembled word. Arbitrary
    // aliases (such as "xh" for 行鹤) need not follow the Chinese spelling rules.
    fn matches_word(&self, code: &str, text: &str) -> bool {
        code.len() == text.chars().count() * 2 && self.exact_reading(code, text)
    }

    // Match the actual letter/syllable sequence. An alias, abbreviation or
    // completed English prefix cannot serve as an exact personal reading.
    fn exact_reading(&self, code: &str, text: &str) -> bool {
        if !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return false;
        }
        let mut rest = code;
        let mut han = false;
        for ch in text.chars() {
            if ch.is_ascii_alphabetic() {
                let Some((head, tail)) = rest.split_at_checked(1) else {
                    return false;
                };
                if head.as_bytes()[0] != ch.to_ascii_lowercase() as u8 {
                    return false;
                }
                rest = tail;
            } else {
                let Some((head, tail)) = rest.split_at_checked(2) else {
                    return false;
                };
                if !self
                    .lex
                    .cn
                    .get(head)
                    .is_some_and(|rows| self.lex.words(rows).any(|(w, _)| w.starts_with(ch)))
                {
                    return false;
                }
                rest = tail;
                han = true;
            }
        }
        rest.is_empty() && han
    }

    // Probe only substrings of the current composition. Arbitrary shortcuts
    // and single-character overrides must not expand inside longer strings.
    pub(super) fn personal_words<'a>(
        &'a self,
        raw: &'a str,
        pins: &'a Dictionary,
    ) -> impl DoubleEndedIterator<Item = (usize, &'a str)> {
        let len = if pins.is_empty() { 0 } else { raw.len() };
        (4..len + 1).step_by(2).flat_map(move |end| {
            let code = &raw[..end];
            pins.get(code).iter().filter_map(move |entry| {
                self.matches_word(code, &entry.text)
                    .then_some((end, entry.text.as_str()))
            })
        })
    }

    // A manual single-character entry may supply a missing reading. Keep it
    // out of arbitrary sentence edges, but allow explicit repetition of its code.
    fn repeat_character(&self, code: &str, ch: &str, items: &mut Vec<Candidate>) -> bool {
        let pair = &code[..2];
        if !code.trim_start_matches(pair).is_empty() {
            return false;
        }
        let text = ch.repeat(code.len() / 2);
        let first = &items[0];
        if first.text == text {
            return false;
        }
        // A real word wins over a repetition. Keep the two choices close
        // enough for both to be selectable ahead of unrelated prefixes.
        let keep_first = self.has_direct_word(code, &first.text)
            || first.kind == "personal"
            || self.lex.en.contains_key(code);
        let cost = if keep_first {
            items
                .get(1)
                .map_or(first.cost + 1., |row| row.cost.min(first.cost + 1.))
        } else {
            first.cost - 1.
        };
        items.retain(|row| row.text != text);
        items.insert(
            usize::from(keep_first),
            Candidate {
                text,
                kind: "personal",
                parts: vec![pair.to_owned(); code.len() / 2],
                syllables: (0..code.len()).step_by(2).map(|i| i..i + 2).collect(),
                cost,
            },
        );
        !keep_first
    }

    /// Stateless whole-input candidates, including a literal fallback. Interactive
    /// clients use Session::compose to keep the editable segment and cached prefix.
    pub fn query(&self, raw: &str, context: &str, options: QueryOptions) -> Vec<Candidate> {
        if is_code(raw) {
            return self.decode(
                raw,
                &context_tail("", context),
                options,
                super::LiveInput::default(),
            );
        }
        let c = Session::default().compose_with(self, raw, context, options, None);
        let mut rows = c
            .items
            .iter()
            .enumerate()
            .map(|(i, row)| Candidate {
                text: c.text(i),
                parts: c.parts(i),
                syllables: c.syllables(i).collect(),
                kind: row.kind,
                cost: c.prefix_cost + row.cost,
            })
            .collect();
        add_raw(&mut rows, raw);
        rows
    }
}
impl Composition {
    /// A sentence using a custom word is not itself a dictionary entry.
    pub fn custom_word(&self, choice: &Choice) -> Option<(&str, &str)> {
        match choice {
            Choice::Whole(i) => {
                let row = self.items.get(*i)?;
                match row.kind {
                    "custom" => Some((&self.code, &row.text)),
                    // The dictionary key is the full spelling, never the typed prefix.
                    "custom_completion" => Some((&row.text, &row.text)),
                    _ => None,
                }
            }
            Choice::Prefix(prefix) => {
                let saved = self.personal_prefixes.iter().find(|p| *p == prefix)?;
                Some((&saved.code, &saved.text))
            }
        }
    }

    fn append(&mut self, row: &Candidate, before: bool, offset: usize) {
        let spans = row
            .syllables
            .iter()
            .map(|s| s.start + offset..s.end + offset);
        if before {
            self.prefix_syllables.extend(spans);
            self.prefix.push_str(&row.text);
            self.prefix_cost += row.cost;
            self.prefix_parts.extend_from_slice(&row.parts);
        } else {
            self.suffix_syllables.extend(spans);
            self.suffix.push_str(&row.text);
            self.suffix_parts.extend_from_slice(&row.parts);
        }
    }

    pub fn text(&self, index: usize) -> String {
        self.items
            .get(index)
            .map(|row| format!("{}{}{}", self.prefix, row.text, self.suffix))
            .unwrap_or_default()
    }
    pub fn parts(&self, index: usize) -> Vec<String> {
        self.prefix_parts
            .iter()
            .chain(self.items.get(index).into_iter().flat_map(|r| &r.parts))
            .chain(&self.suffix_parts)
            .cloned()
            .collect()
    }
    /// Segmentation of the complete preedit, including locked choices on both sides.
    pub fn syllables(&self, index: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let offset = self.active.start;
        let active = self
            .items
            .get(index)
            .into_iter()
            .flat_map(|row| &row.syllables)
            .map(move |s| s.start + offset..s.end + offset);
        self.prefix_syllables
            .iter()
            .cloned()
            .chain(active)
            .chain(self.suffix_syllables.iter().cloned())
    }
    pub fn rank(&self, expected: &str) -> Option<usize> {
        let goal = expected
            .strip_prefix(&self.prefix)?
            .strip_suffix(&self.suffix)?;
        self.items
            .iter()
            .position(|r| r.text == goal)
            .map(|n| n + 1)
    }
}

#[derive(Clone)]
struct Decoded {
    rows: Arc<[Candidate]>,
    // Keep track of the model winner even when several exact entries precede it.
    model_default: usize,
}

fn ranked_words<'a>(
    entries: &'a [Entry],
    code: &str,
    scores: Option<&Frequencies>,
    include: impl Fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut words: Vec<_> = entries
        .iter()
        .map(|entry| entry.text.as_str())
        .filter(|text| include(text))
        .collect();
    if let Some(scores) = scores {
        scores.rank_custom(code, &mut words);
    }
    words
}

/// Return the new position of the original winner, so selecting it does not
/// become an alternative just because custom entries moved in front of it.
fn promote_words(
    engine: &Engine,
    raw: &str,
    lower: &str,
    items: &mut Vec<Candidate>,
    words: &[&str],
) -> usize {
    let baseline = words
        .iter()
        .position(|word| items[0].text == *word)
        .unwrap_or(words.len());
    let texts: HashSet<_> = words.iter().copied().collect();
    items.retain(|row| !texts.contains(row.text.as_str()));
    items.splice(
        ..0,
        words.iter().map(|&text| Candidate {
            text: text.into(),
            kind: "custom",
            parts: vec![raw.into()],
            syllables: if engine.matches_word(lower, text) {
                (0..raw.len()).step_by(2).map(|i| i..i + 2).collect()
            } else {
                vec![]
            },
            cost: 0.,
        }),
    );
    baseline
}

// Only complete full spellings, not aliases. Keep both the entire custom
// group and the original default ahead of completions.
fn complete_english(
    pins: &Dictionary,
    scores: Option<&Frequencies>,
    raw: &str,
    lower: &str,
    items: &mut Vec<Candidate>,
    mut pos: usize,
) {
    if pins.is_empty() || lower.len() < 3 || !lower.bytes().all(|b| b.is_ascii_lowercase()) {
        return;
    }
    for word in pins
        .entries
        .range::<str, _>((Bound::Excluded(lower), Bound::Unbounded))
        .take_while(|(key, _)| key.starts_with(lower))
        .flat_map(|(key, group)| {
            ranked_words(group, key, scores, |text| {
                key.eq_ignore_ascii_case(text) && text.bytes().all(|b| b.is_ascii_alphabetic())
            })
        })
        .take(4)
    {
        if let Some(i) = items.iter().position(|row| row.text == word) {
            if i < pos {
                if items[i].kind != "custom" {
                    items[i].kind = "custom_completion";
                }
                continue;
            }
            items.remove(i);
        }
        items.insert(
            pos,
            Candidate {
                text: word.into(),
                kind: "custom_completion",
                parts: vec![raw.into()],
                syllables: vec![],
                cost: items[0].cost,
            },
        );
        pos += 1;
    }
}

#[derive(Default)]
pub struct Session {
    sentence: Option<super::SentenceSession>,
    cache: HashMap<(String, String, bool), Decoded>,
    version: String,
    sentence_enabled: bool,
    preferences: crate::frequency::Preferences,
    dictionary: Dictionary,
}

impl Session {
    pub(crate) fn with_frequencies(mut self, scores: Arc<crate::frequency::Frequencies>) -> Self {
        self.preferences.frequencies = Some(scores);
        self
    }

    pub fn dictionary(&self) -> &Dictionary {
        &self.dictionary
    }

    pub fn set_words(&mut self, dictionary: Dictionary) {
        self.dictionary = dictionary;
        self.cache.clear();
    }

    pub fn set_dictionary(&mut self, words: impl IntoIterator<Item = (String, String)>) {
        self.set_words(words.into_iter().collect());
    }
    pub fn remember(&mut self, code: &str, text: &str) {
        if !code.is_empty() {
            self.preferences
                .temporary
                .insert(code.to_ascii_lowercase(), text.into());
            self.cache.clear();
        }
    }
    pub fn clear_cache(&mut self) {
        self.sentence = None;
        self.cache.clear();
    }
    pub fn compose(
        &mut self,
        engine: &Engine,
        raw: &str,
        context: &str,
        correct: bool,
    ) -> Composition {
        self.compose_with(engine, raw, context, Self::interactive(correct), None)
    }

    pub fn compose_edit(
        &mut self,
        engine: &Engine,
        edit: &Preedit,
        context: &str,
        correct: bool,
    ) -> Composition {
        self.compose_with(
            engine,
            edit.keys(),
            context,
            Self::interactive(correct),
            Some(edit),
        )
    }

    fn interactive(correct: bool) -> QueryOptions {
        QueryOptions {
            limit: super::SENTENCE_BEAM,
            all_singles: true,
            correct,
            ..Default::default()
        }
    }

    fn compose_with(
        &mut self,
        engine: &Engine,
        raw: &str,
        context: &str,
        options: QueryOptions,
        edit: Option<&Preedit>,
    ) -> Composition {
        if let Some(scores) = &self.preferences.frequencies
            && self.preferences.version != scores.version()
        {
            self.preferences.version = scores.version();
            self.cache.clear();
        }
        // Mining and production can load the exact same files but only
        // production runs the sentence model. Never share results between them.
        if self.version != engine.fingerprint || self.sentence_enabled != engine.sentence.is_some()
        {
            self.version.clone_from(&engine.fingerprint);
            self.sentence_enabled = engine.sentence.is_some();
            self.clear_cache();
        }
        let prev = std::mem::take(&mut self.cache);
        let (chunks, active) = preedit::chunks(raw, edit);
        let mut result = Composition::default();
        let mut punctuation = ChinesePunctuation::after(context);
        let mut before = true;
        let mut right_context = String::new();
        for (i, chunk) in chunks.into_iter().enumerate() {
            let s = &raw[chunk.range.clone()];
            if !chunk.code {
                let text = punctuation.mark(s);
                if before && active.is_some() {
                    result.prefix.push_str(text);
                    result.prefix_parts.push(s.into());
                } else {
                    result.suffix.push_str(text);
                    result.suffix_parts.push(s.into());
                }
                continue;
            }
            if let Some(row) = chunk.locked
                && Some(i) != active
            {
                result.append(row, before, chunk.range.start);
                continue;
            }
            let key = (
                s.to_owned(),
                if before {
                    context_tail(&result.prefix, context)
                } else {
                    context_tail(&result.suffix, &right_context)
                },
                options.correct,
            );
            let pins = &self.dictionary;
            let scores = self.preferences.frequencies.as_deref();
            let initials =
                if !pins.is_empty() && s.len() >= 4 && s.bytes().all(|b| b.is_ascii_lowercase()) {
                    ranked_words(pins.get(&s[..2]), &s[..2], scores, |text| {
                        let mut chars = text.chars();
                        matches!((chars.next(), chars.next()), (Some('一'..='鿿'), None))
                    })
                } else {
                    Vec::new()
                };
            let decoded = self
                .cache
                .get(&key)
                .or_else(|| prev.get(&key))
                .cloned()
                .unwrap_or_else(|| {
                    let lower = s.to_ascii_lowercase();
                    let mut items = engine.decode(
                        s,
                        &key.1,
                        options,
                        super::LiveInput {
                            preferences: Some(&self.preferences),
                            pins: (!pins.is_empty()).then_some(pins),
                            sentence: Some(&mut self.sentence),
                        },
                    );
                    let words = ranked_words(pins.get(&lower), &lower, scores, |_| true);
                    let model_default = if words.is_empty() {
                        usize::from(
                            initials
                                .first()
                                .is_some_and(|ch| engine.repeat_character(s, ch, &mut items)),
                        )
                    } else {
                        promote_words(engine, s, &lower, &mut items, &words)
                    };
                    complete_english(
                        pins,
                        scores,
                        s,
                        &lower,
                        &mut items,
                        words.len().max(model_default + 1),
                    );
                    Decoded {
                        rows: items.into(),
                        model_default,
                    }
                });
            self.cache.insert(key, decoded.clone());
            let Decoded {
                rows,
                model_default,
            } = decoded;
            if Some(i) == active {
                result.model_default = model_default;
                before = false;
                result.active = chunk.range;
                result.code = s.into();
                let (end, prefixes) = if let Some((end, _)) = engine
                    .personal_words(s, pins)
                    .rfind(|(end, _)| *end < s.len())
                {
                    let code = &s[..end];
                    let words = ranked_words(pins.get(code), code, scores, |word| {
                        engine.matches_word(code, word)
                    });
                    (end, words)
                } else {
                    (2, initials)
                };
                result.personal_prefixes = prefixes
                    .into_iter()
                    .map(|text| WordPrefix {
                        code: s[..end].into(),
                        text: text.into(),
                    })
                    .collect();
                result.items = if let Some(chosen) = chunk.locked {
                    std::iter::once(chosen.clone())
                        .chain(rows.iter().filter(|row| row.text != chosen.text).cloned())
                        .collect()
                } else {
                    rows
                };
                if result.active.end < raw.len() {
                    right_context = context_tail(&result.prefix, context);
                    right_context.push_str(&result.items[0].text);
                }
            } else {
                result.append(&rows[0], before, chunk.range.start);
            }
        }
        if active.is_none() && !raw.is_empty() {
            let kind = if result.suffix == raw { "raw" } else { "exact" };
            result.items = Arc::new([Candidate {
                text: std::mem::take(&mut result.suffix),
                kind,
                parts: std::mem::take(&mut result.suffix_parts),
                syllables: vec![],
                cost: 0.,
            }]);
        }
        result
    }
}
