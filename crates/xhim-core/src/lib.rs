//! Offline decoding for XHIM. Share an Engine, keep one Session per input context.
mod compose;
pub mod diagnostics;
mod frequency;
mod lexicon;
mod ranking;
pub mod words;
use anyhow::{Context, Result, ensure};
pub use compose::{
    ChinesePunctuation, Choice, ChoiceKind, Composition, Preedit, RankedChoice, Session, WordPrefix,
};
use indexmap::IndexMap;
use lexicon::Lexicon;
use ranking::Ranker;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
    sync::LazyLock,
};
use xhim_model::{Model, Scorer, State};

pub struct Engine {
    lex: Lexicon,
    lm: Option<Model>,
    rank: Option<Ranker>,
    pub fingerprint: String,
}

/// Load only the files used by this stage. Ranker training starts with Neural.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dictionary,
    Neural,
    Ranked,
}

pub type Features = [f64; 10];

#[derive(Clone, Copy)]
pub struct QueryOptions {
    pub limit: usize,
    pub all_singles: bool,
    pub partial: bool,
    pub correct: bool,
    pub blend: f64,
}

impl Default for QueryOptions {
    fn default() -> Self {
        Self {
            limit: 10,
            all_singles: false,
            partial: true,
            correct: false,
            blend: 0.72,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub text: String,
    pub parts: Vec<String>,
    /// Chinese syllables in raw key byte offsets. English and literals have no spans.
    pub syllables: Vec<std::ops::Range<usize>>,
    pub kind: &'static str,
    pub cost: f64,
}

#[derive(Clone)]
struct Route {
    row: Candidate,
    // Bit i closes a segment after key i. Only surviving routes need
    // allocated strings for their segments. A query has at most 64 keys.
    ends: u64,
    chinese_ends: u64,
    state: State,
    lm: f64,
    lex: f64,
}

const BEAM: usize = 8;
const SENTENCE_BEAM: usize = 32;
const MAX_PREFIX_GAP: f64 = 6.;
// Comparable to the most frequent multi-character entries in the lexicon.
const PERSONAL_WORD_COST: f64 = 6.;

// Extra slots for two-syllable input belong only to full Chinese paths.
// Otherwise a low-ranked two-letter acronym can displace a common word
// when the ranker sees it for the first time.
fn shortlist(rows: Vec<Route>, limit: usize, widen: bool) -> Vec<Route> {
    let mut paths = best(
        rows,
        if widen {
            limit.saturating_mul(2)
        } else {
            limit
        },
        |p| &p.row,
    );
    if widen {
        let mut index = 0;
        paths.retain(|p| {
            index += 1;
            index <= limit || (p.row.kind == "exact" && p.chinese_ends == p.ends)
        });
    }
    paths
}

fn best<T>(mut rows: Vec<T>, limit: usize, view: impl Fn(&T) -> &Candidate) -> Vec<T> {
    rows.sort_by(|a, b| view(a).cost.total_cmp(&view(b).cost));
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter(|p| seen.insert(view(p).text.clone()))
        .take(limit)
        .collect()
}

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Za-z][A-Za-z0-9]*").unwrap());

impl Candidate {
    fn is_exact(&self) -> bool {
        matches!(self.kind, "exact" | "personal")
    }
}

impl Engine {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        Self::load_for(dir, Mode::Ranked)
    }

    pub fn load_for(dir: impl AsRef<Path>, mode: Mode) -> Result<Self> {
        let mut hash = Sha256::new();
        let mut read = |name: &str| -> Result<Vec<u8>> {
            let path = dir.as_ref().join(name);
            let data = fs::read(&path).with_context(|| format!("无法读取 {}", path.display()))?;
            hash.update(name);
            hash.update(&data);
            Ok(data)
        };
        let lm = if mode == Mode::Dictionary {
            None
        } else {
            Some(Model::read(&read("lm.int8.safetensors")?)?)
        };
        let lex = Lexicon::read(&read("lexicon.json")?)?;
        let rank = if mode == Mode::Ranked {
            Some(
                Ranker::read(&read("rank.json")?)
                    .context("rank.json 无效，请使用与当前程序配套的排序模型")?,
            )
        } else {
            None
        };
        let fingerprint = format!("{:x}", hash.finalize())[..12].to_owned();
        Ok(Self {
            lm,
            lex,
            rank,
            fingerprint,
        })
    }
    // The column order is shared with training/rank.py. Extract before case restoration.
    fn features(&self, r: &Route, lm: &Model) -> Features {
        let mut f = [
            r.lm,
            r.lex,
            r.ends.count_ones() as f64,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
        ];
        for m in WORD.find_iter(&r.row.text) {
            let key = m.as_str().to_ascii_lowercase();
            f[3] += 1.;
            if key.len() == 1 {
                f[4] += 1.;
            }
            if key.len() == 2 {
                f[5] += 1.;
            }
            if self.lex.pinned.contains(&key) {
                f[6] += 1.;
            }
            f[7] += key.len() as f64;
            if lm.id(&key) == 2 {
                f[8] += 1.;
            }
            if !self.lex.en.contains_key(&key) {
                f[9] += 1.;
            }
        }
        f
    }

