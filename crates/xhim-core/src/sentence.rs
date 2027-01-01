//! First-stage spelling expansion and the production whole-clause scorer.
use super::{Candidate, Engine, best};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use xhim_model::Transformer;

pub(super) struct Sentence {
    pub model: Arc<Transformer>,
    pub fusion: [f64; 4],
}

impl Engine {
    /// Expand the first stage with spelling alternatives, without
    /// whole-sentence analysis, filtering or personal preferences.
    pub fn recall_pool(&self, raw: &str, context: &str, limit: usize) -> Vec<Candidate> {
        if limit == 0 || !raw.bytes().all(|b| b.is_ascii_lowercase()) {
            return self.before_rerank(raw, context, limit);
        }
        // Generate once on the complete first-stage pool. Changing the
        // evaluation width must only truncate the same cost-ordered list.
        let rows = self.before_rerank(raw, context, usize::MAX);
        self.expand_spellings(raw, rows, limit)
    }

    pub(super) fn expand_spellings(
        &self,
        raw: &str,
        mut rows: Vec<Candidate>,
        limit: usize,
    ) -> Vec<Candidate> {
        if !raw.bytes().all(|b| b.is_ascii_lowercase()) {
            rows.truncate(limit);
            return rows;
        }
        let mut extra = Vec::new();
        let mut seen = HashSet::new();
        let mut layouts = HashMap::new();
        for row in &rows {
            if row.kind == "partial"
                && let Some((word, _)) = row.parts.last().and_then(|k| self.lex.spelling(k))
                && let Some(literal) = row.literal_tail(raw.len(), word)
            {
                extra.push(literal);
            }
            if row.kind != "exact"
                || row.syllables.is_empty()
                || row.syllables.len() * 2 == raw.len()
                || !seen.insert(row.text.to_ascii_lowercase())
            {
                continue;
            }
            // Keep the two strongest distinct readings per Latin layout.
            // Existing case variants do not consume the expansion budget.
            let count = layouts.entry(&row.syllables).or_insert(0);
            if *count >= 2 {
                continue;
            }
            *count += 1;
            self.spellings_for(row, &mut extra);
            if let Some(literal) = self.literal_case(raw.len(), row) {
                extra.push(literal);
            }
        }
        if extra.is_empty() {
            rows.truncate(limit);
            return rows;
        }
        // The spelling helpers already include the first-stage costs.
        // Only the cheapest path to a given spelling survives.
        rows.extend(extra);
        best(rows, limit, |r| r)
    }

    fn rescore(&self, context: &str, rows: &mut [Candidate], session: &mut super::SentenceSession) {
        let sentence = self.sentence.as_ref().unwrap();
        let words: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
        let scores = session.score(context, &words);
        for (row, score) in rows.iter_mut().zip(scores) {
            let features = sentence.model.features(&row.text, row.cost, score);
            row.cost = features
                .iter()
                .zip(sentence.fusion)
                .map(|(x, w)| x * w)
                .sum();
        }
        rows.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    }

    pub(super) fn sentence_order(
        &self,
        context: &str,
        rows: &mut [Candidate],
        cache: Option<&mut Option<super::SentenceSession>>,
    ) {
        if let Some(sentence) = &self.sentence {
            match cache {
                Some(cache) => self.rescore(
                    context,
                    rows,
                    cache.get_or_insert_with(|| sentence.model.shared_session()),
                ),
                None => self.rescore(context, rows, &mut sentence.model.shared_session()),
            }
        }
    }
}
