use super::{Candidate, WORD};
use serde::Deserialize;
use std::collections::HashMap;
type Counts = HashMap<String, u32>;

#[derive(Deserialize)]
pub(crate) struct Technical {
    pub terms: HashMap<String, (u32, u32, String)>,
    forms: HashMap<String, Vec<(String, u32, u32)>>,
    clues: HashMap<String, Counts>,
}
impl Technical {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        for (key, (prose, code, spelling)) in &self.terms {
            anyhow::ensure!(
                !key.is_empty()
                    && key.bytes().all(|b| b.is_ascii_lowercase())
                    && spelling.eq_ignore_ascii_case(key)
                    && (*prose > 0 || *code > 0),
                "Invalid technical term"
            );
        }
        for (key, forms) in &self.forms {
            anyhow::ensure!(
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && !forms.is_empty()
                    && forms
                        .iter()
                        .all(|(spelling, prose, code)| spelling.eq_ignore_ascii_case(key)
                            && (*prose > 0 || *code > 0)),
                "Invalid technical spelling"
            );
        }
        Ok(())
    }

    pub(super) fn penalty(
        &self,
        text: &str,
        advantage: f64,
        grammar: &xhim_model::Grammar,
        disagreement: Option<f64>,
    ) -> f64 {
        let mut unknown = false;
        let mut final_acronym = false;
        let mut has_identifier = false;
        let mut support = 0.0_f64;
        let mut bonus = 0.;
        let mut foreign = 0.;
        for word in WORD.find_iter(text) {
            let key = word.as_str().to_ascii_lowercase();
            if key.len() == 2 && disagreement.is_some() {
                final_acronym = word.end() == text.len()
                    && word.start() > 0
                    && word.as_str().bytes().all(|b| b.is_ascii_uppercase());
                support = support.max(grammar.collocation(
                    &text[..word.start()],
                    &key,
                    &text[word.end()..],
                ));
            }
            let quality = self.strength(&key);
            if quality > 0. {
                has_identifier |= key.len() >= 3;
                bonus += quality;
            } else {
                unknown |= key.len() >= 4;
                foreign += if key.len() <= 2 { 2. } else { 1. };
            }
        }
        let weight = if advantage >= 1. {
            1.
        } else if advantage > -2. || (final_acronym && !has_identifier) {
            // A standalone acronym can finish a conversational clause. A
            // strong conflict with its syllable reading is still gated below.
            0.6
        } else {
            0.1
        };
        let mut penalty = (foreign * 0.9 - bonus * 1.1) * weight;
        if let Some(cost) = disagreement {
            // A common acronym can also be a common syllable. Trust the
            // acronym against the key tagger only with local word evidence.
            if support >= 5. {
                penalty -= 3.5 * (support / 5.).ln().min(3.);
            } else if !(final_acronym && has_identifier) {
                // Another known identifier can support an acronym at the end.
                penalty += (-penalty).max(0.) * ((cost - 6.) * 0.5).clamp(0., 1.);
            }
            if unknown {
                penalty += 2.;
            }
        }
        penalty
    }

    pub fn strength(&self, key: &str) -> f64 {
        let Some(&(f, c, _)) = self.terms.get(key) else {
            return 0.;
        };
        let strength = ((1. + f as f64 + (c as f64 * 0.02).min(16.)).ln() / 4.5).min(1.);
        match key.len() {
            1 => 3.5 * strength,
            2 => 2. + 4. * strength,
            3..=6 => 1. + 3. * strength,
            _ => 1.5,
        }
    }
}

fn shape(word: &str) -> &'static str {
    if word.bytes().all(|b| !b.is_ascii_uppercase()) {
        "a"
    } else if word.bytes().all(|b| !b.is_ascii_lowercase()) {
        "A"
    } else if word.as_bytes()[0].is_ascii_uppercase()
        && word[1..].bytes().all(|b| !b.is_ascii_uppercase())
    {
        "T"
    } else {
        "C"
    }
}

