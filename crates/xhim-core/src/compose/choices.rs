use super::{Candidate, Composition, Engine, Preedit, WordPrefix};
use crate::ranking::{COMMON_PAIR_COUNT, WORD_SUPPORT};

pub enum Choice {
    Whole(usize),
    Prefix(WordPrefix),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceKind {
    Word,
    Character,
    Phrase,
    Prefix,
    English,
    Mixed,
    Personal,
    Completion,
    Correction,
    Literal,
}

pub struct RankedChoice {
    pub target: Choice,
    pub kind: ChoiceKind,
    pub score: u8,
}

const SHORT_LIST: usize = 10;
const MATCHING_PREFIX_GAP: f64 = 1.5;
const OTHER_PREFIX_GAP: f64 = 3.;

// Compress a competitive whole option into the interval between the
// matching initial and unrelated characters. Preserve the order of ties.
fn before_other_prefixes(gap: f64) -> f64 {
    if gap <= MATCHING_PREFIX_GAP {
        return gap;
    }
    let delta = gap - MATCHING_PREFIX_GAP;
    MATCHING_PREFIX_GAP + (OTHER_PREFIX_GAP - MATCHING_PREFIX_GAP) * delta / (1. + delta)
}

impl Engine {
    fn choice_kind(row: &Candidate, word_score: f64) -> ChoiceKind {
        use ChoiceKind::*;
        match row.kind {
            "custom" | "custom_completion" | "personal" => Personal,
            "raw" | "literal" => Literal,
            "correct" => Correction,
            "predict" | "partial" | "short" => Completion,
            _ if row.syllables.is_empty() => English,
            _ if row.text.is_ascii() || row.text.chars().any(|c| c.is_ascii_alphanumeric()) => {
                Mixed
            }
            _ if row.syllables.len() == 1 => Character,
            _ if row.parts.len() == 1 || word_score >= 6. => Word,
            _ => Phrase,
        }
    }

    // A supported pair can still be a useful alternative when context
    // favors two single characters in front of the very same final word.
    fn paired_alternative(&self, first: &Candidate, row: &Candidate) -> bool {
        let ([a, b, suffix], [head, tail], Some(lm)) = (&first.parts[..], &row.parts[..], &self.lm)
        else {
            return false;
        };
        if first.kind != "exact"
            || row.kind != "exact"
            || a.len() != 2
            || b.len() != 2
            || head.len() != 4
            || tail != suffix
            || tail.len() < 4
            || first.syllables.len() * 2 != head.len() + tail.len()
            || first.syllables.len() != row.syllables.len()
        {
            return false;
        }
        let Some((at, _)) = row.text.char_indices().nth(2) else {
            return false;
        };
        let (word, rest) = row.text.split_at(at);
        first.text.ends_with(rest)
            && lm.word_score(head, word).is_some_and(|s| s >= 10.)
            && lm.word_score(tail, rest).is_some_and(|s| s >= 6.)
    }

