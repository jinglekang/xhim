//! Offline decoding for XHIM. Share an Engine, keep one Session per input context.
mod compose;
pub mod diagnostics;
mod frequency;
mod language;
mod lexicon;
use language::Analysis;
#[cfg(feature = "lexicon-build")]
pub use lexicon::compile_lexicon;
mod ranking;
mod sentence;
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
    collections::HashSet,
    fs,
    path::Path,
    sync::{Arc, LazyLock},
};
use xhim_model::{Model, Scorer, State, Transformer, TransformerSession};

type SentenceSession = TransformerSession<Arc<Transformer>>;

pub struct Engine {
    lex: Lexicon,
    lm: Option<Model>,
    rank: Option<Ranker>,
    language: Option<xhim_model::Language>,
    sentence: Option<sentence::Sentence>,
    pub fingerprint: String,
}

/// Load only the files used by this stage. Ranker training starts with Neural.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dictionary,
    Neural,
    /// Search-only for collecting candidates before fitting the Transformer.
    Retrieval,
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

/// One pass over a standalone code, without personal data. The intermediate
/// lists are sorted by cost and contain only the best path per exact spelling.
#[derive(Default)]
pub struct QueryStages {
    /// Search results before restoring case and adding spelling alternatives.
    pub shortlist: Vec<String>,
    /// Immediately before and after whole-clause rescoring.
    pub before: Vec<Candidate>,
    pub after: Vec<Candidate>,
    /// Final ranking before truncation, literal fallback and extra singletons.
    pub finalists: Vec<Candidate>,
    /// Same result as Engine::query.
    pub output: Vec<Candidate>,
}

#[derive(Default)]
struct LiveInput<'a> {
    preferences: Option<&'a frequency::Preferences>,
    pins: Option<&'a words::Dictionary>,
    sentence: Option<&'a mut Option<SentenceSession>>,
}

