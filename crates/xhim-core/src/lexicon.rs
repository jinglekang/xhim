use anyhow::{Result, ensure};
use indexmap::IndexMap;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

type Word = (String, f64);
type Index = HashMap<String, Vec<Word>>;
type Reading = ([char; 2], [u8; 4]);

// Index the first committed character and the most recent key pair.
// References share the text, full spelling and frequency in cn.
#[derive(PartialOrd, Ord, PartialEq, Eq)]
struct Ending {
    first: char,
    keys: [u8; 2],
    group: u32,
    slot: u16,
}

pub(crate) struct Completion<'a> {
    pub code: &'a str,
    pub word: &'a str,
    pub tail: &'a str,
    pub matched: usize,
    pub cost: f64,
}

// Longer expressions fall outside the position-specific word scorer.
pub(crate) const LONG_WORD_KEYS: usize = 10;
const FREQUENCY_SCALE: f64 = 65e6;
const LETTERS: usize = 27; // zero marks either word boundary

#[derive(Deserialize)]
pub(crate) struct Lexicon {
    pub cn: IndexMap<String, Vec<Word>>,
    #[serde(skip)]
    pub max_cn_keys: usize,
    #[serde(skip)]
    conflicts: HashSet<Reading>,
    #[serde(skip)]
    endings: Vec<Ending>,
    #[serde(skip)]
    readings: HashMap<char, Option<[u8; 2]>>,
    pub en: IndexMap<String, Word>,
    pub variants: Index,
    #[serde(rename = "caseHints")]
    pub hints: HashMap<String, HashMap<String, String>>,
    pub pinned: HashSet<String>,
    pub technical: crate::language::Technical,
    #[serde(skip)]
    prefix: Index,
    #[serde(skip)]
    short: Index,
    #[serde(skip)]
    english: Index,
    #[serde(skip)]
    pub acronym_bonus: HashMap<String, f64>,
    #[serde(skip)]
    adjacent: HashMap<u8, Vec<u8>>,
    #[serde(skip)]
    letters: Vec<f64>,
}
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

    pub fn read(data: &[u8]) -> Result<Self> {
        let mut lex: Self = serde_json::from_slice(data)?;
        lex.technical.validate()?;
        for (group, (k, v)) in lex.cn.iter().enumerate() {
            ensure!(
                k.is_ascii()
                    && k.len() % 2 == 0
                    && !k.is_empty()
                    && v.iter()
                        .all(|(w, f)| w.chars().count() * 2 == k.len() && f.is_finite()),
                "Invalid Chinese key"
            );
            lex.max_cn_keys = lex.max_cn_keys.max(k.len());
            if k.len() == 2 {
                let keys = k.as_bytes().try_into()?;
                for (word, _) in v {
                    let ch = word.chars().next().unwrap();
                    lex.readings
                        .entry(ch)
                        .and_modify(|r| *r = None)
                        .or_insert(Some(keys));
                }
                lex.prefix
                    .entry(k[..1].into())
                    .or_default()
                    .extend(v.iter().take(16).cloned());
            } else {
                // A long expression may already be recognisable while typing.
                // Short words contribute only when their last syllable is entered.
                let start = if k.len() >= LONG_WORD_KEYS {
                    4
                } else {
                    k.len() - 2
                };
                for &keys in k.as_bytes()[start..].as_chunks::<2>().0 {
                    for (slot, (word, _)) in v.iter().enumerate() {
                        lex.endings.push(Ending {
                            first: word.chars().next().unwrap(),
                            keys,
                            group: group.try_into()?,
                            slot: slot.try_into()?,
                        });
                    }
                }
            }
            if (4..=12).contains(&k.len()) {
                lex.short
                    .entry(k.chars().step_by(2).collect())
                    .or_default()
                    .extend(v.iter().take(4).cloned());
            }
        }
        lex.endings.sort_unstable();
        lex.endings.dedup();
        lex.endings.shrink_to_fit();
        lex.conflicts = lex.reading_conflicts();
        for (k, (word, count)) in &lex.en {
            ensure!(
                k.is_ascii() && !k.is_empty() && *count > 0. && word.to_ascii_lowercase() == *k,
                "Invalid English entry"
            );
            // Convert the Chinese costs back to counts using the same scale
            // as training/lexicon.py. Ambiguous codes such as UI (是, 时)
            // should get little or no extra credit for the English reading.
            if k.len() == 2 && *count >= 1600. && word.bytes().all(|b| b.is_ascii_uppercase()) {
                let han: f64 = lex
                    .cn
                    .get(k)
                    .into_iter()
                    .flatten()
                    .map(|(_, cost)| FREQUENCY_SCALE * (-cost).exp())
                    .sum();
                let bonus = (6.5 - (han / count).ln_1p()).max(0.);
                if bonus > 0. {
                    lex.acronym_bonus.insert(word.clone(), bonus);
                }
            }
            if *count >= 100. || lex.pinned.contains(k) {
                for j in 2..k.len() {
                    lex.english
                        .entry(k[..j].into())
                        .or_default()
                        .push((word.clone(), (FREQUENCY_SCALE / count).ln()));
                }
            }
        }
        for map in [&mut lex.prefix, &mut lex.short, &mut lex.english] {
            for words in map.values_mut() {
                words.sort_by(|a, b| a.1.total_cmp(&b.1));
                words.truncate(20);
            }
        }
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
                    lex.adjacent.entry(a).or_default().push(b);
                }
            }
        }
        lex.train_spelling();
        Ok(lex)
    }

    // Character trigrams cost one small table. Count each distinct English
    // spelling once so frequent acronyms do not dominate unfamiliar names.
    fn train_spelling(&mut self) {
        self.letters = vec![0.25; LETTERS * LETTERS * LETTERS];
        for word in self
            .en
            .keys()
            .filter(|s| s.len() >= 4 && s.bytes().all(|b| b.is_ascii_lowercase()))
        {
            let mut state = 0;
            for b in word.bytes().map(|b| usize::from(b - b'a' + 1)).chain([0]) {
                self.letters[state * LETTERS + b] += 1.;
                state = state % LETTERS * LETTERS + b;
            }
        }
        for chunk in self.letters.chunks_mut(LETTERS) {
            let total: f64 = chunk.iter().sum();
            for count in chunk {
                *count = (total / *count).ln();
            }
        }
    }

    fn chinese_run(&self, s: &str) -> bool {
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

    // Compare the most common syllable and the English word on the same
    // frequency scale. Keep acronyms and attested English contexts intact.
    pub fn syllable_prior(&self, key: &str, prefix: &str) -> Option<(&str, f64)> {
        let (ch, cost) = self.chinese_edges(key).first()?;
        let (spelling, count) = self.en.get(key)?;
        if spelling.bytes().all(|c| c.is_ascii_uppercase()) {
            return None;
        }
        if let Some(hints) = self.hints.get(key) {
            let pos = prefix.char_indices().nth_back(1).map_or(0, |(pos, _)| pos);
            if hints.contains_key(&format!("{}_", &prefix[pos..])) {
                return None;
            }
        }
        let prior = (FREQUENCY_SCALE / count).ln() - cost;
        (prior > 0.).then_some((ch, prior))
    }

    pub fn unique_reading(&self, ch: char) -> Option<&str> {
        std::str::from_utf8(self.readings.get(&ch)?.as_ref()?).ok()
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
            let target = (first, keys);
            let start = self.endings.partition_point(|e| (e.first, e.keys) < target);
            for e in &self.endings[start..] {
                if (e.first, e.keys) != target {
                    break;
                }
                let (code, words) = self.cn.get_index(e.group as usize).unwrap();
                if code.get(offset..end) != Some(raw)
                    || (end < code.len() && (i == 0 || code.len() < LONG_WORD_KEYS))
                {
                    continue;
                }
                let (word, cost) = &words[e.slot as usize];
                let Some(rest) = word.strip_prefix(prefix) else {
                    continue;
                };
                let stop = rest
                    .char_indices()
                    .nth(raw.len() / 2)
                    .map_or(rest.len(), |(j, _)| j);
                result.push(Completion {
                    code,
                    word,
                    tail: &rest[..stop],
                    matched: end,
                    cost: *cost,
                });
            }
        }
        result
    }

    pub fn chinese_edges(&self, keys: &str) -> &[Word] {
        if !(2..=self.max_cn_keys).contains(&keys.len()) || !keys.len().is_multiple_of(2) {
            return &[];
        }
        let limit = if keys.len() == 2 { 32 } else { 8 };
        let entries = self.cn.get(keys).map_or(&[][..], Vec::as_slice);
        &entries[..entries.len().min(limit)]
    }

    // A character can have a valid reading in isolation that is unlikely
    // inside a known word. Index only mismatches reachable by single edges.
    fn reading_conflicts(&self) -> HashSet<Reading> {
        let mut singles = HashMap::<char, Vec<[u8; 2]>>::new();
        for code in self.cn.keys().filter(|code| code.len() == 2) {
            let key = code.as_bytes().try_into().unwrap();
            for (word, _) in self.chinese_edges(code) {
                singles
                    .entry(word.chars().next().unwrap())
                    .or_default()
                    .push(key);
            }
        }
        let mut conflicts = HashSet::new();
        for (code, words) in &self.cn {
            if code.len() != 4 {
                continue;
            }
            for (word, _) in words {
                let mut chars = word.chars();
                let pair = [chars.next().unwrap(), chars.next().unwrap()];
                let (Some(left), Some(right)) = (singles.get(&pair[0]), singles.get(&pair[1]))
                else {
                    continue;
                };
                for &[a, b] in left {
                    for &[c, d] in right {
                        if [a, b, c, d] != code.as_bytes() {
                            conflicts.insert((pair, [a, b, c, d]));
                        }
                    }
                }
            }
        }
        // A second dictionary reading, even in a longer phrase or name,
        // is sufficient to protect the pair. This must be order independent.
        for (code, words) in &self.cn {
            for (word, _) in words {
                let mut chars = word.chars();
                let mut left = chars.next().unwrap();
                for (right, keys) in chars.zip(code.as_bytes().windows(4).step_by(2)) {
                    conflicts.remove(&([left, right], keys.try_into().unwrap()));
                    left = right;
                }
            }
        }
        conflicts
    }

    pub(crate) fn reading_conflict(&self, keys: &str, left: char, right: char) -> bool {
        keys.as_bytes()
            .try_into()
            .is_ok_and(|code| self.conflicts.contains(&([left, right], code)))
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
                    *c,
                    "zh",
                    if raw[i..j] != k[i..j] { 5. } else { 0. },
                    None,
                );
            }
        }
        for j in i + 1..=end.min(i + 24) {
            let s = &k[i..j];
            let Some((word, freq)) = self.en.get(s).map(|(w, c)| (w, *c)).or_else(|| {
                // Names observed only in source code need surrounding text:
                // do not turn a complete short Chinese word into an identifier.
                if !ranked || end - s.len() < 2 {
                    return None;
                }
                self.technical
                    .terms
                    .get(s)
                    .map(|(_, n, w)| (w, f64::from((*n).clamp(1, 130))))
            }) else {
                continue;
            };
            let original = &raw[i..j];
            let term = self.pinned.contains(s);
            let penalty = match (original != s, s.len(), term) {
                (true, _, _) => -3.,
                (_, 1, _) => 7.,
                (_, 2, true) => -0.5,
                (_, _, true) => 0.,
                (_, 2, _) => 4.,
                _ => 2.,
            };
            let display = if original != s { original } else { word };
            let cost = (FREQUENCY_SCALE / freq).ln();
            add(j, display, cost, "en", penalty, None);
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
            && let Some(words) = self.prefix.get(tail)
        {
            for (w, c) in words {
                add(end, w, *c, "partial", 4., None);
            }
        }
        if partial && (3..=11).contains(&len) && len % 2 == 1 {
            for ch in 'a'..='z' {
                if let Some(words) = self.cn.get(&format!("{tail}{ch}")) {
                    for (w, c) in words.iter().take(2) {
                        add(end, w, *c, "partial", 4., None);
                    }
                }
            }
        }
        if partial
            && i == 0
            && (2..=6).contains(&len)
            && let Some(words) = self.short.get(tail)
        {
            for (w, c) in words {
                add(end, w, *c, "short", len as f64 * 0.8, None);
            }
        }
        if partial && let Some(words) = self.english.get(tail) {
            for (w, c) in words.iter().take(4) {
                add(
                    end,
                    w,
                    *c,
                    "predict",
                    6. + 0.45 * (w.len() - len) as f64,
                    None,
                );
            }
        }
        if correct && i == 0 && (4..=14).contains(&end) && end.is_multiple_of(2) {
            let mut alt = k.as_bytes().to_vec();
            for (j, b) in k.bytes().enumerate() {
                if let Some(adj) = self.adjacent.get(&b) {
                    for &a in adj {
                        alt[j] = a;
                        if let Some(words) = self.cn.get(std::str::from_utf8(&alt).unwrap()) {
                            for (w, c) in words.iter().take(2) {
                                add(end, w, *c, "correct", 5., None);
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
