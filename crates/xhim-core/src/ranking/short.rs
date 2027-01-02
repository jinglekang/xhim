//! Reconsider short utterances after merging exact and corrected spellings.
//! For a continuation use the committed character, never a guessed spelling.
use super::{CHAT_CEILING, COMMON_PAIR_COUNT, Ranker, WORD_SUPPORT, ends_in_single};
use crate::{Candidate, Engine, lexicon::Completion};
use xhim_model::{Grammar, Model};

// Negative log frequency on the same scale as the dictionary edges.
const COMMON_WORD_COST: f64 = 13.;

impl Engine {
    pub(crate) fn review_short_clause(
        &self,
        raw: &str,
        window: &str,
        completions: &[Completion<'_>],
        rows: &mut [Candidate],
    ) {
        let (Some(rank), Some(lm), Some(lang), Some(first)) =
            (&self.rank, &self.lm, &self.language, rows.first())
        else {
            return;
        };
        if !matches!(raw.len(), 2 | 4)
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
            || !matches!(first.kind, "exact" | "correct")
            || first.syllables.len() * 2 != raw.len()
        {
            return;
        }
        let mut before = window.chars();
        let choice = match (raw.len(), before.next(), before.next()) {
            (4, None, _) => {
                if self.lex.en.contains_key(raw) {
                    return;
                }
                // The best path for a dictionary word can be two single
                // characters. Check the spelling, not just the winning path.
                let direct = self
                    .lex
                    .chinese_edges(raw)
                    .find_map(|(word, cost)| (word == first.text).then_some(cost));
                let exact_pair = first.kind == "exact" && rank.particle(first, 2).is_none();
                if direct.is_some_and(|cost| cost <= COMMON_WORD_COST) {
                    if exact_pair {
                        self.review_crowded_pairs(raw, rows, lm, &lang.grammar);
                    }
                    return;
                }
                rank.spoken_pair(raw, rows, lm, &lang.grammar).or_else(|| {
                    if !exact_pair || first.parts.len() != 2 {
                        return None;
                    }
                    self.stronger_reading(raw, rows, direct, lm, &lang.grammar)
                })
            }
            (2, Some('一'..='鿿'), None) => {
                rank.continuation(window, rows, completions, &lang.grammar)
            }
            (4, Some(_), Some(_)) if !self.lex.en.contains_key(raw) => {
                rank.contextual_correction(window, rows, &lang.grammar)
            }
            _ => return,
        };
        if let Some((i, cost)) = choice
            && cost < first.cost
        {
            // Only the winner moves. Keep the former default close enough
            // for personal frequency to reverse the decision.
            rows[i].cost = cost.max(first.cost - 1.);
            rows[..=i].rotate_right(1);
        }
    }

    // Only overturn a weak split when reading, dictionary and observed
    // frequency agree. Leave well-attested defaults alone.
    fn stronger_reading(
        &self,
        raw: &str,
        rows: &[Candidate],
        direct: Option<f64>,
        lm: &Model,
        grammar: &Grammar,
    ) -> Option<(usize, f64)> {
        let first = rows.first()?;
        let reference = lm.word_score(raw, &first.text).unwrap_or_default();
        let observed = grammar.observed(&first.text);
        if reference >= 10. || observed >= COMMON_PAIR_COUNT {
            return None;
        }
        rows.iter()
            .enumerate()
            .skip(1)
            .filter(|(_, r)| r.kind == "exact" && r.cost < first.cost + 2.)
            .filter_map(|(i, r)| {
                let score = lm.word_score(raw, &r.text)?;
                if score < 10. || score < reference + 1. {
                    return None;
                }
                let (_, lex) = self.lex.chinese_edges(raw).find(|(w, _)| *w == r.text)?;
                if lex > 14.
                    || direct.is_some_and(|prior| lex >= prior - 1.)
                    || grammar.observed(&r.text) <= observed
                {
                    return None;
                }
                Some((i, r.cost - (score - reference).min(2.)))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    // With several strong homophones, a cluster of unsupported splits
    // can hide an entire word. A single competing name or phrase shouldn't
    // pay this penalty. Keep the two leading dictionary words in place.
    fn review_crowded_pairs(
        &self,
        raw: &str,
        rows: &mut [Candidate],
        lm: &Model,
        grammar: &Grammar,
    ) {
        const MARGIN: f64 = 3.;
        const MIN_SPLITS: usize = 3;
        let score = |row: &Candidate| lm.word_score(raw, &row.text).unwrap_or_default();
        if rows.len() < 2 + MIN_SPLITS + 1
            || !rows[..2].iter().all(|r| {
                r.kind == "exact" && score(r) >= WORD_SUPPORT && self.has_direct_word(raw, &r.text)
            })
        {
            return;
        }
        let mut splits = Vec::new();
        let mut changed = false;
        for i in 2..rows.len() {
            let row = &rows[i];
            let cost = row.cost;
            if row.kind == "exact"
                && row.parts.len() == 2
                && row.syllables.len() == 2
                && score(row) < 7.
                && !self.has_direct_word(raw, &row.text)
            {
                splits.push(i);
                continue;
            }
            if splits.len() < MIN_SPLITS {
                continue;
            }
            let supported = match row.kind {
                "correct" => grammar.observed(&row.text) >= COMMON_PAIR_COUNT,
                "exact" => score(row) >= WORD_SUPPORT && self.has_direct_word(raw, &row.text),
                _ => false,
            };
            if !supported {
                continue;
            }
            splits.retain(|&j| rows[j].cost + MARGIN > cost);
            if splits.len() >= MIN_SPLITS {
                for j in splits.drain(..) {
                    rows[j].cost += MARGIN;
                }
                changed = true;
            }
        }
        if changed {
            rows[2..].sort_by(|a, b| a.cost.total_cmp(&b.cost));
        }
    }
}

impl Ranker {
    fn particle(&self, row: &Candidate, syllables: usize) -> Option<f64> {
        if row.kind != "exact" || row.syllables.len() != syllables || !ends_in_single(row) {
            return None;
        }
        self.endings.get(&row.text.chars().next_back()?).copied()
    }

    // Only reconsider a close runner-up already proposed by the correction
    // channel. Both the open and complete clause must favor the correction.
    fn contextual_correction(
        &self,
        window: &str,
        rows: &[Candidate],
        grammar: &Grammar,
    ) -> Option<(usize, f64)> {
        let other = rows.get(1)?;
        if other.kind != "correct" || other.parts.len() != 1 || other.syllables.len() != 2 {
            return None;
        }
        let first = &rows[0];
        let limit = 0.5 * self.particle(first, 2)?;
        if other.cost - first.cost >= limit {
            return None;
        }
        // A four-gram sees at most three preceding characters. Do not
        // cross punctuation or use a lone character as evidence for a typo.
        let mut left = window
            .char_indices()
            .rev()
            .take_while(|(_, c)| matches!(c, '一'..='鿿'));
        let (_, last) = left.next()?;
        let (start, _) = left.next()?;
        let context = &window[left.next().map_or(start, |(i, _)| i)..];
        // A frequent noun can score well regardless of context. Compare how
        // well each reading connects across the commit, relative to the
        // reading's own frequency. Missing counts are not negative evidence.
        let support = |row: &Candidate| {
            let link = grammar.observed(&format!("{last}{}", row.text.chars().next()?));
            let pair = grammar.observed(&row.text);
            (link > 0. && pair > 0.).then(|| f64::from(link.min(pair) / pair))
        };
        let gain = (support(other)? / support(first)?).ln();
        let cost = other.cost - gain.min(limit);
        if cost >= first.cost {
            return None;
        }
        let typed = format!("{context}{}", first.text);
        let corrected = format!("{context}{}", other.text);
        for complete in [false, true] {
            let exact = grammar.score(&typed, complete);
            let other = grammar.score(&corrected, complete);
            // A single domain can strongly favor a noun even in a question.
            // Require a better best score and support from a second domain.
            let best = |scores: [f64; 3]| scores.into_iter().fold(f64::INFINITY, f64::min);
            if best(other) >= best(exact)
                || other.into_iter().zip(exact).filter(|(a, b)| a < b).count() < 2
            {
                return None;
            }
        }
        Some((1, cost))
    }

    fn spoken_pair(
        &self,
        raw: &str,
        rows: &[Candidate],
        lm: &Model,
        grammar: &Grammar,
    ) -> Option<(usize, f64)> {
        if self.particle(&rows[0], 2).is_some() {
            return None;
        }
        // The neighbouring-key winner may have a different spelling. Compare
        // reading support only against the best exact path for these keys.
        let exact = rows.iter().find(|r| r.kind == "exact")?;
        rows.iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, row)| {
                let bonus = self.particle(row, 2)?;
                let score = lm.word_score(raw, &row.text)?;
                if score < 6. {
                    return None;
                }
                if row.text != exact.text
                    && let Some(reference) = lm.word_score(raw, &exact.text)
                    && score < reference + 1.
                {
                    return None;
                }
                // Same bounded support as score_boundary, with an additional
                // requirement for an attested phrase in conversational use.
                let cost = row.cost - bonus - (score - 6.).min(2.);
                (cost < rows[0].cost
                    && grammar.observed(&row.text) > 0.
                    && grammar.score(&row.text, true)[2] < CHAT_CEILING)
                    .then_some((i, cost))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn continuation(
        &self,
        window: &str,
        rows: &[Candidate],
        completions: &[Completion<'_>],
        grammar: &Grammar,
    ) -> Option<(usize, f64)> {
        if !rows.iter().any(|r| self.particle(r, 1).is_some()) {
            return None;
        }
        let first = &rows[0];
        let current = format!("{window}{}", first.text);
        let direct = completions.iter().any(|p| p.tail == first.text);
        let particle = self.particle(first, 1).is_some();
        // Do not stack another dictionary bonus on an established reading
        // or override a well-supported conversational ending.
        if !direct
            && (!particle || grammar.score(&current, true)[2] >= CHAT_CEILING)
            && let Some(pair) = close_completion(rows, completions)
        {
            return Some(pair);
        }
        if particle {
            return None;
        }
        rows.iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, row)| {
                let cost = row.cost - 0.5 * self.particle(row, 1)?;
                if cost >= first.cost {
                    return None;
                }
                // One committed character gives little context. Require a
                // likely stop and stronger evidence than the current reading.
                let phrase = format!("{window}{}", row.text);
                let observed = grammar.observed(&phrase);
                if observed == 0.
                    || (direct && observed <= grammar.observed(&current))
                    || grammar.endpoint(&phrase)[2] >= std::f64::consts::LN_2
                {
                    return None;
                }
                (grammar.score(&phrase, true)[2] < grammar.score(&current, true)[2])
                    .then_some((i, cost))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

fn close_completion(rows: &[Candidate], completions: &[Completion<'_>]) -> Option<(usize, f64)> {
    rows.iter()
        .enumerate()
        .skip(1)
        .take_while(|(_, row)| row.cost <= rows[0].cost + 0.5)
        .filter(|(_, row)| row.kind == "exact")
        .filter_map(|(i, row)| {
            let cost = completions
                .iter()
                .filter(|p| p.tail == row.text)
                .map(|p| p.cost)
                .reduce(f64::min)?;
            (cost <= COMMON_WORD_COST).then_some((i, row.cost + cost - COMMON_WORD_COST))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
}
