//! Aligned key evidence shared by every route in a query.
use crate::gru::{Encoder, Linear};
use anyhow::Result;
use safetensors::SafeTensors;

const D: usize = 128;
const LENGTH: usize = 24;
pub struct KeyModel {
    encoder: Encoder<D, LENGTH>,
    output: Linear,
}
pub struct Evidence(Vec<[f32; 67]>);

fn normalize(scores: &mut [f32]) {
    let best = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let z = scores.iter().map(|v| (v - best).exp()).sum::<f32>().ln() + best;
    for v in scores {
        *v = (*v - z).max(-8.);
    }
}
impl KeyModel {
    pub fn read(t: &SafeTensors) -> Result<Self> {
        Ok(Self {
            encoder: Encoder::read(t, "keys", 37 * 37)?,
            output: Linear::read(t, "keys.out", 72, 2 * D)?,
        })
    }

    pub fn evaluate(&self, raw: &str) -> Option<Evidence> {
        let n = raw.len();
        if !(5..=LENGTH).contains(&n) || !raw.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let mut keys = [0; LENGTH + 1];
        for (k, b) in keys.iter_mut().zip(raw.bytes()) {
            *k = usize::from(b - b'a' + 1);
        }
        let ids = std::array::from_fn(|i| keys[i] * 37 + keys[i + 1]);
        let mut scores = vec![[0.; 67]; n];
        self.encoder.encode(&ids, n, |i, state| {
            let mut logits = [0.; 72];
            self.output.run(state, &mut logits);
            let s = &mut scores[i];
            s[..6].copy_from_slice(&logits[..6]);
            s[6..].copy_from_slice(&logits[7..68]);
            normalize(&mut s[..6]);
            normalize(&mut s[6..]);
        });
        Some(Evidence(scores))
    }
}

impl Evidence {
    pub fn position(&self, i: usize) -> Option<&[f32; 67]> {
        self.0.get(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_tag_logits_independently_of_character_logits() {
        let mut scores = [1000., 1000., 999., -500.];
        normalize(&mut scores);
        assert_eq!(scores[0], scores[1]);
        assert!((scores[0] - scores[2] - 1.).abs() < 1e-4);
        assert_eq!(scores[3], -8.);
        assert!((scores[..3].iter().map(|x| x.exp()).sum::<f32>() - 1.).abs() < 1e-4);
    }
}
