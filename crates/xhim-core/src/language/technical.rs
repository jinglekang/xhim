use super::WORD;
use indexmap::IndexMap;
use serde::Deserialize;

#[derive(Deserialize)]
#[cfg_attr(any(test, feature = "lexicon-build"), derive(serde::Serialize))]
pub(crate) struct Technical {
    pub terms: IndexMap<String, (u32, u32, String)>,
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
        Ok(())
    }

    pub(super) fn penalty(&self, text: &str, advantage: f64) -> f64 {
        let mut bonus = 0.;
        let mut foreign = 0.;
        for word in WORD.find_iter(text) {
            let key = word.as_str().to_ascii_lowercase();
            let quality = self.strength(&key);
            if quality > 0. {
                bonus += quality;
            } else {
                foreign += if key.len() <= 2 { 2. } else { 1. };
            }
        }
        let weight = if advantage >= 1. {
            1.
        } else if advantage > -2. {
            0.6
        } else {
            0.1
        };
        (foreign * 0.9 - bonus * 1.1) * weight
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
