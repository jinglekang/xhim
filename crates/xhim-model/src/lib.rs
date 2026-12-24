use anyhow::{Context, Result, ensure};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

pub type State = [usize; 4];
pub struct Model {
    ids: HashMap<String, usize>,
    dim: usize,
    log_z: f64,
    input: Vec<f32>,
    output: Vec<f32>,
    bias: Vec<f32>,
}

fn floats(tensors: &SafeTensors, key: &str, rows: usize) -> Result<Vec<f32>> {
    let t = tensors.tensor(key)?;
    ensure!(
        t.dtype() == Dtype::F32 && t.shape() == [rows],
        "Invalid tensor {key}"
    );
    let values: Vec<_> = t
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&x| f32::from_le_bytes(x))
        .collect();
    ensure!(
        values.iter().all(|v| v.is_finite()),
        "Invalid values in {key}"
    );
    Ok(values)
}

fn matrix(tensors: &SafeTensors, name: &str, rows: usize, dim: usize) -> Result<Vec<f32>> {
    let t = tensors.tensor(&format!("{name}.weight"))?;
    ensure!(
        t.dtype() == Dtype::I8 && t.shape() == [rows, dim],
        "Invalid matrix {name}"
    );
    let scale = floats(tensors, &format!("{name}.scale"), rows)?;
    let mut w = Vec::with_capacity(t.data().len());
    for (row, s) in t.data().chunks_exact(dim).zip(scale) {
        ensure!(s > 0. && s <= f32::MAX / 128., "Invalid scale in {name}");
        w.extend(row.iter().map(|&x| (x as i8) as f32 * s));
    }
    Ok(w)
}
impl Model {
    pub fn read(data: &[u8]) -> Result<Self> {
        let t = SafeTensors::deserialize(data)?;
        let (_, header) = SafeTensors::read_metadata(data)?;
        let meta = header
            .metadata()
            .as_ref()
            .context("Missing model metadata")?;
        let field = |k: &str| {
            meta.get(k)
                .with_context(|| format!("Missing model field {k}"))
        };
        ensure!(
            field("format")? == "xhim-neural-5gram-v1"
                && field("quantization")? == "symmetric-int8-per-row",
            "Unsupported XHIM model"
        );
        let words: Vec<String> = serde_json::from_str(field("vocab")?)?;
        let n = words.len();
        let dim = *t
            .tensor("output.weight")?
            .shape()
            .get(1)
            .context("Missing model dimension")?;
        let log_z = field("logz")?.parse::<f64>()?;
        ensure!(
            n >= 4
                && words[..4] == ["<s>", "<unk>", "<en>", "<num>"]
                && dim > 0
                && log_z.is_finite(),
            "Invalid model header"
        );
        let ids: HashMap<_, _> = words.into_iter().enumerate().map(|(i, s)| (s, i)).collect();
        ensure!(ids.len() == n, "Duplicate vocabulary entries");
        Ok(Self {
            ids,
            dim,
            log_z,
            input: matrix(&t, "context", 4 * n, dim)?,
            output: matrix(&t, "output", n, dim)?,
            bias: floats(&t, "output.bias", n)?,
        })
    }
    pub fn id(&self, s: &str) -> usize {
        let fallback = match s.as_bytes().first() {
            Some(b'a'..=b'z' | b'A'..=b'Z') => 2,
            Some(b'0'..=b'9') => 3,
            _ => 1,
        };
        self.ids
            .get(&s.to_ascii_lowercase())
            .copied()
            .unwrap_or(fallback)
    }
    pub fn start(&self, context: &str) -> State {
        let mut state = [0; 4];
        let mut s = context;
        while !s.is_empty() {
            let ch = s.chars().next().unwrap();
            let len = if ch.is_ascii_alphabetic() {
                s.bytes().take_while(u8::is_ascii_alphanumeric).count()
            } else if ch.is_ascii_digit() {
                s.bytes().take_while(u8::is_ascii_digit).count()
            } else {
                ch.len_utf8()
            };
            if !ch.is_whitespace() {
                state.rotate_left(1);
                state[3] = self.id(&s[..len]);
            }
            s = &s[len..];
        }
        state
    }
    fn hidden(&self, state: State) -> Vec<f32> {
        let d = self.dim;
        let [a, b, c, e] = std::array::from_fn(|i| {
            let p = (self.ids.len() * i + state[i]) * d;
            &self.input[p..p + d]
        });
        // Round once at the hidden layer, as in the training reference decoder.
        (0..d)
            .map(|j| (a[j] as f64 + b[j] as f64 + c[j] as f64 + e[j] as f64).max(0.) as f32)
            .collect()
    }
}

// Share prefix activations within one beam search, never across input sessions.
#[derive(Default)]
pub struct Scorer {
    cache: HashMap<State, (Vec<f32>, HashMap<usize, f64>)>,
}
impl Scorer {
    pub fn advance(&mut self, lm: &Model, mut state: State, word: &str) -> (State, f64) {
        let mut cost = 0.;
        let mut add = |id: usize| {
            let (h, known) = self
                .cache
                .entry(state)
                .or_insert_with(|| (lm.hidden(state), HashMap::new()));
            cost += *known.entry(id).or_insert_with(|| {
                let row = &lm.output[id * lm.dim..(id + 1) * lm.dim];
                let dot = h
                    .iter()
                    .zip(row)
                    .fold(lm.bias[id] as f64, |s, (&a, &b)| s + a as f64 * b as f64);
                lm.log_z - dot
                    + match id {
                        1 => 5.,
                        2 => 3.,
                        _ => 0.,
                    }
            });
            state.rotate_left(1);
            state[3] = id;
        };
        if word
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        {
            add(lm.id(word))
        } else {
            for c in word.chars() {
                add(lm.id(c.encode_utf8(&mut [0; 4])))
            }
        }
        (state, cost)
    }
}
