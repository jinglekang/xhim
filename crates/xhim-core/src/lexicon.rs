use anyhow::{Result, ensure};
use indexmap::IndexMap;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

type Word = (String, f64);
type Index = HashMap<String, Vec<Word>>;
pub(crate) const MAX_CN_KEYS: usize = 14;

#[derive(Deserialize)]
pub(crate) struct Lexicon {
    pub cn: IndexMap<String, Vec<Word>>,
    pub en: IndexMap<String, Word>,
    pub variants: Index,
    #[serde(rename = "caseHints")]
    pub hints: HashMap<String, HashMap<String, String>>,
    pub pinned: HashSet<String>,
    #[serde(skip)]
    prefix: Index,
    #[serde(skip)]
    short: Index,
    #[serde(skip)]
    english: Index,
    #[serde(skip)]
    adjacent: HashMap<u8, Vec<u8>>,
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
    pub fn read(data: &[u8]) -> Result<Self> {
        let mut lex: Self = serde_json::from_slice(data)?;
        for (k, v) in &lex.cn {
            ensure!(
                k.is_ascii()
                    && k.len() % 2 == 0
                    && !k.is_empty()
                    && v.iter()
                        .all(|(w, f)| w.chars().count() * 2 == k.len() && f.is_finite()),
                "Invalid Chinese key"
            );
            if k.len() == 2 {
                lex.prefix
                    .entry(k[..1].into())
                    .or_default()
                    .extend(v.iter().take(16).cloned());
            }
            if (4..=12).contains(&k.len()) {
                lex.short
                    .entry(k.chars().step_by(2).collect())
                    .or_default()
                    .extend(v.iter().take(4).cloned());
            }
        }
        for (k, (word, count)) in &lex.en {
            ensure!(
                k.is_ascii() && !k.is_empty() && *count > 0. && word.to_ascii_lowercase() == *k,
                "Invalid English entry"
            );
            if *count >= 100. || lex.pinned.contains(k) {
                for j in 2..k.len() {
                    lex.english
                        .entry(k[..j].into())
                        .or_default()
                        .push((word.clone(), (65e6 / count).ln()));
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
        Ok(lex)
    }

    pub fn edges(&self, raw: &str, k: &str, i: usize, partial: bool, correct: bool) -> Vec<Edge> {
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
        for j in (i + 2..=end.min(i + MAX_CN_KEYS)).step_by(2) {
            if let Some(entries) = self.cn.get(&k[i..j]) {
                for (word, c) in entries.iter().take(if j == i + 2 { 32 } else { 8 }) {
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
        }
        for j in i + 1..=end.min(i + 24) {
            let s = &k[i..j];
            let Some((word, freq)) = self.en.get(s) else {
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
            let cost = (65e6 / freq).ln();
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
