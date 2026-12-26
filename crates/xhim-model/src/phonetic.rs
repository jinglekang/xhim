//! One bidirectional pass over a complete sequence of syllables. Every beam
//! shares the same scores, including evidence from not-yet-decoded syllables.
use crate::{
    Reviewer,
    gru::{Encoder, Linear},
    review::code,
};
use anyhow::Result;
use safetensors::SafeTensors;

const D: usize = 256;
const LENGTH: usize = 12;

pub struct Phonetic {
    encoder: Encoder<D, LENGTH>,
    hidden: Linear,
    output: Linear,
}

impl Phonetic {
    pub(super) fn read(t: &SafeTensors, chars: usize) -> Result<Self> {
        Ok(Self {
            encoder: Encoder::read(t, "phonetic", 704)?,
            hidden: Linear::read(t, "phonetic.hidden", D, 2 * D)?,
            output: Linear::read(t, "phonetic.out", chars, D)?,
        })
    }

    pub fn evaluate(&self, raw: &str, reviewer: &Reviewer) -> Option<Vec<[f32; 60]>> {
        let n = raw.len() / 2;
        if !(3..=LENGTH).contains(&n)
            || !raw.len().is_multiple_of(2)
            || !raw.bytes().all(|b| b.is_ascii_lowercase())
        {
            return None;
        }
        let mut ids = [0; LENGTH];
        for (id, pair) in ids.iter_mut().zip(raw.as_bytes().as_chunks::<2>().0) {
            *id = code(pair[0], pair[1]);
            if reviewer.groups[*id][0] == 0 {
                return None;
            }
        }
        let mut costs = vec![[0.; 60]; n];
        self.encoder.encode(&ids, n, |i, state| {
            let mut h = [0.; D];
            self.hidden.run(state, &mut h);
            for v in &mut h {
                *v = v.max(0.);
            }
            let mut best = f32::NEG_INFINITY;
            let group = &reviewer.groups[ids[i]];
            let scores = &mut costs[i];
            for (value, &id) in scores.iter_mut().zip(group) {
                if id == 0 {
                    break;
                }
                *value = self.output.row(usize::from(id), &h);
                best = best.max(*value);
            }
            // Subtract the winning logit. The softmax normalizer cancels
            // because only readings of the same syllable are compared.
            for v in scores {
                *v = (best - *v).clamp(0., 9.);
            }
        });
        Some(costs)
    }
}
