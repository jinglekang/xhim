//! Reweight legal routes, comparing homophones inside each segmentation.
//! All evidence is local to one query; no user text is stored in the model.
mod technical;
pub(crate) use technical::Technical;

use super::{Candidate, Route, WORD, lexicon::LONG_WORD_KEYS, ranking};
use std::collections::HashMap;
use xhim_model::{Evidence, Language, Model, Prefix};

pub(super) struct Analysis<'a> {
    raw: &'a str,
    model: &'a Language,
    terms: &'a Technical,
    pub(super) contexts: Option<ranking::Contexts<'a>>,
    keys: Option<Evidence>,
    phonetic: Option<Vec<[f32; 60]>>,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(raw: &'a str, context: &str, engine: &'a super::Engine) -> Option<Self> {
        let model = engine.language.as_ref()?;
        let contexts = engine.rank.as_ref().and_then(|r| r.contexts(raw));
        if !(6..=64).contains(&raw.len())
            || (contexts.is_none()
                && raw.len() <= 8
                && context.ends_with(|c: char| !c.is_ascii_alphabetic()))
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
        {
            return None;
        }
        let keys = model.keys.evaluate(raw);
        Some(Self {
            raw,
            model,
            terms: &engine.lex.technical,
            contexts,
            keys,
            phonetic: model.phonetic.evaluate(raw, &model.reviewer),
        })
    }

    fn aligned(&self, text: &str) -> ([f64; 4], u64) {
        let mut scores = [0.; 4];
        let mut mask = 0u64;
        let mut pos = 0;
        let raw = self.raw.as_bytes();
        for c in text.chars() {
            if pos >= raw.len() {
                break;
            }
            let evidence = self.keys.as_ref().and_then(|k| k.position(pos));
            if c.is_ascii() {
                mask |= 1u64 << pos;
                if let Some(t) = evidence {
                    let label = if c.is_ascii_lowercase() { 1 } else { 2 };
                    let best = t[1].max(t[2]);
                    scores[1] -= f64::from(best);
                    scores[2] += f64::from((best - t[label]).min(4.));
                }
                pos += 1;
            } else {
                if let Some(t) = evidence
                    && pos + 1 < raw.len()
                {
                    let slot = self.model.reviewer.class(raw[pos], raw[pos + 1], c);
                    scores[0] += slot.map_or(8., |j| -f64::from(t[6 + j]));
                    if mask == 0
                        && let Some(p) = &self.phonetic
                    {
                        scores[3] += slot.map_or(9., |j| f64::from(p[pos / 2][j]));
                    }
                    if let Some(f) = self.keys.as_ref().and_then(|k| k.position(pos + 1)) {
                        scores[1] -= 0.5 * f64::from(t[5] + f[4]);
                    }
                }
                pos += 2;
            }
        }
        (scores, mask)
    }

    pub(super) fn prefixes(&self) -> Vec<Prefix> {
        vec![self.model.grammar.start()]
    }

    // Compare character readings inside a common segmentation first. A Latin
    // word contributes one grammar token but can consume many keys, so its
    // raw surprise cannot be compared directly with several Han characters.
    fn score<'b>(
        &self,
        pool: impl Iterator<Item = (&'b mut Candidate, [f64; 3], f64)>,
        beam: bool,
    ) {
        let mut scores = Vec::new();
        let repeats = if !beam && self.keys.is_none() {
            repeated_contexts(self.raw)
        } else {
            Vec::new()
        };
        let mut min = f64::INFINITY;
        let mut groups = HashMap::new();
        let (mut general, mut technical) = (f64::INFINITY, f64::INFINITY);
        let mut prior = (f64::INFINITY, false);
        let mut dialogue = (f64::INFINITY, None);
        for (row, [wiki, docs, chat], coverage) in pool {
            let ([character, language, case, phonetic], mask) = self.aligned(&row.text);
            let letters = f64::from(mask.count_ones());
            general = general.min(wiki.min(chat) + 1.6 * letters);
            technical = technical.min(docs + 1.6 * letters);
            let grammar = wiki.min(docs - 1.6).min(chat + 0.2) + 0.9 * letters;
            // With several identifiers the surrounding Chinese can be too
            // short for reliable phrase counts. Favor aligned key evidence.
            let key_weight = if beam || mask == 0 {
                0.14
            } else if (mask & !(mask << 1)).count_ones() > 1 {
                1.
            } else {
                0.5
            };
            let mut reading = character * key_weight + grammar * 1.05;
            // With little context a proper name can win on encyclopedic
            // counts alone. Use dialogue counts as a bounded tie-breaker.
            if !beam && mask == 0 && self.raw.len() <= 8 {
                reading += 0.1 * (chat - wiki).clamp(0., 8.);
            }
            // An English token breaks the fixed two-key alignment.
            if mask == 0 {
                reading += 0.85 * phonetic;
            }
            // In Chinese-only clauses a single technical reading can be
            // overconfident. Blend in the best non-technical alternative.
            if !beam && mask == 0 {
                reading += 0.43 * (wiki.min(chat) - docs + 1.6).clamp(0., 14.);
                // Technical prose also contains everyday sentences. When it
                // wins, keep a weak dialogue check on long Chinese readings
                // even if the encyclopedia is the stronger fallback.
                if self.raw.len() > 8 && docs - 1.6 < wiki.min(chat) {
                    reading += 0.3 * (chat - wiki).clamp(0., 4.);
                }
            }
            let mut boundary = language * 0.60 + case * 0.28;
            // Use the whole utterance to check a short-context preference.
            // Phonetic costs sum the log gaps to the best character per
            // syllable. A small total means the entire reading is plausible.
            if !beam && mask == 0 && self.raw.len() > 8 && self.phonetic.is_some() {
                let confident =
                    coverage > 0. || phonetic <= 1. && conversational([wiki, docs, chat]);
                if confident {
                    boundary -= 6.;
                }
                if row.cost < prior.0 {
                    prior = (row.cost, confident);
                }
                // Compare whole utterances before trusting a conversational
                // reading that is plausible but not the phonetic favorite.
                let cost = chat + 0.5 * phonetic;
                if cost < dialogue.0 {
                    let supported =
                        !confident && phonetic <= 5. && chat + 4. < wiki.min(docs - 1.6);
                    dialogue = (cost, supported.then_some(scores.len()));
                }
            }
            if mask != 0 {
                boundary += split_disagreement(&repeats, mask);
                boundary += self.terms.penalty(
                    &row.text,
                    wiki.min(chat) - docs,
                    &self.model.grammar,
                    (!beam).then_some(language),
                );
            }
            let best = groups.entry(mask).or_insert(f64::INFINITY);
            *best = best.min(reading);
            min = min.min(reading);
            scores.push((row, reading, boundary, mask, coverage));
        }

        // A confident short-context winner needs no further correction.
        if !prior.1
            && let Some(index) = dialogue.1
        {
            scores[index].2 -= 12.;
        }
        let (mut floor, mut previous) = (f64::INFINITY, f64::INFINITY);
        let factor = if beam { 0.31 } else { 1.75 };
        let scale = if self.raw.len() > 24 { 0.55 } else { 1. };
        // Evidence for a technical topic is shared by all competing splits,
        // including the one that would turn the identifier into Chinese.
        let signal = ((general - technical - 1.) * 0.22).clamp(0., 1.);
        for (row, reading, boundary, mask, coverage) in &mut scores {
            let best = groups[mask];
            let topic = if *mask != 0 && !beam {
                -signal * 3.2
            } else {
                0.
            };
            let split = *boundary + 0.25 * (best - min).min(24.) + topic;
            previous = previous.min(row.cost);
            // Long dictionary expressions have their own reading and cost.
            // Only the remaining characters need full homophone rescoring.
            let uncovered = 1. - *coverage;
            let homophones = factor * (*reading - best) * uncovered;
            row.cost += scale * (homophones + if beam { factor * split } else { split });
            floor = floor.min(row.cost);
        }
        // Keep literal, incomplete and personal alternatives on their original scale.
        for (row, _, _, _, _) in scores {
            row.cost -= floor - previous;
        }
    }
    pub(super) fn prune(&self, end: usize, rows: &mut Vec<Route>, prefixes: &mut Vec<Prefix>) {
        if let Some(hints) = &self.contexts {
            hints.retain(rows, end);
        }
        if rows.len() < 2 {
            for r in rows {
                r.search_cost = r.row.cost;
            }
            return;
        }
        let best = rows
            .iter()
            .map(|r| r.row.cost)
            .fold(f64::INFINITY, f64::min);
        rows.retain(|r| r.row.cost <= best + 23.);
        const MAX: usize = 192;
        if rows.len() > MAX {
            rows.select_nth_unstable_by(MAX, |a, b| a.row.cost.total_cmp(&b.row.cost));
            rows.truncate(MAX);
        }
        for r in &mut *rows {
            r.search_cost = r.row.cost;
        }
        self.score(
            rows.iter_mut().filter(|r| eligible(&r.row)).map(|r| {
                let (state, score) = self.model.grammar.extend(prefixes[r.prefix], &r.row.text);
                r.prefix = prefixes.len();
                prefixes.push(state);
                // A complete long edge must survive beam pruning even when
                // its rare characters are outside the phonetic vocabulary.
                let whole =
                    end >= LONG_WORD_KEYS && r.ends.is_power_of_two() && r.ends == r.chinese_ends;
                (&mut r.row, score, f64::from(whole))
            }),
            true,
        );
        if let Some(hints) = &self.contexts {
            hints.retain_stem(rows, end);
        }
    }

    pub(super) fn rerank(
        &self,
        rows: &mut Vec<Candidate>,
        lm: &Model,
        lex: &super::Lexicon,
        ranker: &ranking::Ranker,
    ) {
        if !ranker.keep_short_particle(self.raw, rows) {
            self.rank_splits(rows, lm, lex);
            self.collocations(rows, lm);
        }
        if let Some(hints) = &self.contexts {
            hints.adjust(ranker, lm, &self.model.grammar, rows);
        }
    }

    fn rank_splits(&self, rows: &mut Vec<Candidate>, lm: &Model, lex: &super::Lexicon) {
        let Some(first) = best_index(rows) else {
            return;
        };
        let top = &rows[first];
        // The short-word scorer already handles dictionary entries and
        // close three-syllable phrases, and two-word ambiguities with
        // an identical segmentation and a short-context score for both.
        if top.kind == "exact"
            && self.raw.len() <= 8
            && (top.parts.len() == 1
                || top.syllables.len() == 4
                    && top.parts.len() == 2
                    && top.parts.iter().all(|p| p.len() == 4)
                    && rows.iter().any(|r| {
                        r.text != top.text && r.parts == top.parts && r.cost < top.cost + 1.2
                    })
                || self.raw.len() == 6
                    && rows.iter().filter(|r| r.cost < top.cost + 1.2).count() >= 3)
        {
            return;
        }
        let fixed = lex.has_pinned_term(&top.text);
        let pair = top.parts.iter().rev().take(2).all(|p| p.len() == 2)
            && self.raw.len() >= 8
            && top.syllables.len() * 2 == self.raw.len()
            && ranking::pair_evidence(lm, self.raw, &top.text).is_some();
        let original = top.cost;
        let complete = rows.iter_mut().filter(|r| eligible(r)).map(|r| {
            let g = self.model.grammar.score(&r.text, true);
            let n = self.raw.len();
            let coverage = if n >= LONG_WORD_KEYS && r.syllables.len() * 2 == n {
                let covered = r
                    .parts
                    .iter()
                    .filter(|p| p.len() >= LONG_WORD_KEYS)
                    .map(String::len)
                    .sum::<usize>();
                covered as f64 / n as f64
            } else {
                0.
            };
            (r, g, coverage)
        });
        self.score(complete, false);
        // A short acronym competes with an equally valid syllable path.
        // Credit it once per route and respect established product spellings.
        for row in rows
            .iter_mut()
            .filter(|r| eligible(r) && r.syllables.len() * 2 < self.raw.len())
        {
            if WORD.find_iter(&row.text).any(|m| {
                let word = m.as_str();
                (2..=5).contains(&word.len())
                    && word.bytes().all(|b| b.is_ascii_uppercase())
                    && lex
                        .en
                        .get(&word.to_ascii_lowercase())
                        .is_none_or(|(name, _)| name == word)
            }) {
                row.cost -= 3.;
            }
        }
        self.compare(rows);
        let chinese = (self.keys.is_none()
            && rows[first].kind == "exact"
            && rows[first].syllables.len() * 2 == self.raw.len())
        .then(|| word_boundaries(&rows[first]));
        reinforce_words(lm, self.raw, rows, chinese);

        // A repeated opening word followed by several independent units is
        // common in requests. Keep the original winner when only this word
        // changed, without promoting repetitions over a strong compound.
        if let Some(leader) = best_index(rows)
            && first != leader
            && rows[first].syllables.len() * 2 == self.raw.len()
            && replaces_repeated_word(&rows[first], &rows[leader])
        {
            rows[first].cost = rows[leader].cost - 0.25;
        }

        if rows[first].kind == "exact" {
            for i in 0..rows.len() {
                let top = &rows[first];
                let other = &rows[i];
                if other.cost >= top.cost {
                    continue;
                }
                let changed_split = top.syllables != other.syllables;
                let split_word =
                    top.parts.len() < other.parts.len() || top.text.starts_with(stem(&other.text));
                let protected = (changed_split && fixed && self.raw.len() <= 8)
                    || (!changed_split
                        && pair
                        && ranking::pair_evidence(lm, self.raw, &other.text).is_none())
                    || (split_word && ranking::breaks_word(lm, self.raw, top, other));
                if protected {
                    rows[i].cost = top.cost + 0.25;
                }
            }
            // Word protection can disqualify the new best reading. Keep the
            // exact group anchored against completions that never competed.
            let min = rows
                .iter()
                .filter(|r| eligible(r))
                .map(|r| r.cost)
                .fold(f64::INFINITY, f64::min);
            if eligible(&rows[first]) && min > original {
                for row in rows.iter_mut().filter(|r| eligible(r)) {
                    row.cost -= min - original;
                }
            }
            if fixed && self.raw.len() <= 8 {
                rows[first].cost = rows[first].cost.min(original);
            }
        }
        if !fixed
            || WORD
                .find_iter(&rows[first].text)
                .all(|m| m.as_str().bytes().all(|b| b.is_ascii_uppercase()))
        {
            let Some(i) = best_index(rows) else { return };
            let best = &rows[i];
            if best.syllables.len() * 2 < self.raw.len() && best.kind == "exact" {
                let scores = self.model.grammar.score(&best.text, true);
                self.check_suffix(rows, i, lex, scores);
                self.terms.restore(rows, i, lex, scores);
            }
        }
    }

    // A technical topic may come entirely from the Chinese prefix. Compare
    // readings of the same suffix without rewriting anything to its left.
    fn check_suffix(
        &self,
        rows: &mut [Candidate],
        i: usize,
        lex: &super::Lexicon,
        english: [f64; 3],
    ) {
        let top = &rows[i];
        let prefix = top.text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let key = &self.raw[top.syllables.len() * 2..];
        if self.keys.is_none()
            || key.is_empty()
            || !key.len().is_multiple_of(2)
            || !top.text[prefix.len()..].eq_ignore_ascii_case(key)
            || lex.pinned.contains(key)
        {
            return;
        }
        let han = rows.iter().enumerate().filter(|(_, r)| {
            r.kind == "exact"
                && r.syllables.len() * 2 == self.raw.len()
                && r.text.starts_with(prefix)
        });
        if key.len() == 2 {
            let Some((ch, prior)) = lex.syllable_prior(key, prefix) else {
                return;
            };
            if self.model.grammar.collocation(prefix, key, "") > 0. {
                return;
            }
            let Some((j, other)) = han
                .filter(|(_, r)| &r.text[prefix.len()..] == ch)
                .min_by(|a, b| a.1.cost.total_cmp(&b.1.cost))
            else {
                return;
            };
            let keys = self.aligned(&top.text).0[1] - self.aligned(&other.text).0[1];
            let chinese = self.model.grammar.score(&other.text, true);
            if prior + keys > 0. && english.iter().zip(chinese).all(|(&a, b)| a > b) {
                let margin = (english.iter().sum::<f64>() - chinese.iter().sum::<f64>()) / 3.;
                rows[j].cost = (other.cost - margin - prior).max(top.cost - 1.);
            }
        } else if !lex.en.contains_key(key)
            && !self.terms.terms.contains_key(key)
            && top.parts.last().is_some_and(|last| last.len() < key.len())
            && self.phonetic.is_some()
        {
            // Multiple English fragments collapse into one unknown grammar
            // token. Trust a full reading only when both character models
            // agree and the suffix starts with a known two-syllable word.
            let words = lex.chinese_edges(&key[..4]);
            if let Some((j, _)) = han
                .filter(|(_, r)| {
                    let suffix = &r.text[prefix.len()..];
                    if !words.iter().any(|(word, _)| suffix.starts_with(word)) {
                        return false;
                    }
                    let ([chars, _, _, syllables], _) = self.aligned(&r.text);
                    chars <= 1. && syllables <= 1.
                })
                .min_by(|a, b| a.1.cost.total_cmp(&b.1.cost))
            {
                rows[j].cost = top.cost - 1.;
            }
        }
    }

    // Resolve close Chinese readings inside the winning split. Anchor its
    // best cost so that a Latin or mixed split cannot gain or lose first place.
    fn collocations(&self, rows: &mut [Candidate], lm: &Model) {
        if self.phonetic.is_none() || self.keys.is_none() {
            return;
        }
        let Some(first) = best_index(rows) else {
            return;
        };
        let chinese = |r: &Candidate| r.kind == "exact" && r.syllables.len() * 2 == self.raw.len();
        if !chinese(&rows[first]) {
            return;
        }
        const LIMIT: usize = 5;
        let floor = rows[first].cost;
        let mut close: Vec<_> = rows
            .iter_mut()
            .filter(|r| r.cost <= floor + 6. && chinese(r))
            .collect();
        if close.len() < 2 {
            return;
        }
        close.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        close.truncate(LIMIT);
        // A rare name can lose to much more common words. Trust the
        // encyclopedia only when the entire group fits that domain.
        let mut evidence = [[0.; 3]; LIMIT];
        let mut encyclopedia = f64::INFINITY;
        let mut other = f64::INFINITY;
        for (row, score) in close.iter().zip(&mut evidence) {
            *score = self.model.grammar.score(&row.text, true);
            let [w, d, c] = *score;
            encyclopedia = encyclopedia.min(w);
            other = other.min(c.min(d - 1.6));
        }
        let encyclopedic = encyclopedia + 6. <= other;
        let mut best = floor;
        for i in 1..close.len() {
            let gap = evidence[i][0] - evidence[0][0];
            if encyclopedic && gap.abs() >= 1. {
                close[i].cost += 0.5 * gap.clamp(-6., 6.);
            }
            // A weak phonetic reading needs support from at least one
            // domain before a local word can overturn the full sentence.
            let phonetic = self.aligned(&close[i].text).0[3];
            let supported = evidence[i].into_iter().zip(evidence[0]).any(|(a, b)| a < b);
            if phonetic <= 1. || phonetic <= 5. && supported {
                close[i].cost -= self.phrase_gain(lm, &close[0].text, &close[i].text);
            }
            best = best.min(close[i].cost);
        }
        for row in close {
            row.cost += floor - best;
        }
    }

    // Three- and four-syllable spans can straddle dictionary boundaries.
    // Compare changed windows only and cap credit for overlapping phrases.
    fn phrase_gain(&self, lm: &Model, first: &str, other: &str) -> f64 {
        let mut gain = 0.;
        for n in [3, 4] {
            for end in n..=self.raw.len() / 2 {
                let bytes = 3 * (end - n)..3 * end;
                if let (Some(a), Some(b)) = (first.get(bytes.clone()), other.get(bytes))
                    && a != b
                {
                    let code = &self.raw[2 * (end - n)..2 * end];
                    let score =
                        |word| (lm.word_score(code, word).unwrap_or_default() - 4.).clamp(0., 4.);
                    gain += score(b) - score(a);
                }
            }
        }
        gain.clamp(-4., 4.)
    }

    fn compare(&self, rows: &mut [Candidate]) {
        if self.raw.len() > 32 {
            return;
        }
        let mut list: Vec<_> = rows.iter_mut().filter(|r| eligible(r)).collect();
        list.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        if list.len() < 2 {
            return;
        }
        let top = list[0].syllables.clone();
        let cost = list[0].cost;
        list.retain(|r| r.cost < cost + 9. && r.syllables == top);
        list.truncate(5);
        if list.len() < 2 {
            return;
        }
        let code = top
            .iter()
            .map(|range| &self.raw[range.clone()])
            .collect::<String>();
        let mut tokens = [[0; 12]; 5];
        let mut groups = vec![];
        for (row, x) in list.iter().zip(&mut tokens) {
            let n = self.model.grammar.tokens(&row.text, x);
            groups.push(&x[..n]);
        }
        let g = self.model.grammar.score(&list[0].text, true);
        let factor = if list[0].text.chars().any(|c| c.is_ascii_alphabetic()) {
            1.0
        } else if self.raw.len() <= 8 {
            0.5
        } else if g[0] + 1. < (g[1] - 1.6).min(g[2] + 0.2) {
            0.8
        } else if conversational(g) {
            // The reviewer is a tie-breaker when the full phonetic reading
            // and dialogue counts have already influenced this group.
            0.10
        } else {
            1.3
        };
        let mut costs = vec![0.; list.len()];
        self.model.reviewer.compare(&code, &groups, &mut costs);
        for (r, v) in list.iter_mut().zip(costs) {
            r.cost += factor * v.clamp(-6., 3.5);
        }
        let diff = list.iter().map(|r| r.cost).fold(f64::INFINITY, f64::min) - cost;
        for r in list {
            r.cost -= diff;
        }
    }
}

