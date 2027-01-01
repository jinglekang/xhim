#[cfg(any(test, feature = "lexicon-build"))]
mod build;
#[cfg(feature = "lexicon-build")]
pub use build::compile_lexicon;
mod index;

use self::index::{Pool, Table};
use anyhow::{Result, ensure};
use indexmap::{IndexMap, IndexSet};
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

type Word = (String, f64);
type Reading = ([char; 2], [u8; 4]);
const HEADER: &[u8] = b"XHIMLEX\x01";

// The first committed character and last key pair point into the full Chinese list.
#[derive(Deserialize, PartialOrd, Ord, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "lexicon-build"), derive(serde::Serialize))]
struct Ending {
    keys: [u8; 2],
    group: u32,
    slot: u16,
}

pub(crate) struct Completion<'a> {
    pub tail: &'a str,
    pub cost: f64,
}

pub(crate) const LONG_WORD_KEYS: usize = 10;
const FREQUENCY_SCALE: f64 = 65e6;
const LETTERS: usize = 27; // zero marks either word boundary

#[derive(Deserialize)]
#[cfg_attr(any(test, feature = "lexicon-build"), derive(serde::Serialize))]
pub(crate) struct Lexicon {
    pool: Pool,
    pub cn: Table,
    pub max_cn_keys: usize,
    conflicts: Vec<Reading>,
    endings: IndexMap<char, Vec<Ending>>,
    pub en: IndexMap<String, Word>,
    // Supplementary spellings have no standalone or completion edges.
    aliases: IndexMap<String, Word>,
    bridges: IndexSet<String>,
    pub variants: IndexMap<String, Vec<Word>>,
    pub hints: IndexMap<String, IndexMap<String, String>>,
    pub pinned: IndexSet<String>,
    pub technical: crate::language::Technical,
    // Single-key prefixes and multi-key abbreviations never overlap.
    short: Table,
    english: Table,
    pub acronym_bonus: IndexMap<String, f64>,
    letters: Vec<f64>,
}

// Keyboard geometry is independent of model data.
static ADJACENT: LazyLock<HashMap<u8, Vec<u8>>> = LazyLock::new(|| {
    let mut adjacent = HashMap::<u8, Vec<u8>>::new();
    let mut keyboard = vec![];
    for (row, (keys, offset)) in [("qwertyuiop", 0.), ("asdfghjkl", 0.25), ("zxcvbnm", 0.75)]
        .iter()
        .enumerate()
    {
        for (col, key) in keys.bytes().enumerate() {
            keyboard.push((key, col as f64 + offset, row as f64));
        }
    }
    for &(a, x, y) in &keyboard {
        for &(b, u, v) in &keyboard {
            if a != b && (x - u).hypot(y - v) <= 1.26 {
                adjacent.entry(a).or_default().push(b);
            }
        }
    }
    adjacent
});

pub(crate) struct Edge {
    pub to: usize,
    pub word: String,
    pub lex: f64,
    pub penalty: f64,
    pub kind: &'static str,
    pub base: Option<String>,
}
impl Lexicon {
    pub(super) fn has_pinned_term(&self, text: &str) -> bool {
        super::WORD
            .find_iter(text)
            .any(|m| self.pinned.contains(&m.as_str().to_ascii_lowercase()))
    }

    pub(super) fn alias(&self, key: &str) -> Option<&str> {
        self.aliases.get(key).map(|(word, _)| word.as_str())
    }

    pub(super) fn spelling(&self, key: &str) -> Option<&Word> {
        self.en.get(key).or_else(|| self.aliases.get(key))
    }

    pub fn read(data: &[u8]) -> Result<Self> {
        let Some(payload) = data.strip_prefix(HEADER) else {
            anyhow::bail!("Invalid lexicon format or version");
        };
        let (lex, tail) = postcard::take_from_bytes::<Self>(payload)
            .map_err(|e| anyhow::anyhow!("Invalid binary lexicon: {e}"))?;
        ensure!(tail.is_empty(), "Trailing bytes in lexicon");
        lex.validate()?;
        Ok(lex)
    }