    /// Interleave complete conversions and partial selections before pagination.
    /// A relative score represents the gap to the best action, not a probability.
    pub fn choices(&self, edit: &Preedit, result: &Composition) -> Vec<RankedChoice> {
        let Some(first) = result.items.first() else {
            return Vec::new();
        };
        let code = result.code.as_str();
        let prefixes = code.len() >= 4
            && code.bytes().all(|b| b.is_ascii_lowercase())
            && edit.can_lock_prefix(result)
            && (!result.personal_prefixes.is_empty() || self.lex.cn.contains_key(&code[..2]));
        let standalone = prefixes && code.len() == 4 && !self.lex.en.contains_key(code);
        let mut actions = Vec::new();
        for (i, row) in result.items.iter().enumerate() {
            let word_score = self
                .lm
                .as_ref()
                .and_then(|lm| lm.word_score(code, &row.text))
                .unwrap_or_default();
            let kind = Self::choice_kind(row, word_score);
            let mut gap = (row.cost - first.cost).max(0.);
            // Keep supported long words and pairs ahead of unrelated
            // initials without changing the winner or the matching prefix.
            if prefixes
                && gap > MATCHING_PREFIX_GAP
                && ((kind == ChoiceKind::Word && code.len() >= crate::lexicon::LONG_WORD_KEYS)
                    || (kind == ChoiceKind::Phrase && self.paired_alternative(first, row)))
            {
                gap = before_other_prefixes(gap);
            }
            if prefixes && i != 0 && code.len() == 4 {
                // Strong homophones can compete with prefix selections even
                // when the sentence model strongly prefers the first word.
                match kind {
                    ChoiceKind::Word => {
                        let support = 1. + (word_score - 7.).clamp(0., 1.5);
                        gap /= support;
                        // Strong words can overtake unrelated initials without
                        // also pushing the matching first character down.
                        if standalone && gap > MATCHING_PREFIX_GAP {
                            gap = MATCHING_PREFIX_GAP + (gap - MATCHING_PREFIX_GAP) / support;
                            if i < SHORT_LIST && word_score >= WORD_SUPPORT {
                                // A small gap may already beat the compressed score.
                                gap = gap.min(before_other_prefixes(gap));
                            }
                        }
                    }
                    // Leave room for common initials after a direct match.
                    // A correction already below that range keeps its score.
                    ChoiceKind::Correction
                        if first.kind == "exact" && self.has_direct_word(code, &first.text) =>
                    {
                        gap = gap.max(2. * OTHER_PREFIX_GAP);
                    }
                    ChoiceKind::Phrase => gap += 6.,
                    _ => {}
                }
            }
            actions.push((gap, Choice::Whole(i), kind));
        }
        if prefixes {
            // Prefix actions never split an exact custom group.
            let pos = result
                .items
                .iter()
                .take_while(|row| row.kind == "custom")
                .count()
                .max(1);
            actions.splice(
                pos..pos,
                result
                    .personal_prefixes
                    .iter()
                    .map(|prefix| (0., Choice::Prefix(prefix.clone()), ChoiceKind::Prefix)),
            );
            let mut add = |len, text: &str, gap| {
                if result
                    .personal_prefixes
                    .iter()
                    .any(|p| p.code.len() == len && p.text == text)
                {
                    return;
                }
                let prefix = WordPrefix {
                    text: text.into(),
                    code: code[..len].into(),
                };
                actions.push((gap, Choice::Prefix(prefix), ChoiceKind::Prefix));
            };
            let max = (code.len() - 1).min(self.lex.max_cn_keys);
            for len in (4..=max).rev().filter(|n| n % 2 == 0) {
                let Some(entries) = self.lex.cn.get(&code[..len]) else {
                    continue;
                };
                // A rescored phrase can start with a less frequent homophone.
                // Offer the actual word boundary as well as the standalone default.
                let matched = self
                    .lex
                    .words(entries)
                    .find(|(text, _)| first.text.starts_with(text));
                for (text, _) in matched.into_iter().chain(
                    self.lex
                        .words(entries)
                        .next()
                        .filter(|item| Some(*item) != matched),
                ) {
                    add(
                        len,
                        text,
                        if first.text.starts_with(text) { 1. } else { 2. },
                    );
                }
                break;
            }
            if let Some(entries) = self.lex.cn.get(&code[..2])
                && let Some((_, min)) = self.lex.words(entries).next()
            {
                for (text, cost) in self.lex.words(entries) {
                    let gap = if first.text.starts_with(text) {
                        MATCHING_PREFIX_GAP
                    } else {
                        OTHER_PREFIX_GAP + (cost - min).max(0.)
                    };
                    add(2, text, gap);
                }
            }
            actions.sort_by(|a, b| a.0.total_cmp(&b.0));
            if standalone
                && result.personal_prefixes.is_empty()
                && first.kind == "exact"
                && self.has_direct_word(code, &first.text)
                && let Some(lang) = &self.language
            {
                keep_corrections(&mut actions, result, &lang.grammar);
            }
        }
        actions
            .into_iter()
            .map(|(gap, target, kind)| RankedChoice {
                target,
                kind,
                score: (100. / (1. + gap / 10.)).round() as u8,
            })
            .collect()
    }
}

// Keep the top five actions intact. When single-character prefixes crowd
// out strong corrections, make room by moving only prefixes down. Existing
// whole choices in the top ten keep their relative order and never fall.
fn keep_corrections(
    actions: &mut [(f64, Choice, ChoiceKind)],
    result: &Composition,
    grammar: &xhim_model::Grammar,
) {
    let eligible = |action: &(f64, Choice, ChoiceKind)| {
        matches!(action, (_, Choice::Whole(i), ChoiceKind::Correction)
            if *i < SHORT_LIST && grammar.observed(&result.items[*i].text) >= COMMON_PAIR_COUNT)
    };
    // Only intervene when the top ten have no correction at all.
    if actions.len() <= SHORT_LIST
        || actions[..SHORT_LIST]
            .iter()
            .any(|a| a.2 == ChoiceKind::Correction)
        || !actions[SHORT_LIST..].iter().any(eligible)
    {
        return;
    }
    const PROTECTED: usize = 5;
    let mut slot = PROTECTED;
    for i in PROTECTED..actions.len() {
        let keep = if i < SHORT_LIST {
            actions[i].2 != ChoiceKind::Prefix || actions[i].0 < OTHER_PREFIX_GAP
        } else {
            eligible(&actions[i])
        };
        if !keep {
            continue;
        }
        let gap = actions[slot].0;
        actions[slot..=i].rotate_right(1);
        actions[slot].0 = gap;
        slot += 1;
        if slot == SHORT_LIST {
            break;
        }
    }
}