    /// Exact paths before re-ranking, spelling variants, personalization and raw fallback.
    pub fn training_candidates(&self, keys: &str) -> Result<Vec<(String, Features)>> {
        let lm = self.lm.as_ref().context("训练排序器需要语言模型")?;
        ensure!(is_code(keys), "排序器样本必须为 1–64 个字母或数字");
        let routes = self.search(keys, "", QueryOptions::default(), None);
        Ok(routes
            .into_iter()
            .filter(|p| p.row.kind == "exact")
            .map(|p| {
                let features = self.features(&p, lm);
                (p.row.text, features)
            })
            .collect())
    }

    /// Check whether a default standalone query kept a spelling before reranking.
    /// For evaluation only. The raw fallback is appended after search.
    pub fn in_shortlist(&self, keys: &str, goal: &str, options: QueryOptions) -> bool {
        is_code(keys)
            && self
                .search(keys, "", options, None)
                .iter()
                .any(|p| p.row.text.eq_ignore_ascii_case(goal))
    }

    /// Trace a target through the same lattice without beam pruning or case restoration.
    pub fn reachable(&self, keys: &str, goal: &str) -> bool {
        if keys.eq_ignore_ascii_case(goal) {
            return true;
        }
        if !is_code(keys) {
            return false;
        }
        let k = keys.to_ascii_lowercase();
        let target = goal.to_ascii_lowercase();
        let mut positions = vec![HashSet::new(); k.len() + 1];
        positions[0].insert(0);
        for i in 0..k.len() {
            let current = std::mem::take(&mut positions[i]);
            if current.is_empty() {
                continue;
            }
            for edge in self.lex.edges(keys, &k, i, true, false) {
                let word = edge.word.to_ascii_lowercase();
                for &pos in &current {
                    if target[pos..].starts_with(&word) {
                        positions[edge.to].insert(pos + word.len());
                    }
                }
            }
        }
        positions[k.len()].contains(&target.len())
    }

    // Apply spelling hints after pruning so case variants do not crowd out homophones.
    fn restore_case(&self, rows: &mut Vec<Candidate>, context: &str) {
        let mut extra = Vec::new();
        for row in rows.iter_mut().filter(|r| r.is_exact()) {
            let mut words = Vec::new();
            let mut end = 0;
            for m in WORD.find_iter(&row.text) {
                words.push(&row.text[end..m.start()]);
                words.push(m.as_str());
                end = m.end();
            }
            if end == 0 {
                continue;
            }
            words.push(&row.text[end..]);
            let mut changes: IndexMap<String, Vec<usize>> = IndexMap::new();
            for i in (1..words.len()).step_by(2) {
                let key = words[i].to_ascii_lowercase();
                let Some(entry) = self.lex.en.get(&key) else {
                    continue;
                };
                words[i] = &entry.0;
                if !self.lex.variants.contains_key(&key) {
                    continue;
                }
                if let Some(hints) = self.lex.hints.get(&key) {
                    let before = if i == 1 { context } else { "" };
                    let left: String = words[i - 1]
                        .chars()
                        .rev()
                        .chain(before.chars().rev())
                        .take(2)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let right: String = words[i + 1].chars().take(2).collect();
                    if let Some(form) = hints
                        .get(&format!("_{right}"))
                        .or_else(|| hints.get(&format!("{left}_")))
                    {
                        words[i] = form;
                    }
                }
                changes.entry(key).or_default().push(i);
            }
            let restored = words.concat();
            for (key, positions) in changes {
                let entry = &self.lex.en[&key];
                for (text, count) in std::iter::once(entry).chain(&self.lex.variants[&key]) {
                    if positions.iter().all(|&i| words[i] == text) {
                        continue;
                    }
                    let mut alt = words.clone();
                    for &i in &positions {
                        alt[i] = text;
                    }
                    extra.push(Candidate {
                        text: alt.concat(),
                        cost: row.cost + 2. + (10. / count).ln_1p(),
                        ..row.clone()
                    });
                }
            }
            row.text = restored;
        }
        rows.extend(extra);
    }