// Beyond the key encoder's window, identical local context can resolve
// ambiguous language boundaries. Keep one bit per matching key position.
fn repeated_contexts(raw: &str) -> Vec<u64> {
    let mut starts = HashMap::<_, u64>::new();
    for (i, keys) in raw.as_bytes().windows(6).enumerate() {
        *starts.entry(keys).or_default() |= 1 << i;
    }
    starts
        .into_values()
        .filter(|s| s.count_ones() >= 3)
        .collect()
}

// A lone switch in either direction is weaker than consistent usage.
// Use only the strongest conflict, since adjacent contexts overlap.
fn split_disagreement(repeats: &[u64], latin: u64) -> f64 {
    let mut votes = 0;
    for &starts in repeats {
        let total = starts.count_ones();
        for offset in 0..6 {
            let n = ((latin >> offset) & starts).count_ones();
            if n.min(total - n) == 1 {
                votes = votes.max(total - 1);
            }
        }
    }
    4. * f64::from(votes.min(8))
}

fn conversational([wiki, docs, chat]: [f64; 3]) -> bool {
    chat + 2. < wiki.min(docs - 1.6)
}

fn replaces_repeated_word(original: &Candidate, other: &Candidate) -> bool {
    if original.kind != "exact"
        || other.kind != "exact"
        || original.parts.len() < 3
        || original.parts[0].len() != 4
        || original.syllables != other.syllables
    {
        return false;
    }
    let mut chars = original.text.chars();
    chars.next() == chars.next() && chars.eq(other.text.chars().skip(2))
}

