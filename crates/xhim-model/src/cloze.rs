//! Score a single substitution from the four tokens on each side.
//! The target is excluded. Both readings therefore share one forward pass.
use super::{Model, floats, matrix};
use anyhow::{Context, Result, ensure};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

struct Layer {
    // Input-major so the inner loop accumulates a contiguous output vector.
    cols: Vec<f32>,
    bias: Vec<f32>,
}

impl Layer {
    fn read(t: &SafeTensors, name: &str, width: usize, dim: usize) -> Result<Self> {
        let rows = matrix(t, name, dim, width)?;
        let mut cols = vec![0.; rows.len()];
        for (j, row) in rows.chunks_exact(width).enumerate() {
            for (i, &value) in row.iter().enumerate() {
                cols[i * dim + j] = value;
            }
        }
        Ok(Self {
            cols,
            bias: floats(t, &format!("{name}.bias"), dim)?,
        })
    }

    fn apply(&self, x: &[f32]) -> Vec<f32> {
        let mut y = self.bias.clone();
        debug_assert_eq!(x.len() * y.len(), self.cols.len());
        for (&value, col) in x.iter().zip(self.cols.chunks_exact(y.len())) {
            if value != 0. {
                for (v, &w) in y.iter_mut().zip(col) {
                    *v += value * w;
                }
            }
        }
        for v in &mut y {
            *v = v.max(0.);
        }
        y
    }
}

pub(super) struct Cloze {
    width: usize,
    embeddings: Vec<f32>,
    input: Layer,
    hidden: Layer,
    output: Vec<u8>,
    scale: Vec<f32>,
    bias: Vec<f32>,
}

impl Cloze {
    pub(super) fn read(t: &SafeTensors, n: usize) -> Result<Self> {
        let table = t.tensor("cloze.output.weight")?;
        let dim = *table.shape().get(1).context("Missing cloze dimension")?;
        let embedding = t.tensor("cloze.embedding.weight")?;
        let width = *embedding
            .shape()
            .get(1)
            .context("Missing embedding dimension")?;
        ensure!(
            (1..=1024).contains(&dim)
                && (1..=512).contains(&width)
                && table.shape() == [n, dim]
                && table.dtype() == Dtype::I8,
            "Invalid cloze weights"
        );
        let scale = floats(t, "cloze.output.scale", n)?;
        ensure!(
            scale.iter().all(|s| *s > 0. && *s <= 1.),
            "Invalid cloze output scale"
        );
        Ok(Self {
            width,
            embeddings: matrix(t, "cloze.embedding", n, width)?,
            input: Layer::read(t, "cloze.input", 8 * width, dim)?,
            hidden: Layer::read(t, "cloze.hidden", dim, dim)?,
            output: table.data().to_vec(),
            scale,
            bias: floats(t, "cloze.output.bias", n)?,
        })
    }

    fn encode(&self, window: [usize; 8]) -> Vec<f32> {
        let mut x = Vec::with_capacity(self.width * 8);
        for id in window {
            x.extend_from_slice(&self.embeddings[id * self.width..(id + 1) * self.width]);
        }
        self.hidden.apply(&self.input.apply(&x))
    }

    fn logit(&self, h: &[f32], id: usize) -> f32 {
        let row = &self.output[id * h.len()..(id + 1) * h.len()];
        let sum: f32 = h.iter().zip(row).map(|(v, w)| v * (*w as i8 as f32)).sum();
        sum * self.scale[id] + self.bias[id]
    }
}

impl Model {
    /// Compare one Han substitution per candidate. Only the replaced position
    /// determines the hidden state, so alternatives there share a forward pass.
    pub fn substitution_scorer<'a>(
        &'a self,
        context: &'a str,
        text: &'a str,
    ) -> impl FnMut(&str) -> Option<f64> + 'a {
        let mut windows = HashMap::new();
        move |alternative| {
            if text.len() != alternative.len() {
                return None;
            }
            let (at, ch) = text
                .char_indices()
                .zip(alternative.chars())
                .find_map(|((i, a), b)| (a != b).then_some((i, a)))?;
            let end = at + ch.len_utf8();
            let replacement = alternative.get(at..end)?;
            if !('一'..='鿿').contains(&ch)
                || !matches!(replacement.chars().next(), Some('一'..='鿿'))
                || text[end..] != alternative[end..]
            {
                return None;
            }
            let a = self.id(&text[at..end]);
            let b = self.id(replacement);
            if a < 4 || b < 4 {
                return None;
            }
            let (hidden, base) = windows.entry(at).or_insert_with(|| {
                let mut window = [0; 8];
                window[..4].copy_from_slice(&self.start(context));
                for token in self.tokens(&text[..at]) {
                    window[..4].rotate_left(1);
                    window[3] = token;
                }
                for (slot, id) in window[4..].iter_mut().zip(self.tokens(&text[end..])) {
                    *slot = id;
                }
                let hidden = self.cloze.encode(window);
                let base = self.cloze.logit(&hidden, a);
                (hidden, base)
            });
            Some(f64::from(self.cloze.logit(hidden, b) - *base))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_use_both_neighbors_signed_rows_and_bias() {
        let model = Cloze {
            width: 1,
            embeddings: vec![0., 1., 2.],
            input: Layer {
                cols: vec![0., 0., 0., 1., 2., 0., 0., 0.],
                bias: vec![0.],
            },
            hidden: Layer {
                cols: vec![1.],
                bias: vec![-1.],
            },
            output: vec![0, 254, 4],
            scale: vec![1., 0.5, 0.25],
            bias: vec![0., 0.5, -0.5],
        };
        let margin = |window, a, b| {
            let h = model.encode(window);
            model.logit(&h, b) - model.logit(&h, a)
        };
        let window = [0, 0, 0, 1, 2, 0, 0, 0];
        assert_eq!(margin(window, 1, 2), 7.);
        assert_eq!(margin(window, 2, 1), -7.);
        assert_eq!(margin([0, 0, 0, 2, 1, 0, 0, 0], 1, 2), 5.);
        assert_eq!(margin([0; 8], 1, 2), -1.);
    }
}