    fn validate(&self) -> Result<()> {
        self.pool.validate()?;
        for table in [&self.cn, &self.short, &self.english] {
            table.validate(self.pool.rows.len())?;
        }
        let mut max = 0;
        for i in 0..self.cn.len() {
            let (k, ids) = self.cn.group(i);
            ensure!(
                k.len().is_multiple_of(2)
                    && self
                        .words(ids)
                        .all(|(s, _)| s.chars().count() * 2 == k.len()),
                "Invalid Chinese key"
            );
            max = max.max(k.len());
        }
        ensure!(max == self.max_cn_keys, "Invalid Chinese key limit");
        ensure!(
            self.endings.values().all(|entries| {
                entries.is_sorted_by_key(|e| e.keys)
                    && entries.iter().all(|e| {
                        let i = e.group as usize;
                        i < self.cn.len() && (e.slot as usize) < self.cn.group(i).1.len()
                    })
            }),
            "Invalid lexicon completion"
        );
        for i in 0..self.english.len() {
            let (key, ids) = self.english.group(i);
            ensure!(
                self.words(ids).all(|(word, _)| word
                    .as_bytes()
                    .get(..key.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(key.as_bytes()))
                    && word.len() > key.len()),
                "Invalid English completion"
            );
        }
        ensure!(self.conflicts.is_sorted(), "Unsorted readings");
        ensure!(
            self.letters.len() == LETTERS.pow(3)
                && self.letters.iter().all(|c| c.is_finite())
                && self.acronym_bonus.values().all(|c| c.is_finite()),
            "Invalid English costs"
        );
        for (key, (word, count)) in &self.en {
            ensure!(
                key.is_ascii()
                    && !key.is_empty()
                    && count.is_finite()
                    && *count > 0.
                    && word.to_ascii_lowercase() == *key,
                "Invalid English entry"
            );
        }
        self.technical.validate()?;
        for (key, (word, count)) in &self.aliases {
            ensure!(
                (3..=10).contains(&key.len())
                    && key.bytes().all(|b| b.is_ascii_lowercase())
                    && word.eq_ignore_ascii_case(key)
                    && (1.0..=80.).contains(count)
                    && !self.en.contains_key(key)
                    && !self.technical.terms.contains_key(key),
                "Invalid mixed spelling"
            );
        }
        for word in &self.bridges {
            ensure!(
                self.en.contains_key(&word.to_ascii_lowercase()),
                "Invalid mixed spelling boundary"
            );
        }
        Ok(())
    }