fn eligible(r: &Candidate) -> bool {
    r.kind == "exact" && !r.text.is_ascii()
}

fn best_index(rows: &[Candidate]) -> Option<usize> {
    rows.iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a.cost.total_cmp(&b.cost))
        .map(|(i, _)| i)
}

fn stem(text: &str) -> &str {
    text.char_indices()
        .next_back()
        .map_or("", |(index, _)| &text[..index])
}

// As in Route::ends, bit i records a word ending after key i.
fn word_boundaries(row: &Candidate) -> u64 {
    let mut end = 0;
    let mut boundaries = 0;
    for part in &row.parts {
        end += part.len();
        boundaries |= 1u64 << (end - 1);
    }
    boundaries
}

fn reinforce_words(lm: &Model, raw: &str, rows: &mut [Candidate], chinese: Option<u64>) {
    for row in rows
        .iter_mut()
        .filter(|r| r.kind == "exact" && r.syllables.len() > 2)
    {
        // Without key-level evidence, a Latin split inside an existing
        // Chinese word must not multiply the reward for surrounding words.
        // A different segmentation can still support a genuine identifier.
        let mixed = row.syllables.len() * 2 != raw.len()
            && !chinese.is_some_and(|original| {
                let split = word_boundaries(row);
                split != original && split & original == original
            });
        for (i, s) in row.syllables.windows(2).enumerate() {
            let start = s[0].start;
            let end = s[1].end;
            if end - start != 4 {
                continue;
            }
            // A Han syllable adds one UTF-8 byte relative to the raw keys.
            let Some(word) = row.text.get(start + i..end + i + 2) else {
                continue;
            };
            if let Some(value) = lm.word_score(&raw[start..end], word) {
                row.cost -= if mixed {
                    0.3 * (value - 4.).clamp(0., 6.)
                } else {
                    0.25 * (value - 4.).clamp(0., 2.)
                };
            }
        }
    }
}