enum Stage<'a> {
    Search(&'a [Route]),
    Before(&'a [Candidate]),
    After(&'a [Candidate]),
    Finalists(&'a [Candidate]),
}

#[derive(Clone)]
struct Route {
    search_cost: f64,
    prefix: usize,
    row: Candidate,
    // Bit i closes a segment after key i. Only surviving routes need
    // allocated strings for their segments. A query has at most 64 keys.
    ends: u64,
    chinese_ends: u64,
    state: State,
    lm: f64,
    lex: f64,
}

impl Route {
    fn segment(&mut self, raw: &str) {
        // A short-code edge spans the entire query. In a partial edge only
        // the final syllable can be missing its second key.
        let width = if self.row.kind == "short" { 1 } else { 2 };
        let mut start = 0;
        self.row.parts.reserve(self.ends.count_ones() as usize);
        while self.ends != 0 {
            let last = self.ends.trailing_zeros();
            let end = last as usize + 1;
            self.row.parts.push(raw[start..end].into());
            if self.chinese_ends & (1 << last) != 0 {
                self.row.syllables.extend(
                    (start..end)
                        .step_by(width)
                        .map(|at| at..(at + width).min(end)),
                );
            }
            self.ends &= self.ends - 1;
            start = end;
        }
    }
}

const BEAM: usize = 8;
pub const SENTENCE_BEAM: usize = 32;
const MAX_PREFIX_GAP: f64 = 10.;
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

    fn literal_tail(&self, n: usize, word: &str) -> Option<Self> {
        let tail = self.parts.last()?;
        if self.kind != "partial"
            || self.syllables.len() * 2 != n + 1
            || !self
                .syllables
                .iter()
                .enumerate()
                .all(|(i, r)| r.start == 2 * i)
            || tail.len() >= n
            || tail.len().is_multiple_of(2)
            || !tail.eq_ignore_ascii_case(word)
        {
            return None;
        }
        let count = (n - tail.len()) / 2;
        let prefix = self.text.get(..count * 3)?;
        let mut row = self.clone();
        row.text = format!("{prefix}{word}");
        // This isolated fallback came from an unfinished final syllable.
        // It can be committed verbatim but is not a complete learned reading.
        row.kind = if tail.len() == 1 { "literal" } else { "exact" };
        row.syllables.truncate(count);
        row.cost += 1.;
        Some(row)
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
        let mut language = None;
        let mut sentence = None;
        let lm = if mode == Mode::Dictionary {
            None
        } else {
            let data = read("lm.int8.safetensors")?;
            if mode == Mode::Ranked {
                let (model, fusion) =
                    Transformer::deployed(&data).context("无法加载整句 Transformer")?;
                sentence = Some(sentence::Sentence {
                    model: Arc::new(model),
                    fusion,
                });
            }
            if matches!(mode, Mode::Ranked | Mode::Retrieval) {
                language = Some(xhim_model::Language::read(&data)?);
            }
            Some(Model::read(&data)?)
        };
        let lex = Lexicon::read(&read("lexicon.bin")?).context("lexicon.bin 无效")?;
        let rank = if matches!(mode, Mode::Ranked | Mode::Retrieval) {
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
            language,
            sentence,
            fingerprint,
        })
    }
    // The column order is shared with training/recall/rank.py. Extract before case restoration.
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
            if self.lex.spelling(&key).is_none() {
                f[9] += 1.;
            }
        }
        f
    }

    /// Exact paths before re-ranking, spelling variants, personalization and raw fallback.
    pub fn training_candidates(&self, keys: &str) -> Result<Vec<(String, Features)>> {
        let lm = self.lm.as_ref().context("训练排序器需要语言模型")?;
        ensure!(is_code(keys), "排序器样本必须为 1–64 个字母或数字");
        let routes = self.search(keys, "", QueryOptions::default(), None, None, &[]);
        Ok(routes
            .into_iter()
            .filter(|p| p.row.kind == "exact")
            .map(|p| {
                let features = self.features(&p, lm);
                (p.row.text, features)
            })
            .collect())
    }

    /// A single exact Chinese edge, before beam search or character composition.
    pub fn has_direct_word(&self, keys: &str, goal: &str) -> bool {
        self.lex.chinese_edges(keys).any(|(word, _)| word == goal)
    }

    /// Check whether a default standalone query kept a spelling before reranking.
    /// For evaluation only. The raw fallback is appended after search.
    pub fn in_shortlist(&self, keys: &str, goal: &str, options: QueryOptions) -> bool {
        is_code(keys)
            && self
                .search(
                    keys,
                    "",
                    options,
                    None,
                    Analysis::new(keys, "", self).as_ref(),
                    &[],
                )
                .iter()
                .any(|p| p.row.text.eq_ignore_ascii_case(goal))
    }

    fn allow_names(&self, raw: &str) -> bool {
        raw.len() >= 6 && self.rank.is_some() && raw.bytes().all(|b| b.is_ascii_alphabetic())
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
        let names = self.allow_names(keys);
        let mut positions = vec![HashSet::new(); k.len() + 1];
        positions[0].insert(0);
        for i in 0..k.len() {
            let current = std::mem::take(&mut positions[i]);
            if current.is_empty() {
                continue;
            }
            let mut edges = self
                .lex
                .edges(keys, &k, i, true, false, self.language.is_some());
            if names {
                self.lex.add_names(keys, &k, i, &mut edges);
            }
            for edge in edges {
                let word = edge.word.to_ascii_lowercase();
                for &pos in &current {
                    if edge.kind == "name"
                        && !target[..pos].chars().all(|c| ('一'..='鿿').contains(&c))
                    {
                        continue;
                    }
                    if target[pos..].starts_with(&word) {
                        positions[edge.to].insert(pos + word.len());
                    }
                }
            }
        }
        positions[k.len()].contains(&target.len())
    }

    // Two known terms connected by a short Chinese phrase support each
    // other. A two-letter suffix also covers a full Chinese syllable:
    // allow a one-character link (React写UI), but not Git提交时 → Git提交UI.
    fn term_bonus(&self, route: &Route, features: &Features) -> f64 {
        if route.chinese_ends == 0 {
            return 0.;
        }
        let [_, _, _, english, _, two_letters, terms, ..] = *features;
        let text = &route.row.text;
        if english == 1. && two_letters == 1. && route.chinese_ends.count_ones() >= 2 {
            return text
                .get(text.len() - 2..)
                .and_then(|word| self.lex.acronym_bonus.get(word))
                .copied()
                .unwrap_or_default();
        }
        if terms < 2. {
            return 0.;
        }
        let mut previous = None;
        for term in WORD.find_iter(text) {
            if !self
                .lex
                .pinned
                .contains(&term.as_str().to_ascii_lowercase())
            {
                previous = None;
                continue;
            }
            if let Some(end) = previous {
                let bridge = &text[end..term.start()];
                let max = if term.len() == 2 { 1 } else { 3 };
                if (1..=max).contains(&bridge.chars().count()) {
                    return 8.;
                }
            }
            previous = Some(term.end());
        }
        0.
    }

    // A single literal edge can undercut a whole sentence containing
    // numbers. Prefer the complete reading only with a multi-syllable
    // Chinese word, and leave identifiers such as user123 intact.
    fn rank_numbers(&self, raw: &str, rows: &mut [Candidate]) {
        if raw
            .split(|c: char| c.is_ascii_digit())
            .all(|s| s.is_empty() || self.lex.en.contains_key(s))
        {
            return;
        }
        let Some(best) = rows
            .iter()
            .filter(|r| r.kind == "exact" && r.text != raw)
            .min_by(|a, b| a.cost.total_cmp(&b.cost))
        else {
            return;
        };
        let mut start = 0;
        let has_word = best.parts.iter().any(|part| {
            let chinese = part.len() >= 4 && best.syllables.iter().any(|r| r.start == start);
            start += part.len();
            chinese
        });
        if has_word {
            let floor = best.cost + 1.;
            // Numbers occupy one grammar token per run. Resolve close Han
            // readings without scoring product names or literal identifiers.
            let numeric = |r: &Candidate| {
                r.kind == "exact" && !r.text.bytes().any(|b| b.is_ascii_alphabetic())
            };
            if let Some(language) = &self.language
                && raw.len() <= 64
                && numeric(best)
            {
                let score = |s: &str| {
                    let [wiki, docs, chat] = language.grammar.score(s, true);
                    wiki.min(docs).min(chat)
                };
                let prior = score(&best.text);
                for row in rows
                    .iter_mut()
                    .filter(|r| r.cost < floor + 1. && numeric(r))
                {
                    row.cost -= 0.25 * (prior - score(&row.text)).clamp(0., 8.);
                }
            }
            for row in rows.iter_mut().filter(|r| r.text == raw) {
                row.cost = row.cost.max(floor);
            }
        }
    }

    // Secondary spellings that split a known word or fall below a 10:1 corpus
    // ratio are kept selectable after reranking instead of competing inside
    // the self-normalized causal scorer, where rare case tokens can drift.
    fn rare_case_variant(&self, primary: &Candidate, row: &Candidate) -> bool {
        if row.parts.len() > primary.parts.len() {
            return true;
        }
        let mut differed = false;
        for (p, r) in WORD.find_iter(&primary.text).zip(WORD.find_iter(&row.text)) {
            let (pw, rw) = (p.as_str(), r.as_str());
            if pw == rw {
                continue;
            }
            differed = true;
            let key = pw.to_ascii_lowercase();
            let Some(entry) = self.lex.spelling(&key) else {
                return false;
            };
            let count = |w: &str| {
                if entry.0 == w {
                    Some(entry.1)
                } else {
                    self.lex
                        .variants
                        .get(&key)
                        .and_then(|list| list.iter().find(|(text, _)| text == w).map(|(_, c)| *c))
                }
            };
            let (Some(pc), Some(rc)) = (count(pw), count(rw)) else {
                return false;
            };
            if pc < rc * 10. {
                return false;
            }
        }
        differed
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
                let Some(entry) = self.lex.spelling(&key) else {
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
                let entry = self.lex.spelling(&key).unwrap();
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

    // For mixed-case names assembled from small pieces, prefer title case
    // over accidental runs of capitals. Keep recognizable compounds intact.
    fn fragmented_name(&self, word: &str, key: &str) -> bool {
        word.starts_with(|c: char| c.is_ascii_uppercase())
            && word.bytes().any(|c| c.is_ascii_lowercase())
            && word
                .as_bytes()
                .windows(2)
                .any(|s| s.iter().all(u8::is_ascii_uppercase))
            && !(2..word.len()).any(|i| {
                word.as_bytes()[i].is_ascii_uppercase()
                    && self
                        .lex
                        .en
                        .get(&key[..i])
                        .is_some_and(|(term, _)| term == &word[..i])
                    && self.lex.en.contains_key(&key[i..])
            })
    }

    // Fusing separate English edges can invent capitalization for a name
    // we have never seen. Keep a literal spelling and a name form available
    // without letting variants compete for beam slots.
    fn spelling_alternatives(&self, rows: &mut Vec<Candidate>) {
        let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
            return;
        };
        let mut extra = Vec::new();
        self.spellings_for(first, &mut extra);
        rows.extend(extra);
    }

    fn spellings_for(&self, first: &Candidate, extra: &mut Vec<Candidate>) {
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
            let mut add = |form: &str, penalty: f64| {
                if form != word {
                    let mut row = first.clone();
                    for pos in &positions {
                        row.text.replace_range(pos.clone(), form);
                    }
                    row.cost += penalty;
                    extra.push(row);
                }
            };
            add(&key, 2.5);
            if unknown {
                let broken = self.fragmented_name(word, &key);
                let mut name = key;
                name[..1].make_ascii_uppercase();
                add(&name, if broken { -0.1 } else { 2.5 });
            }
            break;
        }
    }

    fn literal_case(&self, n: usize, best: &Candidate) -> Option<Candidate> {
        if best.syllables.len() * 2 == n || !best.text.bytes().any(|b| b.is_ascii_uppercase()) {
            return None;
        }
        let mut lower = false;
        let mut weak_case = true;
        if WORD.find_iter(&best.text).all(|term| {
            let word = term.as_str();
            let key = word.to_ascii_lowercase();
            // Other lowercase terms support a lowercase variable or an
            // attested alternate name, never a change to an established acronym.
            lower |= word == key;
            weak_case &= word == key
                || word.len() == 1
                || self.lex.alias(&key).is_some()
                    && self
                        .lex
                        .variants
                        .get(&key)
                        .is_some_and(|v| v.iter().any(|(w, _)| w == &key));
            !self.lex.pinned.contains(&key)
                && (key.len() == 1 || self.lex.variants.contains_key(&key))
        }) {
            return Some(Candidate {
                text: best.text.to_ascii_lowercase(),
                cost: best.cost + if lower && weak_case { -0.25 } else { 0.25 },
                ..best.clone()
            });
        }
        None
    }

    fn search(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
        pins: Option<&words::Dictionary>,
        analysis: Option<&Analysis>,
        completions: &[lexicon::Completion<'_>],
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
        let names = self.allow_names(raw);
        let contexts = analysis.and_then(|a| a.contexts.as_ref());
        let sentence = n >= 8 && self.rank.is_some() || contexts.is_some();
        // Keep additional splits beyond the reading model's full-weight range.
        let (beam, gap, pool) = if analysis.is_some() && n > 24 {
            (40, 12., 64)
        } else if sentence {
            (SENTENCE_BEAM, MAX_PREFIX_GAP, 32)
        } else {
            (BEAM, MAX_PREFIX_GAP, 32)
        };
        let mut grid = vec![vec![]; n + 1];
        let mut terms: Vec<Option<Route>> = vec![None; n + 1];
        let mut scorer = Scorer::default();
        grid[0].push(Route {
            prefix: 0,
            search_cost: 0.,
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
        let mut prefixes = analysis.map(Analysis::prefixes).unwrap_or_default();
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
            if let Some(a) = analysis {
                a.prune(i, &mut grid[i], &mut prefixes);
            }
            let mut prev = shortlist(std::mem::take(&mut grid[i]), beam, two_syllables && i == 2);
            if sentence && contexts.is_none() && prev.len() > BEAM {
                let ceiling = prev[0].row.cost + gap;
                prev.truncate(prev.partition_point(|p| p.row.cost <= ceiling).max(BEAM));
            }
            if analysis.is_some() {
                for r in &mut prev {
                    r.row.cost = r.search_cost;
                }
            }
            let saved = terms[i]
                .take()
                .filter(|t| !prev.iter().any(|p| p.row.text == t.row.text));
            let mut edges = self.lex.edges(
                raw,
                &k,
                i,
                options.partial,
                options.correct,
                self.language.is_some(),
            );
            // Supply missing suffixes as normal paths, or tighten an existing
            // single-character edge when a committed dictionary entry matches.
            if i == 0 {
                for hit in completions {
                    if let Some(existing) = edges
                        .iter_mut()
                        .find(|e| e.to == n && e.kind == "zh" && e.word == hit.tail)
                    {
                        existing.lex = existing.lex.min(hit.cost);
                    } else {
                        edges.push(lexicon::Edge {
                            to: n,
                            word: hit.tail.into(),
                            lex: hit.cost,
                            penalty: 0.,
                            kind: "zh",
                            base: None,
                        });
                    }
                }
            }
            if names {
                self.lex.add_names(raw, &k, i, &mut edges);
            }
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
                let boost = if e.kind == "en" && analysis.is_some() {
                    0.65 * self.lex.technical.strength(&k[i..e.to])
                } else {
                    0.
                };
                let word = e.base.as_deref().unwrap_or(&e.word);
                let keep = self.lm.is_some()
                    && e.kind == "en"
                    && e.to < n
                    && self.lex.pinned.contains(&word.to_ascii_lowercase());
                let whole = matches!(e.kind, "zh" | "personal");
                let phrase = analysis.is_some()
                    && e.kind == "zh"
                    && (e.to - i >= lexicon::LONG_WORD_KEYS
                        || (i == 0
                            && e.to == n
                            && n == 8
                            && context.is_empty()
                            && !self.lex.en.contains_key(raw)
                            && self
                                .lm
                                .as_ref()
                                .is_some_and(|m| ranking::strong_compound(m, raw, word))));
                let rescue = whole && e.word.chars().count() >= 2;
                let chinese = whole || matches!(e.kind, "short" | "partial" | "correct");
                let width = if whole { prev.len() } else { beam };
                for p in prev
                    .iter()
                    .take(width)
                    .chain(saved.iter().filter(|_| rescue))
                {
                    // Joining a supplementary acronym onto a preceding Latin
                    // fragment would fabricate a spelling absent from training.
                    if e.kind == "alias"
                        && e.word.bytes().all(|b| b.is_ascii_uppercase())
                        && p.row.text.ends_with(|c: char| c.is_ascii_alphabetic())
                    {
                        continue;
                    }
                    if e.kind == "name" && (p.chinese_ends != p.ends || p.row.kind != "exact") {
                        continue;
                    }
                    let (state, lm) = self
                        .lm
                        .as_ref()
                        .map_or((p.state, 0.), |model| scorer.advance(model, p.state, word));
                    // Keep the character history for following words. For a
                    // complete long expression or a learned name the dictionary
                    // provides an alternative to paying for each rare character.
                    let lm = if e.kind == "personal" || phrase {
                        lm.min(e.lex)
                    } else if two_syllables
                        && context.is_empty()
                        && i == 0
                        && e.to == n
                        && e.kind == "zh"
                        && e.lex <= 14.
                        && !self.lex.en.contains_key(raw)
                    {
                        xhim_model::pair_cost(state, lm, e.lex)
                    } else if e.kind == "name" {
                        // The LM sees a single unknown token for all names.
                        // Charge the spelling length beyond the fixed token cost.
                        lm + (e.lex - 8.).max(0.) * 0.85
                    } else {
                        lm
                    };
                    // Only compare adjacent single-character edges. A dictionary
                    // word, proper name or personal entry defines its own reading.
                    let lm = if e.kind == "zh"
                        && e.to - i == 2
                        && i >= 2
                        && p.row.kind == "exact"
                        && p.chinese_ends & (1 << (i - 1)) != 0
                        && (i == 2 || p.ends & (1 << (i - 3)) != 0)
                        && let Some(left) = p.row.text.chars().next_back()
                        && let Some(right) = word.chars().next()
                        && self.lex.reading_conflict(&k[i - 2..e.to], left, right)
                    {
                        lm + 10.
                    } else {
                        lm
                    };
                    let kind = match e.kind {
                        "personal" if p.row.kind == "exact" => "personal",
                        "short" | "predict" | "correct" | "partial" => e.kind,
                        _ => p.row.kind,
                    };
                    let cost = p.row.cost + blend * lm + (1. - blend) * e.lex + e.penalty - boost;
                    let end = 1 << (e.to - 1);
                    let mut text = String::with_capacity(p.row.text.len() + e.word.len());
                    text.push_str(&p.row.text);
                    text.push_str(&e.word);
                    let path = Route {
                        prefix: p.prefix,
                        search_cost: cost,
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
        if let Some(a) = analysis {
            a.prune(n, &mut grid[n], &mut prefixes);
        }
        shortlist(grid.pop().unwrap(), options.limit.max(pool), two_syllables)
    }

    fn decode(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
        live: LiveInput<'_>,
    ) -> Vec<Candidate> {
        self.decode_observed::<false>(raw, context, options, live, |_| {})
    }

    /// Training and evaluation only. Multi-clause edits do not have a single
    /// search pool. Observations must not reorder the decoder's working lists.
    pub fn query_stages(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
    ) -> Option<QueryStages> {
        if !is_code(raw) {
            return None;
        }
        let mut stages = QueryStages::default();
        stages.output = self.decode_observed::<false>(
            raw,
            &compose::context_tail("", context),
            options,
            LiveInput::default(),
            |stage| match stage {
                Stage::Search(pool) => {
                    stages.shortlist = pool.iter().map(|r| r.row.text.clone()).collect()
                }
                Stage::Before(rows) => stages.before = best(rows.to_vec(), usize::MAX, |r| r),
                Stage::After(rows) => stages.after = best(rows.to_vec(), usize::MAX, |r| r),
                Stage::Finalists(rows) => stages.finalists = rows.to_vec(),
            },
        );
        Some(stages)
    }

    /// Retrieve the pre-spelling pool before whole-clause scoring.
    pub fn before_rerank(&self, raw: &str, context: &str, limit: usize) -> Vec<Candidate> {
        assert!(
            self.rank.is_some(),
            "before_rerank requires ranked retrieval"
        );
        if limit == 0 {
            return Vec::new();
        }
        let mut rows = if is_code(raw) {
            self.decode_observed::<true>(
                raw,
                &compose::context_tail("", context),
                QueryOptions::default(),
                LiveInput::default(),
                |_| {},
            )
        } else {
            Vec::new()
        };
        if rows.is_empty() {
            add_raw(&mut rows, raw);
            return rows;
        }
        best(rows, limit, |r| r)
    }

    fn decode_observed<const STOP_BEFORE_RERANK: bool>(
        &self,
        raw: &str,
        context: &str,
        options: QueryOptions,
        live: LiveInput<'_>,
        mut observe: impl FnMut(Stage<'_>),
    ) -> Vec<Candidate> {
        let LiveInput {
            preferences,
            pins,
            sentence,
        } = live;
        let window = context;
        let context = language::clause(window);
        let analysis = Analysis::new(raw, context, self);
        let mut completions = Vec::new();
        if !context.is_empty()
            && raw.len().is_multiple_of(2)
            && raw.bytes().all(|c| c.is_ascii_lowercase())
        {
            completions = self.lex.completions(context, raw);
            if let Some(rank) = &self.rank {
                for (tail, support) in rank.continuations(context, raw) {
                    completions.push(lexicon::Completion {
                        tail,
                        cost: 14. - support,
                    });
                }
            }
        }
        let pool = self.search(raw, context, options, pins, analysis.as_ref(), &completions);
        observe(Stage::Search(&pool));
        let k = raw.to_ascii_lowercase();
        let ranked = self
            .rank
            .as_ref()
            .zip(self.lm.as_ref())
            .filter(|_| raw == k);
        // The linear ranker was trained on alphabetic queries only.
        let letters = ranked.filter(|_| !k.bytes().any(|b| b.is_ascii_digit()));
        let calibrate = raw.len() == 4
            && window.is_empty()
            && !self.lex.en.contains_key(raw)
            && letters.is_some_and(|(_, lm)| ranking::sparse_pair(lm, raw, &pool));
        let mut offset = None;
        let (mut before, mut after) = (f64::INFINITY, f64::INFINITY);
        let mut rows = Vec::new();
        let mut corrections = Vec::new();
        for mut r in pool {
            if analysis.is_some() {
                r.row.cost = r.search_cost;
            }
            if r.row.is_exact()
                && let Some((ranker, lm)) = letters
            {
                let features = self.features(&r, lm);
                let pred: f64 = features
                    .iter()
                    .zip(&ranker.weights)
                    .map(|(x, w)| x * w)
                    .sum();
                r.row.cost = pred + *offset.get_or_insert(r.row.cost - pred);
                if r.row.kind == "exact" {
                    r.row.cost -= self.term_bonus(&r, &features);
                    before = before.min(r.row.cost);
                    if calibrate && let Some(language) = &self.language {
                        r.row.cost -= ranker.pair_prior(language, &r);
                    }
                    after = after.min(r.row.cost);
                }
            }
            r.segment(raw);
            // Corrections use a different spelling. They cannot supply the
            // best reading, segmentation or context for the typed keys.
            if r.row.kind == "correct" {
                corrections.push((r.row, r.lex));
            } else {
                rows.push(r.row);
            }
        }
        if raw == k {
            self.restore_case(&mut rows, context);
        }
        if let Some((ranker, lm)) = ranked {
            if letters.is_some() {
                ranker.rerank(lm, raw, context, &mut rows, calibrate);
                self.spelling_alternatives(&mut rows);
            } else {
                self.rank_numbers(raw, &mut rows);
            }
            ranker.score_mixed_ending(raw, &mut rows);
        }
        observe(Stage::Before(&rows));
        if STOP_BEFORE_RERANK {
            return rows;
        }
        if let Some(model) = &self.sentence {
            rows = self.expand_spellings(raw, best(rows, usize::MAX, |r| r), SENTENCE_BEAM);
            // Neighbour paths were collected under a different spelling.
            // MMI saw exact-spelling lists only. Preserve the edit channel's
            // likelihood relative to the best typed path when changing scale.
            let anchor = rows.first().map(|r| r.cost);
            let adjustment = if !corrections.is_empty() && after.is_finite() {
                (after - before)
                    + ranking::correction_offset(
                        self,
                        raw,
                        &rows,
                        after,
                        calibrate,
                        corrections
                            .iter()
                            .min_by(|a, b| a.0.cost.total_cmp(&b.0.cost))
                            .filter(|(row, _)| row.cost < before)
                            .map(|(_, lex)| *lex),
                    )
            } else {
                0.
            };
            // Standalone single characters and dictionary two-character words
            // have no sentence context for the causal model to disambiguate.
            let rescore_sentence = !(window.is_empty()
                && (raw.len() <= 2
                    || (raw.len() == 4
                        && !self.lex.en.contains_key(&k)
                        && rows
                            .iter()
                            .take(4)
                            .any(|r| r.kind == "exact" && r.parts.len() == 1))));
            if rescore_sentence {
                let mut deferred = Vec::new();
                let mut deferred_cases = Vec::new();
                if rows.iter().any(|r| r.kind != "short") {
                    let mut scored: Vec<Candidate> = Vec::with_capacity(rows.len());
                    let mut folded_primary: std::collections::HashMap<String, usize> =
                        std::collections::HashMap::new();
                    for row in rows {
                        if row.kind == "short" {
                            deferred.push(row);
                            continue;
                        }
                        if raw == k
                            && row.kind == "exact"
                            && row.text.bytes().any(|b| b.is_ascii_alphabetic())
                        {
                            let folded = row.text.to_ascii_lowercase();
                            if let Some(&idx) = folded_primary.get(&folded) {
                                let primary = &scored[idx];
                                if self.rare_case_variant(primary, &row) {
                                    deferred_cases.push((
                                        folded,
                                        (row.cost - primary.cost).max(0.),
                                        row,
                                    ));
                                    continue;
                                }
                            } else {
                                folded_primary.insert(folded, scored.len());
                            }
                        }
                        scored.push(row);
                    }
                    rows = scored;
                }
                let exact_anchor = rows.first().map(|r| r.cost);
                self.sentence_order(window, &mut rows, sentence);
                let had_deferred = !deferred.is_empty() || !deferred_cases.is_empty();
                if !deferred_cases.is_empty() {
                    let mut after_cost: std::collections::HashMap<String, f64> =
                        std::collections::HashMap::new();
                    for r in rows.iter().filter(|r| {
                        r.kind == "exact" && r.text.bytes().any(|b| b.is_ascii_alphabetic())
                    }) {
                        after_cost
                            .entry(r.text.to_ascii_lowercase())
                            .and_modify(|cost| *cost = cost.min(r.cost))
                            .or_insert(r.cost);
                    }
                    for (folded, delta, mut row) in deferred_cases {
                        if let Some(&base) = after_cost.get(&folded) {
                            row.cost = base + delta * model.fusion[0];
                        }
                        rows.push(row);
                    }
                }
                if !deferred.is_empty() {
                    if let Some((top, previous)) = rows.first().zip(exact_anchor) {
                        let scale = model.fusion[0] + model.fusion[1] + model.fusion[2];
                        for row in &mut deferred {
                            let delta = row.cost - previous;
                            row.cost =
                                top.cost + delta * if delta > 0. { scale } else { model.fusion[0] };
                        }
                    }
                    rows.extend(deferred);
                }
                if had_deferred {
                    rows = best(rows, usize::MAX, |r| r);
                }
            }
            // Across punctuation within the same sentence, a recent explicit
            // mention favors repeating the same 2-4 character Chinese word.
            let history = &window[..window.len() - context.len()];
            if !history.is_empty()
                && matches!(raw.len(), 4 | 6 | 8)
                && raw == k
                && raw.bytes().all(|b| b.is_ascii_lowercase())
                && let Some(top) = rows.first()
                && top.kind == "exact"
                && top.syllables.len() * 2 == raw.len()
            {
                let scale = if rescore_sentence { 0.65 } else { 1. };
                let ceiling = top.cost + 6. * scale;
                let bonus = if context.is_empty() { 5.8 } else { 0.8 } * scale;
                let mut changed = false;
                for row in &mut rows {
                    if row.kind == "exact"
                        && row.syllables.len() * 2 == raw.len()
                        && row.cost <= ceiling
                        && history.contains(&row.text)
                    {
                        row.cost -= bonus;
                        changed = true;
                    }
                }
                if changed {
                    rows.sort_by(|a, b| a.cost.total_cmp(&b.cost));
                }
            }
            if !corrections.is_empty() {
                // Convert differences from the retrieval channel to the same
                // units as the recall feature in the fused sentence cost.
                for (mut row, _) in corrections {
                    if rescore_sentence && let Some((top, previous)) = rows.first().zip(anchor) {
                        row.cost = top.cost + (row.cost + adjustment - previous) * model.fusion[0];
                    } else {
                        row.cost += adjustment;
                    }
                    rows.push(row);
                }
                rows = best(rows, usize::MAX, |r| r);
            }
            // Evaluate the actual competition, including neighbouring keys.
            // A provisional sentence ending must never affect prefix search.
            self.review_short_clause(raw, window, &completions, &mut rows);
        } else {
            rows.extend(corrections.into_iter().map(|(row, _)| row));
        }
        observe(Stage::After(&rows));
        // Context may still change the winner. Personal selection counts
        // must see the actual competition, including neighbor spellings.
        if let Some(scores) = preferences.and_then(|p| p.frequencies.as_ref()) {
            scores.adjust(self, raw, window, &mut rows);
        }
        let preferred = preferences.and_then(|p| p.temporary.get(&k));
        for r in &mut rows {
            // A saved word is an explicit preference, even inside a longer
            // spelling. Credit the path once, regardless of repetitions.
            if r.kind == "personal" || (Some(&r.text) == preferred && r.is_exact()) {
                r.cost -= 10.;
            }
        }
        let mut rows = best(rows, usize::MAX, |p| p);
        observe(Stage::Finalists(&rows));
        rows.truncate(options.limit);
        add_raw(&mut rows, raw);
        if options.all_singles && raw.len() == 2 {
            let tail = rows.len();
            if let Some(entries) = self.lex.cn.get(&k) {
                let mut seen: HashSet<_> = rows.iter().map(|r| r.text.clone()).collect();
                for (text, _) in self.lex.words(entries) {
                    if seen.insert(text.to_owned()) {
                        rows.push(Candidate {
                            text: text.to_owned(),
                            parts: vec![raw.into()],
                            syllables: std::iter::once(0..raw.len()).collect(),
                            kind: "exact",
                            cost: 1000.,
                        });
                    }
                }
            }
            // The less common single characters are appended after the main
            // ranking pass. Keep them in this tier, ordered by preference.
            if let Some(scores) = preferences.and_then(|p| p.frequencies.as_ref()) {
                let more = &mut rows[tail..];
                scores.adjust(self, raw, window, more);
                more.sort_by(|a, b| a.cost.total_cmp(&b.cost));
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

#[test]
fn empty_retrieval_keeps_literal_keys() {
    let mut engine = Engine::load_for(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"),
        Mode::Neural,
    )
    .unwrap();
    engine.lex.en.shift_remove("q");
    let rows = engine.query(
        "q",
        "",
        QueryOptions {
            partial: false,
            ..QueryOptions::default()
        },
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "raw");
    assert_eq!(rows[0].text, "q");
    assert_eq!(rows[0].parts, ["q"]);
    assert!(rows[0].syllables.is_empty());
}

#[test]
fn truncated_search_matches_observed_before_stage() {
    let engine = Engine::load(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model")).unwrap();
    let mut saw_wide = false;
    for raw in [
        "m",
        "ma",
        "ni",
        "code",
        "AI12",
        "ysgittijn",
        "ysGitTiJn",
        "aidamoxk",
        "uiysgit",
        "yjvgma",
        "zjuibuysgd",
        "uuru",
        "qisiwola",
    ] {
        for context in ["", "我们", "TypeScript 与", "好。今天"] {
            let rows = engine
                .query_stages(raw, context, QueryOptions::default())
                .unwrap()
                .before;
            assert!(!rows.is_empty());
            saw_wide |= rows.len() > 32;
            for limit in [0, 1, 24, 32] {
                assert_eq!(
                    engine.before_rerank(raw, context, limit),
                    rows[..rows.len().min(limit)],
                    "{raw} {context} {limit}"
                );
            }
        }
    }
    assert!(saw_wide);
    let rows = engine.before_rerank("ni,ha", "", 24);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "raw");
    assert_eq!(rows[0].text, "ni,ha");
}