    // Fusing separate English edges can invent capitalization for a name
    // we have never seen. Keep a literal spelling and a name form available
    // without letting variants compete for beam slots or replace the winner.
    fn spelling_alternatives(&self, rows: &mut Vec<Candidate>) {
        let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
            return;
        };
        if first.kind != "exact" || first.syllables.is_empty() {
            return;
        }
        for m in WORD.find_iter(&first.text) {
            let word = m.as_str();
            if word.len() < 4 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
                continue;
            }
            let key = word.to_ascii_lowercase();
            if self.lex.pinned.contains(&key) || self.lex.variants.contains_key(&key) {
                continue;
            }
            let unknown = !self.lex.en.contains_key(&key);
            if !unknown && word == key {
                continue;
            }
            let positions: Vec<_> = WORD
                .find_iter(&first.text)
                .filter(|other| other.as_str().eq_ignore_ascii_case(word))
                .map(|other| other.range())
                .collect();
            let mut extra = Vec::new();
            let mut add = |form: &str| {
                if form != word {
                    let mut row = first.clone();
                    for pos in &positions {
                        row.text.replace_range(pos.clone(), form);
                    }
                    row.cost += 2.5;
                    extra.push(row);
                }
            };
            add(&key);
            if unknown {
                let mut name = key;
                name[..1].make_ascii_uppercase();
                add(&name);
            }
            rows.extend(extra);
            break;
        }
    }

    fn search(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
        pins: Option<&BTreeMap<String, String>>,
    ) -> Vec<Route> {
        let blend = if self.lm.is_some() { options.blend } else { 0. };
        let k = raw.to_ascii_lowercase();
        let n = raw.len();
        // The word scorer only sees completed paths. Preserve more first
        // characters until both syllables can be scored together.
        let two_syllables = self.rank.is_some()
            && n == 4
            && raw.bytes().all(|b| b.is_ascii_lowercase())
            && self.lex.cn.contains_key(&raw[..2])
            && self.lex.cn.contains_key(&raw[2..]);
        // A plausible prefix can recover once the next word is known. Keep
        // the normal beam for short queries and only widen near a close race.
        let sentence = n >= 8 && self.rank.is_some();
        let beam = if sentence { SENTENCE_BEAM } else { BEAM };
        let mut grid = vec![vec![]; n + 1];
        let mut terms: Vec<Option<Route>> = vec![None; n + 1];
        let mut scorer = Scorer::default();
        grid[0].push(Route {
            ends: 0,
            chinese_ends: 0,
            state: self.lm.as_ref().map_or([0; 4], |lm| lm.start(context)),
            lm: 0.,
            lex: 0.,
            row: Candidate {
                text: String::new(),
                parts: vec![],
                syllables: vec![],
                cost: 0.,
                kind: "exact",
            },
        });
        for i in 0..n {
            if grid[i].is_empty() {
                continue;
            }
            if i == 6
                && n.is_multiple_of(2)
                && raw.bytes().all(|b| b.is_ascii_lowercase())
                && self.rank.is_some()
                && let Some(lm) = &self.lm
            {
                ranking::retain_prefix(lm, &raw[..i], &mut grid[i]);
            }
            let mut prev = shortlist(std::mem::take(&mut grid[i]), beam, two_syllables && i == 2);
            if sentence && prev.len() > BEAM {
                let ceiling = prev[0].row.cost + MAX_PREFIX_GAP;
                prev.truncate(prev.partition_point(|p| p.row.cost <= ceiling).max(BEAM));
            }
            let saved = terms[i]
                .take()
                .filter(|t| !prev.iter().any(|p| p.row.text == t.row.text));
            let mut edges = self.lex.edges(raw, &k, i, options.partial, options.correct);
            if let Some(pins) = pins {
                for (len, text) in self.personal_words(&raw[i..], pins) {
                    // Session already gives exact whole-input pins first place.
                    if len == n {
                        continue;
                    }
                    edges.push(lexicon::Edge {
                        to: i + len,
                        word: text.into(),
                        lex: PERSONAL_WORD_COST,
                        penalty: 0.,
                        kind: "personal",
                        base: None,
                    });
                }
            }
            for e in edges {
                let word = e.base.as_deref().unwrap_or(&e.word);
                let keep = self.lm.is_some()
                    && e.kind == "en"
                    && e.to < n
                    && self.lex.pinned.contains(&word.to_ascii_lowercase());
                let whole = matches!(e.kind, "zh" | "personal");
                let rescue = whole && e.word.chars().count() >= 2;
                let chinese = whole || matches!(e.kind, "short" | "partial" | "correct");
                let width = if whole { prev.len() } else { beam };
                for p in prev
                    .iter()
                    .take(width)
                    .chain(saved.iter().filter(|_| rescue))
                {
                    let (state, lm) = self
                        .lm
                        .as_ref()
                        .map_or((p.state, 0.), |model| scorer.advance(model, p.state, word));
                    // A learned name is one familiar word. Advance on every
                    // character for the next prediction, but cap its own cost
                    // so rare characters aren't penalized again at each step.
                    let lm = if e.kind == "personal" {
                        lm.min(e.lex)
                    } else {
                        lm
                    };
                    let kind = match e.kind {
                        "personal" if p.row.kind == "exact" => "personal",
                        "short" | "predict" | "correct" | "partial" => e.kind,
                        _ => p.row.kind,
                    };
                    let cost = p.row.cost + blend * lm + (1. - blend) * e.lex + e.penalty;
                    let end = 1 << (e.to - 1);
                    let mut text = String::with_capacity(p.row.text.len() + e.word.len());
                    text.push_str(&p.row.text);
                    text.push_str(&e.word);
                    let path = Route {
                        ends: p.ends | end,
                        chinese_ends: p.chinese_ends | if chinese { end } else { 0 },
                        row: Candidate {
                            text,
                            kind,
                            parts: vec![],
                            syllables: vec![],
                            cost,
                        },
                        state,
                        lm: p.lm + lm,
                        lex: p.lex + e.lex,
                    };
                    if keep && terms[e.to].as_ref().is_none_or(|t| cost < t.row.cost) {
                        terms[e.to] = Some(path.clone());
                    }
                    grid[e.to].push(path);
                }
            }
        }
        shortlist(grid.pop().unwrap(), options.limit.max(32), two_syllables)
    }

    fn decode(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
        preferences: Option<&frequency::Preferences>,
        pins: Option<&BTreeMap<String, String>>,
    ) -> Vec<Candidate> {
        let pool = self.search(raw, context, options, pins);
        let k = raw.to_ascii_lowercase();
        let rank = self
            .rank
            .as_ref()
            .zip(self.lm.as_ref())
            .filter(|_| raw == k && !k.bytes().any(|b| b.is_ascii_digit()));
        let mut offset = None;
        let mut rows = Vec::new();
        for mut r in pool {
            if r.row.is_exact()
                && let Some((ranker, lm)) = rank
            {
                let pred: f64 = self
                    .features(&r, lm)
                    .iter()
                    .zip(&ranker.weights)
                    .map(|(x, w)| x * w)
                    .sum();
                r.row.cost = pred + *offset.get_or_insert(r.row.cost - pred);
            }
            // A short-code edge spans the entire query. In a partial edge only
            // the final syllable can be missing its second key.
            let width = if r.row.kind == "short" { 1 } else { 2 };
            let mut start = 0;
            r.row.parts.reserve(r.ends.count_ones() as usize);
            while r.ends != 0 {
                let last = r.ends.trailing_zeros();
                let end = last as usize + 1;
                r.row.parts.push(raw[start..end].into());
                if r.chinese_ends & (1 << last) != 0 {
                    r.row.syllables.extend(
                        (start..end)
                            .step_by(width)
                            .map(|at| at..(at + width).min(end)),
                    );
                }
                r.ends &= r.ends - 1;
                start = end;
            }
            rows.push(r.row);
        }
        if raw == k {
            self.restore_case(&mut rows, context);
        }
        if let Some((ranker, lm)) = rank {
            ranker.rerank(lm, raw, context, &mut rows);
            self.spelling_alternatives(&mut rows);
        }
        if let Some(scores) = preferences.and_then(|p| p.frequencies.as_ref()) {
            scores.adjust(raw, &mut rows);
        }
        let preferred = preferences.and_then(|p| p.temporary.get(&k));
        for r in &mut rows {
            if Some(&r.text) == preferred && r.is_exact() {
                r.cost -= 10.;
            }
        }
        let mut rows = best(rows, options.limit, |p| p);
        add_raw(&mut rows, raw);
        if options.all_singles && raw.len() == 2 {
            if let Some(entries) = self.lex.cn.get(&k) {
                let mut seen: HashSet<_> = rows.iter().map(|r| r.text.clone()).collect();
                for (text, _) in entries {
                    if seen.insert(text.clone()) {
                        rows.push(Candidate {
                            text: text.clone(),
                            parts: vec![raw.into()],
                            syllables: std::iter::once(0..raw.len()).collect(),
                            kind: "exact",
                            cost: 1000.,
                        });
                    }
                }
            }
            if let Some(i) = rows.iter().position(|r| Some(&r.text) == preferred) {
                rows[..=i].rotate_right(1);
            }
        }
        rows
    }
}

fn is_code(raw: &str) -> bool {
    (1..=64).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn add_raw(rows: &mut Vec<Candidate>, raw: &str) {
    if !raw.is_empty() && !rows.iter().any(|r| r.text == raw) {
        rows.push(Candidate {
            text: raw.into(),
            parts: vec![raw.into()],
            syllables: vec![],
            kind: "raw",
            cost: 999.,
        });
    }
}