pub(super) fn clause(window: &str) -> &str {
    window
        .rsplit(|c: char| !matches!(c, '一'..='鿿' | ' ' | '\t') && !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .trim_start()
}

// Use immediate context to distinguish homophones. Across punctuation a
// recent explicit mention is weak evidence; it is not a syntactic prefix.
pub(super) fn continue_clause(
    model: &Language,
    raw: &str,
    window: &str,
    context: &str,
    rows: &mut [Candidate],
) {
    if window.is_empty()
        || !matches!(raw.len(), 4 | 6 | 8)
        || !raw.bytes().all(|b| b.is_ascii_lowercase())
    {
        return;
    }
    let Some(top) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
        return;
    };
    if top.kind != "exact" || top.syllables.len() * 2 != raw.len() {
        return;
    }
    let ceiling = top.cost + 6.;
    let history = &window[..window.len() - context.len()];
    let start = context.char_indices().rev().nth(3).map_or(0, |(i, _)| i);
    let previous = context[start..].trim();
    let mut scored = Vec::new();
    for row in rows {
        if row.kind != "exact" || row.syllables.len() * 2 != raw.len() || row.cost > ceiling {
            continue;
        }
        let repeat = if history.contains(&row.text) {
            if context.is_empty() { 5.8 } else { 0.8 }
        } else {
            0.
        };
        let cost = if previous.is_empty() {
            0.
        } else {
            let sentence = format!("{previous}{}", row.text);
            let joined = model
                .grammar
                .score(&sentence, true)
                .into_iter()
                .fold(f64::INFINITY, f64::min);
            let alone = model
                .grammar
                .score(&row.text, true)
                .into_iter()
                .fold(f64::INFINITY, f64::min);
            joined - 0.75 * alone
        };
        scored.push((row, cost, repeat));
    }
    let base = scored
        .iter()
        .map(|(_, v, _)| *v)
        .fold(f64::INFINITY, f64::min);
    for (row, v, repeat) in scored {
        row.cost += 0.36 * (v - base).min(6.) - repeat;
    }
}

