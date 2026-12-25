use super::{Candidate, Composition, Engine, Preedit, WordPrefix};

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

impl Engine {
    fn choice_kind(&self, code: &str, row: &Candidate) -> ChoiceKind {
        use ChoiceKind::*;
        match row.kind {
            "custom" => Personal,
            "raw" | "literal" => Literal,
            "correct" => Correction,
            "predict" | "partial" | "short" => Completion,
            _ if row.syllables.is_empty() => English,
            _ if row.text.is_ascii() || row.text.chars().any(|c| c.is_ascii_alphanumeric()) => {
                Mixed
            }
            _ if row.syllables.len() == 1 => Character,
            _ if row.parts.len() == 1
                || self
                    .lm
                    .as_ref()
                    .and_then(|lm| lm.word_score(code, &row.text))
                    .is_some_and(|score| score >= 6.) =>
            {
                Word
            }
            _ => Phrase,
        }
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
            && self.lex.cn.contains_key(&code[..2]);
        let mut actions = Vec::new();
        for (i, row) in result.items.iter().enumerate() {
            let kind = self.choice_kind(code, row);
            let mut gap = (row.cost - first.cost).max(0.);
            // Two unrelated characters can form a legal full path despite no
            // evidence for a word. Still offer it, behind common first characters.
            if prefixes && i != 0 && code.len() == 4 && kind == ChoiceKind::Phrase {
                gap += 6.;
            }
            actions.push((gap, Choice::Whole(i), kind));
        }
        if prefixes {
            let mut add = |len, text: &str, gap| {
                let prefix = WordPrefix {
                    text: text.into(),
                    code: code[..len].into(),
                };
                actions.push((gap, Choice::Prefix(prefix), ChoiceKind::Prefix));
            };
            let max = (code.len() - 1).min(crate::lexicon::MAX_CN_KEYS);
            for len in (4..=max).rev().filter(|n| n % 2 == 0) {
                if let Some((text, _)) = self.lex.cn.get(&code[..len]).and_then(|v| v.first()) {
                    add(
                        len,
                        text,
                        if first.text.starts_with(text) { 1. } else { 2. },
                    );
                    break;
                }
            }
            let entries = &self.lex.cn[&code[..2]];
            if let Some((_, min)) = entries.first() {
                for (text, cost) in entries {
                    let gap = if first.text.starts_with(text) {
                        1.5
                    } else {
                        3. + (cost - min).max(0.)
                    };
                    add(2, text, gap);
                }
            }
            actions.sort_by(|a, b| a.0.total_cmp(&b.0));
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