fn freq(counts: &Counts, w: &str) -> f64 {
    counts.get(w).copied().unwrap_or(0) as f64
}

impl Technical {
    fn spelling<'a>(&'a self, text: &'a str, span: regex::Match<'a>) -> &'a str {
        let word = span.as_str();
        let key = word.to_ascii_lowercase();
        let Some(forms) = self.forms.get(&key) else {
            return word;
        };
        let Some(global) = self.clues.get("@") else {
            return word;
        };
        let total = global.values().map(|&v| v as f64).sum::<f64>();
        let count = forms.iter().map(|v| v.1 as f64).sum::<f64>();
        let original = forms.iter().find(|f| f.0 == word);
        let denom = count + 0.8 * (forms.len() + usize::from(original.is_none())) as f64;
        let left = &text[..span.start()];
        let right = &text[span.end()..];
        let mut evidence = Vec::new();
        let mut hint = |cue: &str, n: usize| {
            let near = self.clues.get(&format!("{key}:{cue}"));
            let common = self.clues.get(&format!("@{cue}"));
            if near.is_some() || common.is_some() {
                evidence.push((n, near, common));
            }
        };
        hint(
            &format!(
                "{}{}",
                left.chars().next_back().unwrap_or('$'),
                right.chars().next().unwrap_or('$')
            ),
            0,
        );
        for (side, s) in [
            (0, left.chars().rev().take(9).collect::<String>()),
            (1, right.chars().take(9).collect()),
        ] {
            let letters = s
                .chars()
                .take_while(|&c| matches!(c, '一'..='鿿'))
                .collect::<Vec<_>>();
            if letters.is_empty() {
                hint(&format!("{side}$"), 4);
            }
            let mut cue = side.to_string();
            for (k, &c) in letters.iter().take(3).enumerate() {
                cue.push(c);
                hint(&cue, k + 1);
            }
            for v in letters.windows(2).skip(1) {
                hint(&format!("*{}{}", v[0], v[1]), 5);
            }
        }
        // Lowercase tags and filenames dominate code, but provide little
        // evidence against a conventional capitalized acronym in prose.
        let code_weight = if shape(word) == "A" && word.len() >= 2 {
            0.1
        } else {
            0.7
        };
        let score = |w: &str, prose: u32, code: u32| {
            let base = (f64::from(prose) + 0.8) / denom;
            let kind = shape(w);
            let prior = (freq(global, kind) + 0.1) / (total + 0.4);
            let mut score = base.ln()
                + if w == word { 0.4 } else { 0. }
                + code_weight * f64::from(code).ln_1p();
            for &(n, near, common) in &evidence {
                if let Some(c) = near {
                    score +=
                        [0.13, 0.4, 0.85, 0.6, 0.24, 0.12][n] * (freq(c, w) / base / 3.).ln_1p();
                }
                if let Some(c) = common {
                    // Back off to the shape preferred by this neighboring
                    // word only when there is no evidence for the exact term.
                    let weight = if n == 2
                        && near.is_none()
                        && !word.chars().all(|c| c.is_ascii_uppercase())
                    {
                        1.5
                    } else {
                        [0.11, 0.2, 0.4, 0.18, 0.07, 0.06][n]
                    };
                    score += weight * (freq(c, kind) / prior / 15.).ln_1p();
                }
            }
            score
        };
        let mut best = word;
        let mut value = original.map_or_else(|| score(word, 0, 0), |f| score(word, f.1, f.2));
        for (w, a, b) in forms {
            let v = score(w, *a, *b);
            if v > value {
                best = w;
                value = v;
            }
        }
        best
    }

    // In encyclopedic prose a name or abbreviation can be assembled
    // from unrelated pieces. Respect known spellings and compound names.
    fn name(&self, word: &str, lex: &crate::Lexicon, margin: f64) -> Option<String> {
        if word.len() < 2 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        let key = word.to_ascii_lowercase();
        if let Some((default, total)) = lex.en.get(&key) {
            if margin <= 5.
                || word.len() < 3
                || word != key
                || default != word
                || lex.pinned.contains(&key)
            {
                return None;
            }
            return lex
                .variants
                .get(&key)?
                .iter()
                .find(|(name, n)| {
                    word.eq_ignore_ascii_case(name) && shape(name) == "T" && *n >= total * 0.25
                })
                .map(|(name, _)| name.clone());
        }
        if self.terms.contains_key(&key) || self.forms.contains_key(&key) {
            return None;
        }
        let vowels = key.matches(['a', 'e', 'i', 'o', 'u']).count();
        // Fragmented consonant-only abbreviations rarely have internal case.
        if word.len() <= 5 && vowels == 0 && (margin > 0. || shape(word) == "C") {
            return Some(word.to_ascii_uppercase());
        }
        if margin > 0.
            && word.len() >= 5
            && (shape(word) == "C" || (shape(word) == "A" && vowels >= 2))
            && word
                .as_bytes()
                .windows(2)
                .any(|c| c.iter().all(u8::is_ascii_uppercase))
            && !(2..word.len())
                .any(|i| word.as_bytes()[i].is_ascii_uppercase() && lex.pinned.contains(&key[..i]))
        {
            let mut name = key;
            name[..1].make_ascii_uppercase();
            return Some(name);
        }
        None
    }

    pub(super) fn restore(
        &self,
        rows: &mut Vec<Candidate>,
        i: usize,
        lex: &crate::Lexicon,
        [wiki, technical, chat]: [f64; 3],
    ) {
        let row = &rows[i];
        if row.kind != "exact"
            || row.text.is_ascii()
            || !row.text.bytes().any(|b| b.is_ascii_alphabetic())
        {
            return;
        }
        let mut restored = row.text.clone();
        for span in WORD.find_iter(&row.text) {
            let word = span.as_str();
            if let Some(name) = self.name(word, lex, technical.min(chat) - wiki) {
                restored.replace_range(span.range(), &name);
            } else if wiki.min(chat) >= technical {
                let better = self.spelling(&row.text, span);
                if word != better && word.eq_ignore_ascii_case(better) {
                    restored.replace_range(span.range(), better);
                }
            }
        }
        if restored != row.text {
            let mut extra = row.clone();
            extra.text = restored;
            extra.cost -= 0.25;
            rows.push(extra);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Lexicon;

    #[test]
    fn encyclopedia_names_respect_lexical_evidence() {
        let lex: Lexicon = serde_json::from_value(serde_json::json!({
            "cn": {}, "caseHints": {},
            "en": {"river": ["river", 100], "tree": ["tree", 100], "chat": ["chat", 100]},
            "variants": {"river": [["Rivers", 80], ["River", 40]], "tree": [["Tree", 10]], "chat": [["Chat", 55]]},
            "pinned": ["chat"],
            "technical": {"terms": {"mkd": [10,0,"mkd"]}, "forms": {}, "clues": {}}
        }))
        .unwrap();
        let name = |word, margin| lex.technical.name(word, &lex, margin);
        assert_eq!(name("river", 10.).as_deref(), Some("River"));
        assert_eq!(name("kST", 2.).as_deref(), Some("KST"));
        assert_eq!(name("kST", -1.).as_deref(), Some("KST"));
        assert_eq!(name("TULIPA", 8.).as_deref(), Some("Tulipa"));
        assert_eq!(name("TULIPA", -1.), None);
        assert_eq!(name("kINdal", 3.).as_deref(), Some("Kindal"));
        assert_eq!(name("river", 1.), None);
        for word in ["chat", "tree", "mkd", "chatXML", "mkd2", "so", "myApp"] {
            assert_eq!(name(word, 12.), None, "{word}");
        }
    }
}
