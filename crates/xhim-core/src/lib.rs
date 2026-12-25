//! Offline decoding for XHIM. Share an Engine, keep one Session per input context.
mod compose;
mod lexicon;
pub mod words;
use anyhow::{Context, Result, ensure};
pub use compose::{
    ChinesePunctuation, Choice, ChoiceKind, Composition, Preedit, RankedChoice, Session, WordPrefix,
};
use indexmap::IndexMap;
use lexicon::Lexicon;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path, sync::LazyLock};
use xhim_model::{Model, Scorer, State};

pub struct Engine {
    lex: Lexicon,
    lm: Option<Model>,
    rank: Option<Features>,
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
    // A search covers at most 64 keys, so one bit per edge fits without
    // allocating another vector for every discarded beam expansion.
    chinese_parts: u64,
    state: State,
    lm: f64,
    lex: f64,
}

fn is_full_chinese(row: &Candidate, len: usize) -> bool {
    row.kind == "exact" && row.syllables.len() * 2 == len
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

const BEAM: usize = 8;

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
            index <= limit
                || (p.row.kind == "exact"
                    && p.chinese_parts.count_ones() as usize == p.row.parts.len())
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
            Some(serde_json::from_slice(&read("rank.json")?)?)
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
            r.row.parts.len() as f64,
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
        let routes = self.search(keys, "", QueryOptions::default());
        Ok(routes
            .into_iter()
            .filter(|p| p.row.kind == "exact")
            .map(|p| {
                let features = self.features(&p, lm);
                (p.row.text, features)
            })
            .collect())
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
        for row in rows.iter_mut().filter(|r| r.kind == "exact") {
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

    fn search(&self, raw: &str, context: &str, options: QueryOptions) -> Vec<Route> {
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
        let mut grid = vec![vec![]; n + 1];
        let mut terms: Vec<Option<Route>> = vec![None; n + 1];
        let mut scorer = Scorer::default();
        grid[0].push(Route {
            chinese_parts: 0,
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
            let prev = shortlist(std::mem::take(&mut grid[i]), BEAM, two_syllables && i == 2);
            let saved = terms[i]
                .take()
                .filter(|t| !prev.iter().any(|p| p.row.text == t.row.text));
            for e in self.lex.edges(raw, &k, i, options.partial, options.correct) {
                let word = e.base.as_deref().unwrap_or(&e.word);
                let keep = self.lm.is_some()
                    && e.kind == "en"
                    && e.to < n
                    && self.lex.pinned.contains(&word.to_ascii_lowercase());
                let rescue = e.kind == "zh" && e.word.chars().count() >= 2;
                let chinese = matches!(e.kind, "zh" | "short" | "partial" | "correct");
                let width = if e.kind == "zh" { prev.len() } else { BEAM };
                for p in prev
                    .iter()
                    .take(width)
                    .chain(saved.iter().filter(|_| rescue))
                {
                    let (state, lm) = self
                        .lm
                        .as_ref()
                        .map_or((p.state, 0.), |model| scorer.advance(model, p.state, word));
                    let kind = match e.kind {
                        "short" | "predict" | "correct" | "partial" => e.kind,
                        _ => p.row.kind,
                    };
                    let cost = p.row.cost + blend * lm + (1. - blend) * e.lex + e.penalty;
                    let mut parts = p.row.parts.clone();
                    parts.push(raw[i..e.to].into());
                    let path = Route {
                        chinese_parts: p.chinese_parts | (u64::from(chinese) << p.row.parts.len()),
                        row: Candidate {
                            text: format!("{}{}", p.row.text, e.word),
                            kind,
                            parts,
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
        preferred: Option<&String>,
    ) -> Vec<Candidate> {
        let pool = self.search(raw, context, options);
        let k = raw.to_ascii_lowercase();
        let rank = self
            .rank
            .as_ref()
            .zip(self.lm.as_ref())
            .filter(|_| raw == k && !k.bytes().any(|b| b.is_ascii_digit()));
        let mut offset = None;
        let mut rows = Vec::new();
        for mut r in pool {
            if r.row.kind == "exact"
                && let Some((weights, lm)) = rank
            {
                let pred: f64 = self
                    .features(&r, lm)
                    .iter()
                    .zip(weights)
                    .map(|(x, w)| x * w)
                    .sum();
                r.row.cost = pred + *offset.get_or_insert(r.row.cost - pred);
            }
            // A short-code edge spans the entire query. In a partial edge only
            // the final syllable can be missing its second key.
            let width = if r.row.kind == "short" { 1 } else { 2 };
            let mut start = 0;
            for (i, part) in r.row.parts.iter().enumerate() {
                let end = start + part.len();
                if r.chinese_parts & (1 << i) != 0 {
                    r.row.syllables.extend(
                        (start..end)
                            .step_by(width)
                            .map(|at| at..(at + width).min(end)),
                    );
                }
                start = end;
            }
            rows.push(r.row);
        }
        if raw == k {
            self.restore_case(&mut rows, context);
        }
        if let Some((_, lm)) = rank
            && raw.len() >= 4
            && raw.len().is_multiple_of(2)
            && let Some(first) = best_chinese(&rows, raw.len())
        {
            let unsegmented = first.parts.len() == first.syllables.len();
            rerank_chinese(lm, raw, context, &mut rows, unsegmented);
        }
        for r in &mut rows {
            if Some(&r.text) == preferred && r.kind == "exact" {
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
