//! Inference for PyTorch's reset-after GRU. Compute consecutive rows together
//! so the compiler can vectorize on both x86 and ARM.
use crate::{floats, matrix};
use anyhow::Result;
use safetensors::SafeTensors;

pub(crate) struct Linear {
    pub weight: Vec<f32>,
    pub bias: Vec<f32>,
    width: usize,
}
impl Linear {
    pub fn read(t: &SafeTensors, name: &str, rows: usize, width: usize) -> Result<Self> {
        Ok(Self {
            weight: matrix(t, &format!("{name}.weight"), rows, width)?,
            bias: floats(t, &format!("{name}.bias"), rows)?,
            width,
        })
    }
    pub fn row(&self, index: usize, x: &[f32]) -> f32 {
        let start = index * self.width;
        dot(&self.weight[start..start + self.width], x) + self.bias[index]
    }
    pub fn run(&self, x: &[f32], out: &mut [f32]) {
        assert_eq!(out.len(), self.bias.len());
        for ((row, bias), v) in self
            .weight
            .chunks_exact(self.width)
            .zip(&self.bias)
            .zip(out)
        {
            *v = dot(row, x) + bias;
        }
    }
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    debug_assert!(a.len() == b.len() && a.len().is_multiple_of(16));
    let mut sums = [0.; 16];
    for (x, y) in a.as_chunks::<16>().0.iter().zip(b.as_chunks::<16>().0) {
        for j in 0..16 {
            sums[j] += x[j] * y[j];
        }
    }
    for i in 0..8 {
        sums[i] += sums[i + 8];
    }
    for i in 0..4 {
        sums[i] += sums[i + 4];
    }
    (sums[0] + sums[2]) + (sums[1] + sums[3])
}

pub(crate) struct Direction<const D: usize> {
    input: Linear,
    state: Linear,
}
impl<const D: usize> Direction<D> {
    pub fn read(
        t: &SafeTensors,
        prefix: &str,
        layer: usize,
        reverse: bool,
        width: usize,
    ) -> Result<Self> {
        let load = |side: &str, cols| {
            let suffix = if reverse { "_reverse" } else { "" };
            let key = |field: &str| format!("{prefix}.blocks.{field}_{side}_l{layer}{suffix}");
            Ok::<_, anyhow::Error>(Linear {
                weight: matrix(t, &key("weight"), 3 * D, cols)?,
                bias: floats(t, &key("bias"), 3 * D)?,
                width: cols,
            })
        };
        Ok(Self {
            input: load("ih", width)?,
            state: load("hh", D)?,
        })
    }

    pub fn step(&self, x: &[f32], h: &mut [f32; D]) {
        let mut input = [[0.; D]; 3];
        let mut hidden = [[0.; D]; 3];
        self.input.run(x, input.as_flattened_mut());
        self.state.run(h, hidden.as_flattened_mut());
        for (i, v) in h.iter_mut().enumerate() {
            let r = 1. / (1. + (-(input[0][i] + hidden[0][i])).exp());
            let z = 1. / (1. + (-(input[1][i] + hidden[1][i])).exp());
            let n = (input[2][i] + r * hidden[2][i]).tanh();
            *v = n + z * (*v - n);
        }
    }
}

pub(crate) struct Encoder<const D: usize, const LENGTH: usize> {
    table: Vec<f32>,
    layers: [[Direction<D>; 2]; 2],
    padding: [[f32; D]; LENGTH],
}
impl<const D: usize, const LENGTH: usize> Encoder<D, LENGTH> {
    pub fn read(t: &SafeTensors, name: &str, rows: usize) -> Result<Self> {
        let table = crate::matrix(t, &format!("{name}.table.weight"), rows, D)?;
        let layer = |i, w| {
            Ok::<_, anyhow::Error>([
                Direction::read(t, name, i, false, w)?,
                Direction::read(t, name, i, true, w)?,
            ])
        };
        let layers = [layer(0, D)?, layer(1, 2 * D)?];
        let mut padding = [[0.; D]; LENGTH];
        for i in 1..LENGTH {
            padding[i] = padding[i - 1];
            layers[0][1].step(&table[..D], &mut padding[i]);
        }
        Ok(Self {
            table,
            layers,
            padding,
        })
    }
    // Both directions include the same trailing padding seen in training.
    pub fn encode(&self, ids: &[usize; LENGTH], n: usize, mut emit: impl FnMut(usize, &[f32])) {
        let mut features: [[[f32; D]; 2]; LENGTH] = [[[0.; D]; 2]; LENGTH];
        // The second backward layer sees both directions of the first layer,
        // including all trailing padding steps of the forward pass.
        let (mut left, mut right) = ([0.; D], self.padding[LENGTH - n]);
        let embed = |i: usize| {
            let start = ids[i] * D;
            &self.table[start..start + D]
        };
        for i in 0..LENGTH {
            self.layers[0][0].step(embed(i), &mut left);
            features[i][0] = left;
            if i >= n {
                features[i][1] = self.padding[LENGTH - i];
            }
        }
        for i in (0..n).rev() {
            self.layers[0][1].step(embed(i), &mut right);
            features[i][1] = right;
        }
        let mut forward = [[0.; D]; LENGTH];
        left.fill(0.);
        right.fill(0.);
        for i in 0..n {
            self.layers[1][0].step(features[i].as_flattened(), &mut left);
            forward[i] = left;
        }
        for i in (0..LENGTH).rev() {
            self.layers[1][1].step(features[i].as_flattened(), &mut right);
            if i < n {
                emit(i, [forward[i], right].as_flattened());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_gate_multiplies_the_recurrent_bias_only() {
        let mut layer = Direction::<16> {
            input: Linear {
                weight: vec![0.; 48 * 16],
                bias: vec![0.; 48],
                width: 16,
            },
            state: Linear {
                weight: vec![0.; 48 * 16],
                bias: vec![0.; 48],
                width: 16,
            },
        };
        layer.input.bias[32] = 0.25;
        layer.state.bias[32] = 1.;
        layer.input.weight[32 * 16 + 3] = 0.5;
        layer.state.weight[32 * 16] = 0.5;
        let mut input = [0.; 16];
        input[3] = 0.5;
        let mut state = [0.; 16];
        state[0] = 0.5;
        layer.step(&input, &mut state);
        let expected = 0.25 + 0.5 * (0.5_f32 + 0.5 * 1.25).tanh();
        assert!((state[0] - expected).abs() < 1e-6);
        assert!(state[1..].iter().all(|&v| v == 0.));
    }
}
