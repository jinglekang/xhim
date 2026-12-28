mod keys;
mod phonetic;
pub use keys::{Evidence, KeyModel};
mod gru;
mod review;
pub use review::Reviewer;
mod grammar;
use anyhow::{Context, Result, ensure};
pub use grammar::{Grammar, Prefix};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

mod topics;
pub use topics::Topics;

pub struct Language {
    pub topics: Topics,
    pub phonetic: phonetic::Phonetic,
    pub grammar: Grammar,
    pub reviewer: Reviewer,
    pub keys: KeyModel,
}

impl Language {
    pub fn read(bytes: &[u8]) -> Result<Self> {
        let tensors = SafeTensors::deserialize(bytes)?;
        let (_, h) = SafeTensors::read_metadata(bytes)?;
        let meta = h.metadata().as_ref().context("Missing language metadata")?;
        let terms: Vec<String> =
            serde_json::from_str(meta.get("english").context("Missing term dictionary")?)?;
        let alphabet = meta
            .get("characters")
            .context("Missing homophone dictionary")?;
        Ok(Self {
            topics: Topics::read(
                &tensors,
                meta.get("topics").context("Missing topic vocabulary")?,
            )?,
            phonetic: phonetic::Phonetic::read(&tensors, alphabet.chars().count() + 1)?,
            grammar: Grammar::read(&tensors, &terms)?,
            reviewer: Reviewer::read(&tensors, alphabet)?,
            keys: KeyModel::read(&tensors)?,
        })
    }
}

pub type State = [usize; 4];

const UNKNOWN: usize = 1;
const UNKNOWN_COST: f64 = 5.;

/// Limit the penalty for dictionary entries outside the short-context
/// vocabulary. Only the two most recent tokens belong to the word.
pub fn pair_cost(state: State, cost: f64, dictionary: f64) -> f64 {
    if state[2..].contains(&UNKNOWN) {
        cost.min(dictionary + UNKNOWN_COST)
    } else {
        cost
    }
}

pub struct Model {
    ids: HashMap<String, usize>,
    dim: usize,
    log_z: f64,
    input: Vec<f32>,
    output: Vec<f32>,
    bias: Vec<f32>,
    words: WordModel,
    homophones: HashMap<String, Vec<(String, usize)>>,
    homophone_weights: Vec<f32>,
}

/// Number of character positions encoded in the word tensor.
pub const WORD_POSITIONS: usize = 4;

// One embedding per (position, spelling, character). The training dictionary
// itself is never mapped into the host process.
struct WordModel {
    readings: HashMap<([u8; 2], char), usize>,
    dim: usize,
    weights: Vec<u8>,
    scales: Vec<f32>,
}

impl WordModel {
    fn read(t: &SafeTensors, metadata: &str) -> Result<Self> {
        let labels: Vec<String> = serde_json::from_str(metadata)?;
        let mut readings = HashMap::with_capacity(labels.len());
        for (i, label) in labels.iter().enumerate() {
            let (keys, text) = label.split_at_checked(2).context("Invalid reading")?;
            ensure!(
                keys.bytes().all(|b| b.is_ascii_lowercase()) && text.chars().count() == 1,
                "Invalid reading"
            );
            let key = (keys.as_bytes().try_into()?, text.chars().next().unwrap());
            ensure!(readings.insert(key, i).is_none(), "Duplicate reading");
        }
        let rows = WORD_POSITIONS * readings.len();
        let tensor = t.tensor("word.weight")?;
        let dim = *tensor.shape().get(1).context("Missing word dimension")?;
        ensure!(
            rows > 0
                && (1..=4096).contains(&dim)
                && tensor.dtype() == Dtype::I8
                && tensor.shape() == [rows, dim],
            "Invalid word weights"
        );
        let scales = floats(t, "word.scale", rows)?;
        ensure!(
            scales.iter().all(|s| *s > 0. && *s <= 1.),
            "Invalid word scale"
        );
        Ok(Self {
            readings,
            dim,
            weights: tensor.data().to_vec(),
            scales,
        })
    }

