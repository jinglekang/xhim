//! Compare homophones in the same segmentation, using both sides of the
//! disagreement. No output can introduce a character outside the decoder.
use crate::gru::{Direction, Linear};
use crate::matrix;
use anyhow::{Result, ensure};
use safetensors::{Dtype, SafeTensors};

const D: usize = 64;
const LENGTH: usize = 12;
const WIDTH: usize = 60;

pub struct Reviewer {
    ids: Vec<u16>,
    pub(crate) groups: Vec<[u16; WIDTH]>,
    table: Vec<f32>,
    forward: Direction<D>,
    backward: Direction<D>,
    padding: [[f32; D]; LENGTH],
    hidden: Linear,
    out: Linear,
}

impl Reviewer {
    pub fn read(t: &SafeTensors, alphabet: &str) -> Result<Self> {
        let n = alphabet.chars().count() + 1;
        ensure!((2..=40000).contains(&n), "Invalid character table size");
        let mut ids = vec![0; 65536];
        for (i, c) in alphabet.chars().enumerate() {
            ensure!(
                matches!(c, '一'..='鿿') && ids[c as usize] == 0,
                "Invalid review character"
            );
            ids[c as usize] = i as u16 + 1;
        }
        let v = t.tensor("review.groups")?;
        ensure!(
            v.dtype() == Dtype::U16 && v.shape() == [677, WIDTH],
            "Invalid homophone class table"
        );
        let groups: Vec<[u16; WIDTH]> = v
            .data()
            .as_chunks::<{ WIDTH * 2 }>()
            .0
            .iter()
            .map(|row| std::array::from_fn(|j| u16::from_le_bytes([row[2 * j], row[2 * j + 1]])))
            .collect();
        ensure!(
            groups.as_flattened().iter().all(|&id| usize::from(id) < n),
            "Invalid homophone ID"
        );
        let table = matrix(t, "review.table.weight", n + 8192, D)?;
        let forward = Direction::read(t, "review", 0, false, D)?;
        let backward = Direction::read(t, "review", 0, true, D)?;
        // Padding is a real recurrent step with nonzero biases in training.
        let mut padding = [[0.; D]; LENGTH];
        for i in 1..LENGTH {
            padding[i] = padding[i - 1];
            backward.step(&table[..D], &mut padding[i]);
        }
        Ok(Self {
            ids,
            groups,
            table,
            forward,
            backward,
            padding,
            hidden: Linear::read(t, "review.hidden", D * 2, D * 2)?,
            out: Linear::read(t, "review.out", n, D * 2)?,
        })
    }

    pub fn class(&self, a: u8, b: u8, c: char) -> Option<usize> {
        if !a.is_ascii_lowercase() || !b.is_ascii_lowercase() {
            return None;
        }
        let code = code(a, b);
        let id = *self.ids.get(c as usize)?;
        if id == 0 {
            return None;
        }
        self.groups[code].iter().position(|&i| i == id)
    }

