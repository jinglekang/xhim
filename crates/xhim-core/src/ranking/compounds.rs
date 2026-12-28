//! Recover adjacent words whose first half was pruned before the second was known.
use crate::{Candidate, Lexicon};
use std::ops::Range;
use xhim_model::{Model, Scorer, Topics};

// Cosines below the floor are common for unrelated pairs. Use the
// stricter threshold when a proposed split changes both words.
pub(super) const RELATED: f64 = 0.55;
const STRONG_PAIR: f64 = 0.70;

struct Pair<'a> {
    left: &'a str,
    right: &'a str,
    topic: f64,
    lex: f64,
    lm: f64,
    support: f64,
}

impl Pair<'_> {
    fn matches(&self, text: &str) -> bool {
        text.strip_prefix(self.left) == Some(self.right)
    }

    fn cost(&self) -> f64 {
        // Counts and the character LM both bias the search against rare words.
        // Weak and absent topic evidence make no contribution.
        0.5 * self.lex + 0.17 * self.lm - 10. * (self.topic - 0.15).max(0.)
    }

    fn shares_word(&self, text: &str) -> bool {
        text.starts_with(self.left) || text.ends_with(self.right)
    }
}

pub(super) struct Window<'a> {
    pub(super) code: &'a str,
    pub(super) text: &'a str,
    pub(super) offset: usize,
    parts: Range<usize>,
}

// Syllables carry the raw offsets even in the presence of English spans.
// Match four consecutive Chinese characters and require both word boundaries.
pub(super) fn windows<'a>(raw: &'a str, row: &'a Candidate) -> Vec<Window<'a>> {
    let chars: Vec<_> = row
        .text
        .char_indices()
        .filter(|(_, c)| !c.is_ascii())
        .collect();
    if chars.len() != row.syllables.len() {
        return vec![];
    }
    let mut bounds = vec![0];
    for part in &row.parts {
        bounds.push(bounds.last().unwrap() + part.len());
    }
    let mut out = Vec::new();
    for (span, han) in row.syllables.windows(4).zip(chars.windows(4)) {
        let start = span[0].start;
        let end = span[3].end;
        let offset = han[0].0;
        let text = &row.text[offset..han[3].0 + han[3].1.len_utf8()];
        if end - start == 8
            && text.chars().count() == 4
            && let Ok(i) = bounds.binary_search(&start)
            && bounds.binary_search(&(start + 4)).is_ok()
            && let Ok(j) = bounds.binary_search(&end)
        {
            out.push(Window {
                code: &raw[start..end],
                text,
                offset,
                parts: i..j,
            });
        }
    }
    out
}

fn words<'a>(lex: &'a Lexicon, lm: &Model, code: &str) -> Vec<(&'a str, f64, f64)> {
    lex.chinese_edges(code)
        .iter()
        .map(|(text, cost)| {
            (
                text.as_str(),
                *cost,
                lm.word_score(code, text).unwrap_or_default(),
            )
        })
        .collect()
}