    fn score(&self, keys: &str, text: &str) -> Option<f64> {
        let n = keys.len() / 2;
        if !(2..=WORD_POSITIONS).contains(&n) || keys.len() != n * 2 || text.chars().count() != n {
            return None;
        }
        let mut slices: [&[u8]; WORD_POSITIONS] = [&[]; WORD_POSITIONS];
        let mut scale = 1.;
        for (i, (&key, ch)) in keys
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .zip(text.chars())
            .enumerate()
        {
            let row = i * self.readings.len() + self.readings.get(&(key, ch))?;
            let offset = row * self.dim;
            slices[i] = &self.weights[offset..offset + self.dim];
            scale *= self.scales[row] as f64;
        }
        // Four signed bytes fit in an i32 product, but summing them needs i64.
        let mut total = 0i64;
        for j in 0..self.dim {
            let mut product = 1i32;
            for row in &slices[..n] {
                product *= row[j] as i8 as i32;
            }
            total += product as i64;
        }
        Some(total as f64 * scale)
    }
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
            field("format")? == "xhim-neural-5gram-v9"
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
        let labels: Vec<String> = serde_json::from_str(field("homophones")?)?;
        ensure!(
            !labels.is_empty() && labels.windows(2).all(|w| w[0] < w[1]),
            "Invalid homophone labels"
        );
        let mut homophones = HashMap::<String, Vec<_>>::new();
        for (i, label) in labels.iter().enumerate() {
            let (keys, word) = label.split_at_checked(4).context("Invalid homophone")?;
            ensure!(
                keys.bytes().all(|b| b.is_ascii_lowercase()) && word.chars().count() == 2,
                "Invalid homophone"
            );
            homophones
                .entry(keys.to_owned())
                .or_default()
                .push((word.to_owned(), i));
        }
        ensure!(
            homophones.values().all(|words| words.len() >= 2),
            "Missing competing word"
        );
        Ok(Self {
            homophones,
            homophone_weights: matrix(&t, "homophone", labels.len(), dim)?,
            ids,
            dim,
            log_z,
            input: matrix(&t, "context", 4 * n, dim)?,
            output: matrix(&t, "output", n, dim)?,
            bias: floats(&t, "output.bias", n)?,
            words: WordModel::read(&t, field("readings")?)?,
        })
    }
    /// Evidence for a complete 2–4 syllable word, independent of sentence context.
    pub fn word_score(&self, keys: &str, text: &str) -> Option<f64> {
        self.words.score(keys, text)
    }
    /// Conditional logits share the frozen language model encoder. Compare
    /// only siblings of one reading, never different spellings or segments.
    pub fn homophone_scores(&self, keys: &str, context: &str, prefix: &str) -> Vec<(&str, f64)> {
        let Some(words) = self.homophones.get(keys) else {
            return Vec::new();
        };
        // The auxiliary layer was trained on contiguous Han spans only.
        let mut state = [0; 4];
        for (slot, ch) in state
            .iter_mut()
            .rev()
            .zip(prefix.chars().rev().chain(context.chars().rev()))
        {
            if !('一'..='鿿').contains(&ch) {
                break;
            }
            *slot = self.id(ch.encode_utf8(&mut [0; 4]));
        }
        if state[3] == 0 {
            return Vec::new();
        }
        let h = self.hidden(state);
        words
            .iter()
            .map(|(word, i)| {
                let offset = i * self.dim;
                let row = &self.homophone_weights[offset..offset + self.dim];
                let score = h.iter().zip(row).map(|(&a, &b)| a as f64 * b as f64).sum();
                (word.as_str(), score)
            })
            .collect()
    }

    pub fn id(&self, s: &str) -> usize {
        let fallback = match s.as_bytes().first() {
            Some(b'a'..=b'z' | b'A'..=b'Z') => 2,
            Some(b'0'..=b'9') => 3,
            _ => UNKNOWN,
        };
        let lowercase;
        let key = if s.bytes().any(|b| b.is_ascii_uppercase()) {
            lowercase = s.to_ascii_lowercase();
            &lowercase
        } else {
            s
        };
        self.ids.get(key).copied().unwrap_or(fallback)
    }
    fn tokens<'a>(&'a self, mut s: &'a str) -> impl Iterator<Item = usize> + 'a {
        std::iter::from_fn(move || {
            let ch = s.chars().next()?;
            let len = if ch.is_ascii_alphabetic() {
                s.bytes().take_while(u8::is_ascii_alphanumeric).count()
            } else if ch.is_ascii_digit() {
                s.bytes().take_while(u8::is_ascii_digit).count()
            } else {
                ch.len_utf8()
            };
            let (word, rest) = s.split_at(len);
            s = rest;
            Some(word)
        })
        .filter(|word| !word.trim().is_empty())
        .map(|word| self.id(word))
    }

    pub fn start(&self, context: &str) -> State {
        let mut state = [0; 4];
        for id in self.tokens(context) {
            state.rotate_left(1);
            state[3] = id;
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

fn unknown_cost(id: usize) -> f64 {
    match id {
        UNKNOWN => UNKNOWN_COST,
        2 => 3.,
        _ => 0.,
    }
}

// Independent accumulators let the compiler vectorize the frequent output
// projection without losing the precision used for near-tied paths.
fn dot(a: &[f32], b: &[f32]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let (left, tail_a) = a.as_chunks::<8>();
    let (right, tail_b) = b.as_chunks::<8>();
    let mut lanes = [0.; 8];
    for (x, y) in left.iter().zip(right) {
        for i in 0..8 {
            lanes[i] += x[i] as f64 * y[i] as f64;
        }
    }
    tail_a
        .iter()
        .zip(tail_b)
        .fold(lanes.iter().sum(), |v, (&x, &y)| v + x as f64 * y as f64)
}

#[test]
fn projection_handles_short_and_unaligned_vectors() {
    let a: Vec<_> = (0..385).map(|i| (i as f32 - 137.) / 29.).collect();
    let b: Vec<_> = a.iter().rev().copied().collect();
    for n in [1, 7, 8, 17, 384, 385] {
        let expected: f64 = a
            .iter()
            .zip(&b)
            .take(n)
            .map(|(&x, &y)| x as f64 * y as f64)
            .sum();
        assert!((dot(&a[..n], &b[..n]) - expected).abs() < 1e-9);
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
                lm.log_z - (lm.bias[id] as f64 + dot(h, row)) + unknown_cost(id)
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