#[test]
fn phonetic_costs_use_following_syllables_only_on_complete_input() {
    let engine = crate::Engine::load("../../model").unwrap();
    let language = engine.language.unwrap();
    let evaluate = |keys| language.phonetic.evaluate(keys, &language.reviewer);
    for invalid in [
        "",
        "uiui",
        "uiuib",
        "ui12ba",
        "ui你a",
        "uiuiuiuiuiuiuiuiuiuiuiuiui",
    ] {
        assert!(evaluate(invalid).is_none());
    }
    let original = evaluate("uiuiba").unwrap();
    let changed = evaluate("uiuiqq").unwrap();
    assert_eq!(original.len(), 3);
    assert_ne!(original[0], changed[0]);
    for row in original {
        assert!(row.contains(&0.));
        assert!(row.iter().all(|c| (0.0..=9.0).contains(c)));
    }
    assert_eq!(evaluate(&"ui".repeat(12)).unwrap().len(), 12);
}

#[test]
fn repeated_keys_only_penalize_a_single_language_switch() {
    let groups = repeated_contexts(&"abcdefgh".repeat(8));
    let same = 0x0303_0303_0303_0303;
    assert_eq!(split_disagreement(&groups, same), 0.);
    assert_eq!(split_disagreement(&groups, 0), 0.);
    assert_eq!(split_disagreement(&groups, u64::MAX), 0.);
    let exception = same ^ (1 << 32);
    assert!(split_disagreement(&groups, exception) > 0.);
    assert_eq!(
        split_disagreement(&groups, exception),
        split_disagreement(&groups, !exception)
    );
    assert_eq!(split_disagreement(&groups, exception ^ (1 << 24)), 0.);
    assert!(repeated_contexts("abcdefabcdef").is_empty());
}