impl Window<'_> {
    fn proposals<'a>(
        &self,
        lex: &'a Lexicon,
        lm: &Model,
        topics: &Topics,
        standalone: bool,
        margin: f64,
    ) -> Vec<(Pair<'a>, f64)> {
        let (a, b) = self.code.split_at(4);
        if lex.chinese_edges(a).is_empty() || lex.chinese_edges(b).is_empty() {
            return vec![];
        }
        // Most sentence windows stop here before any LM calls. Replacing
        // both halves requires stronger evidence than retaining one word.
        if !standalone
            && !lex.chinese_edges(a).iter().any(|(x, _)| {
                lex.chinese_edges(b).iter().any(|(y, _)| {
                    (self.text.strip_prefix(x) != Some(y))
                        && topics.similarity(x, y).is_some_and(|s| {
                            s >= RELATED && (self.text.starts_with(x) || self.text.ends_with(y))
                                || s >= STRONG_PAIR && self.parts.len() > 2
                        })
                })
            })
        {
            return vec![];
        }
        if lm.word_score(self.code, self.text).is_some_and(|s| s >= 6.) {
            return vec![];
        }
        let left = words(lex, lm, a);
        let right = words(lex, lm, b);
        let mut scorer = Scorer::default();
        let start = lm.start("");
        let base = scorer.advance(lm, start, self.text).1;
        if base < 18. && self.parts.len() != 2 {
            return vec![];
        }
        let mut pairs = Vec::new();
        for (x, cx, sx) in left {
            let (state, prior) = scorer.advance(lm, start, x);
            for &(y, cy, sy) in &right {
                let support = sx.min(sy);
                if self.text.strip_prefix(x) != Some(y) && (support < 7.5 || x == y) {
                    continue;
                }
                let cost = prior + scorer.advance(lm, state, y).1;
                if cost > base + 13. {
                    continue;
                }
                pairs.push(Pair {
                    left: x,
                    right: y,
                    lm: cost,
                    lex: cx + cy,
                    support,
                    topic: topics.similarity(x, y).unwrap_or_default(),
                });
            }
        }
        pairs.sort_by(|p, q| p.cost().total_cmp(&q.cost()));
        let Some(best) = pairs.first() else {
            return vec![];
        };
        let original = pairs.iter().find(|p| p.matches(self.text));
        // A full query can show a competing option. Inside a sentence
        // only add a path when the evidence warrants changing the leader.
        let promote = self.promote(best, original, base, lm, standalone, margin);
        let offset = best.cost();
        let mut proposals = vec![];
        for (index, p) in pairs.into_iter().enumerate() {
            if p.matches(self.text) {
                continue;
            }
            let wins = index == 0 && promote;
            if !standalone && !wins {
                break;
            }
            if index > 0 && !p.shares_word(self.text) && p.topic < RELATED {
                continue;
            }
            let gap = if wins {
                -1.
            } else {
                1.35 + 0.6 * (p.cost() - offset)
            };
            proposals.push((p, gap));
            if index > 0 {
                break;
            }
        }
        proposals
    }

    fn promote(
        &self,
        best: &Pair,
        original: Option<&Pair>,
        base: f64,
        lm: &Model,
        standalone: bool,
        margin: f64,
    ) -> bool {
        // Low LM cost denotes a confident reading. The word scores below
        // are log-frequency estimates in a separate, higher-is-better scale.
        if best.matches(self.text) || base < 19. {
            return false;
        }
        let same = best.shares_word(self.text);
        // A strong link can rescue a rare word despite a high absolute LM
        // cost. Require a shared neighbour and contrary evidence on the
        // original pair before applying this inside a longer sentence.
        let strong = same
            && best.support >= 8.5
            && best.topic >= RELATED
            && original.is_none_or(|p| p.topic <= 0.1);
        if let Some(p) = original {
            if p.cost() - best.cost() <= 0.85 {
                return false;
            }
            // If the weaker word in each reading has comparable predicted
            // frequency, topic proximity alone is often a false positive.
            // Two log units allow for noise in the word model.
            if best.topic < STRONG_PAIR && (best.support - p.support).abs() < 2. {
                return false;
            }
            if strong
                && (self.text.starts_with(best.left) || base >= 20. && (!standalone || margin < 7.))
            {
                return true;
            }
            return standalone
                && margin < 7.
                && best.lm <= base + 3.
                && best.topic >= 0.5
                && best.topic - p.topic > 0.15;
        }
        // A pair assembled from single characters may still be a real
        // phrase. Check both word scores before replacing the fragments.
        let mid = self.text.char_indices().nth(2).unwrap().0;
        let (a, b) = self.code.split_at(4);
        let weak = lm
            .word_score(a, &self.text[..mid])
            .unwrap_or_default()
            .min(lm.word_score(b, &self.text[mid..]).unwrap_or_default())
            < 5.;
        if strong && weak {
            return true;
        }
        if base < 24. || best.support < 8.5 {
            return false;
        }
        let fragmented = self.parts.len() > 2 && best.topic >= STRONG_PAIR && best.support >= 9.;
        fragmented
            || standalone
                && same
                && margin < 7.
                && (weak && best.lm <= base + 3. || best.topic >= 0.60 && best.lm <= base + 9.)
    }

    // Avoid fixing one pair by breaking the neighbouring one. An adjacent
    // pair of dictionary edges can already support the disputed word.
    fn breaks_neighbour(&self, pair: &Pair, windows: &[Window], topics: &Topics) -> bool {
        windows.iter().filter(|w| w.parts.len() == 2).any(|w| {
            let before = w.parts.start + 1 == self.parts.start && !self.text.starts_with(pair.left);
            let after = self.parts.end + 1 == w.parts.end && !self.text.ends_with(pair.right);
            if !before && !after {
                return false;
            }
            let (left, right) = w.text.split_at(w.text.char_indices().nth(2).unwrap().0);
            topics.similarity(left, right).is_some_and(|s| s >= 0.25)
        })
    }

    fn replace(&self, row: &mut Candidate, pair: &Pair, gap: f64) {
        row.text.replace_range(
            self.offset..self.offset + self.text.len(),
            &format!("{}{}", pair.left, pair.right),
        );
        let (a, b) = self.code.split_at(4);
        row.parts.splice(self.parts.clone(), [a.into(), b.into()]);
        row.cost += gap;
    }
}

pub(crate) fn recover(
    raw: &str,
    context: &str,
    rows: &mut Vec<Candidate>,
    lex: &Lexicon,
    lm: &Model,
    topics: &Topics,
) {
    if raw.len() < 8 {
        return;
    }
    let Some(first) = rows.iter().min_by(|a, b| a.cost.total_cmp(&b.cost)) else {
        return;
    };
    if first.kind != "exact" || first.syllables.len() < 4 {
        return;
    }
    let standalone = raw.len() == 8 && context.is_empty();
    let margin = rows
        .iter()
        .filter(|r| r.text != first.text)
        .map(|r| r.cost - first.cost)
        .fold(f64::INFINITY, f64::min);
    let mut recovered = vec![];
    let spans = windows(raw, first);
    // Replace disjoint spans right to left, so earlier offsets and part
    // indices stay valid without expanding combinations across the sentence.
    let mut sentence = None;
    let mut boundary = first.parts.len();
    for window in spans.iter().rev() {
        if window.parts.end > boundary {
            continue;
        }
        for (pair, gap) in window.proposals(lex, lm, topics, standalone, margin) {
            if window.breaks_neighbour(&pair, &spans, topics) {
                continue;
            }
            if standalone {
                let mut row = first.clone();
                window.replace(&mut row, &pair, gap);
                recovered.push(row);
            } else {
                window.replace(sentence.get_or_insert_with(|| first.clone()), &pair, gap);
                boundary = window.parts.start;
            }
        }
    }
    recovered.extend(sentence);
    for row in recovered {
        if let Some(found) = rows.iter_mut().find(|r| r.text == row.text) {
            if found.kind == "exact" && row.cost < found.cost {
                *found = row;
            }
        } else {
            rows.push(row);
        }
    }
}