    pub(crate) fn words<'a>(
        &'a self,
        ids: &'a [u32],
    ) -> impl Iterator<Item = (&'a str, f64)> + Clone {
        ids.iter().map(|&id| self.pool.get(id))
    }

    // New Latin edges must not erase a valid Chinese prefix while the
    // last syllable is still being typed. On a complete Chinese path,
    // keep existing whole words and avoid an unanchored leading acronym.
    fn supports_mixed(&self, keys: &str, start: usize, end: usize, word: &str) -> bool {
        let odd = keys.len() % 2;
        if !self.chinese_run(&keys[..keys.len() - odd]) {
            return true;
        }
        odd == 0
            && (word.bytes().any(|b| b.is_ascii_lowercase())
                || start > 0 && !self.cn.contains_key(&keys[start..end])
                    // A mined acronym inside a complete Chinese spelling should
                    // not split a dictionary word without a supporting collocate.
                    && (end == keys.len() || self.bridges.contains(word)
                        || !start.is_multiple_of(2)
                        || !self.cn.contains_key(&keys[start-2..start+2])))
    }

    pub(super) fn chinese_run(&self, s: &str) -> bool {
        s.len().is_multiple_of(2)
            && (0..s.len())
                .step_by(2)
                .all(|i| self.cn.contains_key(&s[i..i + 2]))
    }

    // Protect known identifiers and a known English word surrounded by
    // complete Chinese syllables. A new spelling must not absorb either.
    fn known_split(&self, span: &str) -> bool {
        for start in (0..=span.len() - 3).step_by(2) {
            if !self.chinese_run(&span[..start]) {
                break;
            }
            for tail in (0..=span.len() - start - 3).step_by(2) {
                let end = span.len() - tail;
                if !self.chinese_run(&span[end..]) {
                    break;
                }
                if self.en.contains_key(&span[start..end]) {
                    return true;
                }
            }
        }
        (3..=span.len() - 3)
            .any(|j| self.en.contains_key(&span[..j]) && self.en.contains_key(&span[j..]))
    }

    pub fn add_names(&self, raw: &str, keys: &str, start: usize, edges: &mut Vec<Edge>) {
        debug_assert!(keys.bytes().all(|b| b.is_ascii_lowercase()));
        if keys.len() - start < 4 || !self.chinese_run(&keys[..start]) {
            return;
        }
        let mut state = 0;
        let mut score = 0.;
        for (offset, key) in keys[start..].bytes().take(16).enumerate() {
            let b = usize::from(key - b'a' + 1);
            score += self.letters[state * LETTERS + b];
            state = state % LETTERS * LETTERS + b;
            let end = start + offset + 1;
            let span = &keys[start..end];
            let cost = score + self.letters[state * LETTERS];
            if span.len() < 4
                || span.len() == keys.len()
                || cost > 3.2 * span.len() as f64 + 2.
                || !self.chinese_run(&keys[end..])
                || self.chinese_run(span)
                || self.known_split(span)
            {
                continue;
            }
            // A typed capital outside the span rules out treating all
            // remaining keys as Chinese. Preserve any capitals inside it.
            let original = &raw[start..end];
            let explicit = original != span;
            if raw[..start] != keys[..start] || raw[end..] != keys[end..] {
                continue;
            }
            let mut word = original.to_string();
            if !explicit {
                word[..1].make_ascii_uppercase();
            }
            edges.push(Edge {
                to: end,
                word,
                lex: cost,
                kind: "name",
                penalty: if explicit { -3. } else { 0. },
                base: None,
            });
        }
    }

    // Match the actual text, including polyphonic characters. No need to
    // reconstruct the spelling of an already committed dictionary entry.
    pub fn completions(&self, context: &str, raw: &str) -> Vec<Completion<'_>> {
        let mut result = Vec::new();
        let Some(&keys) = raw.as_bytes().last_chunk::<2>() else {
            return result;
        };
        let limit = self.max_cn_keys.saturating_sub(raw.len()) / 2;
        for (i, (at, first)) in context.char_indices().rev().take(limit).enumerate() {
            let offset = 2 * (i + 1);
            let end = offset + raw.len();
            let prefix = &context[at..];
            let Some(entries) = self.endings.get(&first) else {
                continue;
            };
            let start = entries.partition_point(|e| e.keys < keys);
            for e in &entries[start..] {
                if e.keys != keys {
                    break;
                }
                let (code, words) = self.cn.group(e.group as usize);
                if code.get(offset..end) != Some(raw)
                    || (end < code.len() && (i == 0 || code.len() < LONG_WORD_KEYS))
                {
                    continue;
                }
                let (word, cost) = self.pool.get(words[e.slot as usize]);
                let Some(rest) = word.strip_prefix(prefix) else {
                    continue;
                };
                let stop = rest
                    .char_indices()
                    .nth(raw.len() / 2)
                    .map_or(rest.len(), |(j, _)| j);
                result.push(Completion {
                    tail: &rest[..stop],
                    cost,
                });
            }
        }
        result
    }

    pub fn chinese_edges(&self, keys: &str) -> impl Iterator<Item = (&str, f64)> {
        let ids = if (2..=self.max_cn_keys).contains(&keys.len()) && keys.len().is_multiple_of(2) {
            self.cn.get(keys).unwrap_or_default()
        } else {
            &[]
        };
        self.words(ids).take(if keys.len() == 2 { 32 } else { 8 })
    }

    pub(crate) fn reading_conflict(&self, keys: &str, left: char, right: char) -> bool {
        keys.as_bytes()
            .try_into()
            .is_ok_and(|code| self.conflicts.binary_search(&([left, right], code)).is_ok())
    }

    pub fn edges(
        &self,
        raw: &str,
        k: &str,
        i: usize,
        partial: bool,
        correct: bool,
        ranked: bool,
    ) -> Vec<Edge> {
        let end = k.len();
        let mut out = Vec::new();
        let mut add = |to, word: &str, lex, kind, penalty, base| {
            out.push(Edge {
                to,
                word: word.into(),
                lex,
                kind,
                penalty,
                base,
            })
        };
        for j in (i + 2..=end.min(i + self.max_cn_keys)).step_by(2) {
            for (word, c) in self.chinese_edges(&k[i..j]) {
                add(
                    j,
                    word,
                    c,
                    "zh",
                    if raw[i..j] != k[i..j] { 12. } else { 0. },
                    None,
                );
            }
        }
        for j in i + 1..=end.min(i + 24) {
            let s = &k[i..j];
            let Some((word, freq, kind)) =
                self.en.get(s).map(|(w, c)| (w, *c, "en")).or_else(|| {
                    // Names observed only in source code need surrounding text:
                    // do not turn a complete short Chinese word into an identifier.
                    if !ranked || end - s.len() < 2 {
                        return None;
                    }
                    if let Some((spelling, count)) = self.aliases.get(s)
                    && !self.en.contains_key(k)
                    && self.supports_mixed(k, i, j, spelling)
                    && (s.len() >= 4 || self.chinese_run(&k[j..]))
                    // A known identifier plus whole syllables is already a
                    // supported reading. Never absorb those syllables.
                    && !(2..s.len()).step_by(2).any(|tail| {
                        let (head, rest) = s.split_at(s.len() - tail);
                        self.pinned.contains(head) && self.chinese_run(rest)
                    }) {
                        return Some((spelling, *count, "alias"));
                    }
                    self.technical
                        .terms
                        .get(s)
                        .map(|(_, n, w)| (w, f64::from((*n).clamp(1, 130)), "en"))
                })
            else {
                continue;
            };
            let original = &raw[i..j];
            let term = self.pinned.contains(s);
            let penalty = match (original != s, s.len(), term) {
                (true, _, _) => -3.,
                // An odd-length input also permits one literal letter and
                // complete syllables. Keep that route beside a partial final.
                (_, 1, _)
                    if ranked
                        && !end.is_multiple_of(2)
                        && end >= 5
                        && (j == end || i == 0)
                        && !self.chinese_run(&k[..end - 1])
                        && !self.en.contains_key(k) =>
                {
                    -1.
                }
                (_, 1, _) => 7.,
                (_, 2, true) => -0.5,
                (_, _, true) => 0.,
                (_, 2, _) => 4.,
                _ => 2.,
            };
            let display = if original != s { original } else { word };
            let cost = (FREQUENCY_SCALE / freq).ln();
            add(j, display, cost, kind, penalty, None);
            let digits = k[j..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 && term {
                add(
                    j + digits,
                    &format!("{}{}", display, &k[j..j + digits]),
                    cost,
                    "en",
                    penalty + 0.4,
                    Some(display.into()),
                );
            }
        }
        let rest = &raw[i..];
        let n = rest.bytes().take_while(u8::is_ascii_uppercase).count();
        let after = &rest.as_bytes()[n..];
        let literal = if n > 0
            && (after.is_empty()
                || after[0].is_ascii_digit()
                || after.len() >= 2 && after[..2].iter().all(u8::is_ascii_lowercase))
        {
            n
        } else {
            rest.bytes().take_while(u8::is_ascii_digit).count()
        };
        if literal > 0 && !self.en.contains_key(&k[i..i + literal]) {
            add(i + literal, &rest[..literal], 10., "raw", 1., None);
        }
        if i == 0
            && raw
                .bytes()
                .any(|x| x.is_ascii_uppercase() || x.is_ascii_digit())
            && !self.en.contains_key(k)
        {
            add(end, raw, 11., "raw", end as f64 * 1.6, None);
        }
        let tail = &k[i..];
        let len = tail.len();
        if partial
            && len == 1
            && let Some(words) = self.short.get(tail)
        {
            for (w, c) in self.words(words) {
                add(end, w, c, "partial", 4., None);
            }
        }
        if partial && (3..=11).contains(&len) && len % 2 == 1 {
            for ch in 'a'..='z' {
                if let Some(words) = self.cn.get(&format!("{tail}{ch}")) {
                    for (w, c) in self.words(words).take(2) {
                        add(end, w, c, "partial", 4., None);
                    }
                }
            }
        }
        if partial
            && i == 0
            && (2..=6).contains(&len)
            && let Some(words) = self.short.get(tail)
        {
            for (w, c) in self.words(words) {
                add(end, w, c, "short", len as f64 * 0.8, None);
            }
        }
        if partial && let Some(words) = self.english.get(tail) {
            for (w, c) in self.words(words) {
                add(
                    end,
                    w,
                    c,
                    "predict",
                    6. + 0.45 * (w.len() - len) as f64,
                    None,
                );
            }
        }
        if correct && i == 0 && (4..=14).contains(&end) && end.is_multiple_of(2) {
            let mut alt = k.as_bytes().to_vec();
            for (j, b) in k.bytes().enumerate() {
                if let Some(adj) = ADJACENT.get(&b) {
                    for &a in adj {
                        alt[j] = a;
                        if let Some(words) = self.cn.get(std::str::from_utf8(&alt).unwrap()) {
                            for (w, c) in self.words(words).take(2) {
                                add(end, w, c, "correct", 5., None);
                            }
                        }
                    }
                    alt[j] = b;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;