    /// Token ids come from the same dictionary as the domain counts. Aligned
    /// Latin tokens have the same width, and are never classified as Han.
    pub fn compare(&self, raw: &str, rows: &[&[u16]], costs: &mut [f64]) {
        let Some(&tokens) = rows.first() else { return };
        let len = tokens.len();
        if !(2..=LENGTH).contains(&len)
            || rows.len() < 2
            || !raw.bytes().all(|c| c.is_ascii_lowercase())
        {
            return;
        }
        let mut aligned = [[0u16; LENGTH]; 8];
        if rows.len() > aligned.len()
            || costs.len() != rows.len()
            || rows.iter().any(|r| r.len() != len)
        {
            return;
        }
        let mut classes = [0; LENGTH];
        let mut differs = false;
        // The caller supplies the start offset of each Chinese syllable via
        // the raw string after stripping Latin spans.
        let mut at = 0;
        for (i, &t) in tokens.iter().enumerate() {
            if t < 0x4e00 {
                let id = match t {
                    3 => 1,
                    4 => 2,
                    _ => (t as usize).saturating_sub(32) + 4,
                };
                aligned[0][i] = (self.out.bias.len() + id.min(8191)) as u16;
                continue;
            }
            let Some(&[a, b]) = raw.as_bytes().get(at..at + 2) else {
                return;
            };
            at += 2;
            let syllable = code(a, b);
            classes[i] = syllable;
            let options = &self.groups[syllable];
            for (r, words) in rows.iter().enumerate() {
                let id = self.ids[words[i] as usize];
                aligned[r][i] = if options.contains(&id) { id } else { 0 };
            }
            if aligned[..rows.len()]
                .iter()
                .any(|w| w[i] != aligned[0][i] && w[i] != 0)
                && aligned[0][i] != 0
            {
                differs = true;
            }
        }
        if at != raw.len() {
            return;
        }
        if !differs {
            return;
        }
        let feature = |id: u16| {
            let offset = id as usize * D;
            &self.table[offset..offset + D]
        };
        for r in 1..rows.len() {
            for i in 0..len {
                if tokens[i] < 0x4e00 {
                    aligned[r][i] = aligned[0][i];
                }
            }
        }
        // For identical prefixes and suffixes, reuse the whole recurrent
        // state. Case alternatives share all states and all logits.
        let mut forward = vec![[[0.; D]; LENGTH]; rows.len()];
        let mut reverse = vec![[[0.; D]; LENGTH]; rows.len()];
        for r in 0..rows.len() {
            for i in 1..len {
                if let Some(p) = (0..r).find(|&p| aligned[p][..i] == aligned[r][..i]) {
                    forward[r][i] = forward[p][i];
                } else {
                    let mut h = forward[r][i - 1];
                    self.forward.step(feature(aligned[r][i - 1]), &mut h);
                    forward[r][i] = h;
                }
            }
            reverse[r][len - 1] = self.padding[LENGTH - len];
            for i in (0..len - 1).rev() {
                if let Some(p) = (0..r).find(|&p| aligned[p][i + 1..] == aligned[r][i + 1..]) {
                    reverse[r][i] = reverse[p][i];
                } else {
                    let mut h = reverse[r][i + 1];
                    self.backward.step(feature(aligned[r][i + 1]), &mut h);
                    reverse[r][i] = h;
                }
            }
        }
        for i in 0..len {
            let mut losses = [0.; 8];
            if classes[i] == 0 {
                continue;
            }
            for r in 0..rows.len() {
                let target = aligned[r][i];
                if target == 0 {
                    continue;
                }
                if let Some(p) = (0..r).find(|&p| aligned[p] == aligned[r]) {
                    losses[r] = losses[p];
                    continue;
                }
                let mut context = [0.; D * 2];
                context[..D].copy_from_slice(&forward[r][i]);
                context[D..].copy_from_slice(&reverse[r][i]);
                let mut features = [0.; D * 2];
                self.hidden.run(&context, &mut features);
                for f in &mut features {
                    *f = f.max(0.);
                }
                let mut logit = [0.; WIDTH];
                let mut best = f32::NEG_INFINITY;
                let mut wanted = f32::NEG_INFINITY;
                let mut n = 0;
                for &id in self.groups[classes[i]].iter().take_while(|&&id| id != 0) {
                    let v = self.out.row(id as usize, &features);
                    if id == target {
                        wanted = v;
                    }
                    best = best.max(v);
                    logit[n] = v;
                    n += 1;
                }
                losses[r] = (best - wanted
                    + logit[..n]
                        .iter()
                        .map(|v| (v - best).exp())
                        .sum::<f32>()
                        .ln())
                .min(8.);
            }
            for (value, loss) in costs.iter_mut().zip(losses) {
                *value += f64::from(loss - losses[0]);
            }
        }
    }
}

pub(crate) fn code(a: u8, b: u8) -> usize {
    usize::from(a - b'a') * 26 + usize::from(b - b'a') + 1
}
