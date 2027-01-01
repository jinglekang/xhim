//! Batched, causal candidate scoring over a prefix tree. Only the requested
//! continuations and two boundary logits are evaluated at the tied output layer.
mod cache;
#[cfg(target_arch = "x86_64")]
mod quantized;

use super::floats;
use anyhow::{Context, Result, ensure};
use cache::Cache;
pub use cache::TransformerSession;
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

const HEAD: usize = 64;
const BOS: usize = 1;
const END: usize = 2;
const PAUSE: usize = 3;
const UNKNOWN: usize = 4;
const LATIN: usize = 5;
const NUMBER: usize = 6;
const SPECIAL: [&str; 8] = [
    "<pad>", "<bos>", "<end>", "<pause>", "<unk>", "<latin>", "<number>", "<break>",
];

struct Matrix {
    width: usize,
    weights: Vec<i8>,
    row_sums: Vec<i32>,
    scales: Vec<f32>,
    bias: Vec<f32>,
}

impl Matrix {
    fn compute_row_sums(weights: &[i8], width: usize) -> Vec<i32> {
        weights
            .chunks_exact(width)
            .map(|row| row.iter().map(|&v| i32::from(v)).sum())
            .collect()
    }

    fn read(t: &SafeTensors, name: &str, rows: usize, width: usize, bias: bool) -> Result<Self> {
        let key = format!("{name}.weight");
        let tensor = t.tensor(&key)?;
        ensure!(
            tensor.dtype() == Dtype::I8 && tensor.shape() == [rows, width],
            "Invalid matrix {key}"
        );
        let scales = floats(t, &format!("{key}.scale"), rows)?;
        ensure!(scales.iter().all(|s| *s > 0.), "Invalid scales for {key}");
        let weights: Vec<i8> = tensor.data().iter().map(|&x| x as i8).collect();
        let row_sums = Self::compute_row_sums(&weights, width);
        Ok(Self {
            width,
            weights,
            row_sums,
            scales,
            bias: if bias {
                floats(t, &format!("{name}.bias"), rows)?
            } else {
                vec![0.; rows]
            },
        })
    }

    fn row(&self, id: usize) -> &[i8] {
        &self.weights[id * self.width..(id + 1) * self.width]
    }

    fn logit(&self, x: &[f32], id: usize) -> f32 {
        let mut sums = [0.; 8];
        for (a, b) in x
            .as_chunks::<8>()
            .0
            .iter()
            .zip(self.row(id).as_chunks::<8>().0)
        {
            for i in 0..8 {
                sums[i] += a[i] * b[i] as f32;
            }
        }
        sums.iter().sum::<f32>() * self.scales[id] + self.bias[id]
    }

    fn run(&self, input: &[f32], out: &mut [f32]) {
        let rows = self.scales.len();
        assert!(self.width.is_multiple_of(8));
        assert!(input.len().is_multiple_of(self.width));
        assert_eq!(out.len(), input.len() / self.width * rows);
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: runtime feature check and whole rows of 8-wide tiles.
            unsafe {
                self.batched(input, out);
            }
            return;
        }
        for (x, y) in input
            .chunks_exact(self.width)
            .zip(out.chunks_exact_mut(rows))
        {
            for (i, v) in y.iter_mut().enumerate() {
                *v = self.logit(x, i);
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn batched(&self, input: &[f32], out: &mut [f32]) {
        use std::arch::x86_64::*;
        // Share each eight-weight conversion across eight independent nodes.
        // Accumulating in float avoids narrowing or saturating activation pairs.
        let rows = self.scales.len();
        let d = self.width;
        for (x, y) in input.chunks(8 * d).zip(out.chunks_mut(8 * rows)) {
            let n = x.len() / d;
            let p = x.as_ptr();
            // A short final tile reuses the last valid input row. Discard
            // the surplus lanes so no padding is needed in the model.
            let offsets: [usize; 8] = std::array::from_fn(|i| i.min(n - 1) * d);
            for (i, row) in self.weights.chunks_exact(d).enumerate() {
                let mut sum = [_mm256_setzero_ps(); 8];
                for j in (0..d).step_by(8) {
                    // SAFETY: each load stays within its row, including the
                    // last 8 elements. Both load intrinsics allow unaligned data.
                    unsafe {
                        let bytes = _mm_loadu_si64(row.as_ptr().add(j).cast());
                        let w = _mm256_cvtepi32_ps(_mm256_cvtepi8_epi32(bytes));
                        for k in 0..8 {
                            let a = _mm256_loadu_ps(p.add(offsets[k] + j));
                            sum[k] = _mm256_fmadd_ps(a, w, sum[k]);
                        }
                    }
                }
                let mut tmp = [0.; 8];
                for (dst, group) in tmp
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(sum.as_chunks::<4>().0)
                {
                    let left = _mm256_hadd_ps(group[0], group[1]);
                    let right = _mm256_hadd_ps(group[2], group[3]);
                    let both = _mm256_hadd_ps(left, right);
                    let dot =
                        _mm_add_ps(_mm256_castps256_ps128(both), _mm256_extractf128_ps(both, 1));
                    let values =
                        _mm_fmadd_ps(dot, _mm_set1_ps(self.scales[i]), _mm_set1_ps(self.bias[i]));
                    // SAFETY: each destination chunk contains exactly four f32 values.
                    unsafe { _mm_storeu_ps(dst.as_mut_ptr(), values) };
                }
                for k in 0..n {
                    y[k * rows + i] = tmp[k];
                }
            }
        }
    }
}

struct Norm {
    scale: Vec<f32>,
    bias: Vec<f32>,
}

impl Norm {
    fn read(t: &SafeTensors, key: &str, width: usize) -> Result<Self> {
        Ok(Self {
            scale: floats(t, &format!("{key}.weight"), width)?,
            bias: floats(t, &format!("{key}.bias"), width)?,
        })
    }

    fn apply(&self, src: &[f32], dest: &mut [f32]) {
        let d = self.scale.len();
        for (x, y) in src.chunks_exact(d).zip(dest.chunks_exact_mut(d)) {
            let mean = x.iter().sum::<f32>() / d as f32;
            let variance = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / d as f32;
            let gain = (variance + 1e-5).sqrt().recip();
            for (((o, v), s), b) in y.iter_mut().zip(x).zip(&self.scale).zip(&self.bias) {
                *o = (v - mean) * gain * s + b;
            }
        }
    }
}

// The [11/10] Padé approximation of tanh lets the compiler vectorize the
// feed-forward gate. Clamp its argument where the f32 gate has saturated.
fn gelu(values: &mut [f32]) {
    for x in values {
        let v = x.clamp(-6., 6.);
        let t = 0.797_884_6 * (v + 0.044715 * v * v * v);
        let z = t * t;
        let p = ((((z + 2_145.) * z + 675_675.) * z + 64_324_260.) * z + 1_964_187_225.) * z
            + 13_749_310_575.;
        let q = ((((66. * z + 45_045.) * z + 7_567_560.) * z + 413_513_100.) * z + 6_547_290_750.)
            * z
            + 13_749_310_575.;
        *x *= 0.5 * (1. + (t * p / q).clamp(-1., 1.));
    }
}

struct Block {
    attention_norm: Norm,
    qkv: Matrix,
    projection: Matrix,
    ffn_norm: Norm,
    expand: Matrix,
    reduce: Matrix,
}

impl Block {
    fn read(t: &SafeTensors, index: usize, d: usize, ff: usize) -> Result<Self> {
        let name = format!("transformer.blocks.{index}");
        Ok(Self {
            attention_norm: Norm::read(t, &format!("{name}.attention_norm"), d)?,
            qkv: Matrix::read(t, &format!("{name}.qkv"), 3 * d, d, false)?,
            projection: Matrix::read(t, &format!("{name}.projection"), d, d, false)?,
            ffn_norm: Norm::read(t, &format!("{name}.ffn_norm"), d)?,
            expand: Matrix::read(t, &format!("{name}.expand"), ff, d, true)?,
            reduce: Matrix::read(t, &format!("{name}.reduce"), d, ff, true)?,
        })
    }
}

struct Node {
    token: usize,
    parent: usize,
    depth: usize,
}

struct PrefixTree {
    nodes: Vec<Node>,
    edges: HashMap<(usize, usize), usize>,
    leaves: Vec<(usize, usize)>,
}

fn attention(nodes: &[Node], fresh: &[usize], qkv: &[f32], out: &mut [f32], d: usize) {
    let mut probabilities = [0.; 64];
    let mut path = [0; 64];
    for (&i, row) in fresh.iter().zip(out.chunks_exact_mut(d)) {
        let mut next = i;
        let n = nodes[i].depth + 1;
        for j in (0..n).rev() {
            path[j] = next * 3 * d;
            next = nodes[next].parent;
        }
        for (head, y) in row.as_chunks_mut::<HEAD>().0.iter_mut().enumerate() {
            let offset = head * HEAD;
            let q = &qkv[i * 3 * d + offset..][..HEAD];
            let mut max = f32::NEG_INFINITY;
            for (p, &base) in probabilities[..n].iter_mut().zip(&path) {
                let k = &qkv[base + d + offset..][..HEAD];
                let mut dot = [0.; 8];
                for (a, b) in q.as_chunks::<8>().0.iter().zip(k.as_chunks::<8>().0) {
                    for j in 0..8 {
                        dot[j] += a[j] * b[j];
                    }
                }
                *p = dot.iter().sum::<f32>() / (HEAD as f32).sqrt();
                max = max.max(*p);
            }
            let mut z = 0.;
            for p in &mut probabilities[..n] {
                *p = (*p - max).exp();
                z += *p;
            }
            y.fill(0.);
            for (p, &base) in probabilities[..n].iter().zip(&path) {
                let v = &qkv[base + 2 * d + offset..][..HEAD];
                let scale = p / z;
                for (a, b) in y.iter_mut().zip(v) {
                    *a += scale * b;
                }
            }
        }
    }
}

pub struct Transformer {
    tokenizer: Tokenizer,
    embedding: Matrix,
    position: Vec<f32>,
    blocks: Vec<Block>,
    norm: Norm,
    log_z: f32,
}

const ASCII_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
const CASED_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

struct Tokenizer {
    ids: HashMap<Box<str>, usize>,
    spell_ascii: bool,
    cased: bool,
}

impl Tokenizer {
    fn new(vocab: Vec<Box<str>>) -> Result<Self> {
        let count = vocab.len();
        let cased = vocab
            .iter()
            .any(|word| word.bytes().any(|b| b.is_ascii_uppercase()));
        let alphabet = if cased {
            CASED_ALPHABET
        } else {
            ASCII_ALPHABET
        };
        let spell_ascii = vocab[count.saturating_sub(alphabet.len())..]
            .iter()
            .map(|token| token.as_bytes())
            .eq(alphabet.as_bytes().as_chunks::<1>().0);
        ensure!(
            !cased || spell_ascii,
            "Cased transformer vocabulary requires the full ASCII suffix"
        );
        let ids: HashMap<_, _> = vocab
            .into_iter()
            .enumerate()
            .map(|(i, key)| (key, i))
            .collect();
        ensure!(
            ids.len() == count && !ids.contains_key(""),
            "Duplicate or empty transformer token"
        );
        Ok(Self {
            ids,
            spell_ascii,
            cased,
        })
    }

    fn encode(&self, mut s: &str) -> Vec<usize> {
        let ids = &self.ids;
        let mut tokens = vec![];
        while let Some(c) = s.chars().next() {
            let (len, fallback) = if ('一'..='鿿').contains(&c) {
                // Contiguous Han phrases only. Keep mixed text boundaries intact.
                let bytes = s
                    .chars()
                    .take(3)
                    .take_while(|c| ('一'..='鿿').contains(c))
                    .count()
                    * c.len_utf8();
                let mut len = bytes;
                while len > c.len_utf8() && !ids.contains_key(&s[..len]) {
                    len -= c.len_utf8();
                }
                (len, UNKNOWN)
            } else if c.is_ascii_alphabetic() {
                (
                    s.bytes().take_while(u8::is_ascii_alphanumeric).count(),
                    LATIN,
                )
            } else if c.is_ascii_digit() {
                (s.bytes().take_while(u8::is_ascii_digit).count(), NUMBER)
            } else {
                s = &s[c.len_utf8()..];
                continue;
            };
            let lower;
            let word = if fallback == LATIN && !self.cased {
                lower = s[..len].to_ascii_lowercase();
                lower.as_str()
            } else {
                &s[..len]
            };
            let id = ids.get(word);
            // When the complete alphabet is present as the vocabulary suffix, numeric
            // runs use digits, and unknown Latin runs use individual symbols.
            if self.spell_ascii && (fallback == NUMBER || (fallback == LATIN && id.is_none())) {
                tokens.extend((0..word.len()).map(|i| ids[&word[i..i + 1]]));
            } else {
                tokens.push(id.copied().unwrap_or(fallback));
            }
            s = &s[len..];
        }
        tokens
    }

    fn prior(&self, s: &str) -> Vec<usize> {
        let s = s.trim_end_matches([' ', '\t']);
        let stripped = s.strip_suffix(['，', ',', '；', ';', '：', ':']);
        let body = stripped.unwrap_or(s);
        let tail = body
            .rsplit(|c: char| {
                !(('一'..='鿿').contains(&c)
                    || c.is_ascii_alphanumeric()
                    || matches!(c, ' ' | '\t'))
            })
            .next()
            .unwrap_or_default();
        let mut tokens = self.encode(tail);
        tokens.drain(..tokens.len().saturating_sub(12));
        if stripped.is_some() && !tokens.is_empty() {
            tokens.push(PAUSE);
        }
        tokens
    }
}

impl Transformer {
    /// Inference requires a complete deployment. Training checkpoints can
    /// still be scored separately while fitting the four global coefficients.
    pub fn deployed(bytes: &[u8]) -> Result<(Self, [f64; 4])> {
        let (_, header) = SafeTensors::read_metadata(bytes)?;
        let fields = header.metadata().as_ref().context("Missing metadata")?;
        let fusion =
            serde_json::from_str(fields.get("fusion").context("Missing sentence fusion")?)?;
        Self::validate_fusion(&fusion)?;
        let model = Self::read(
            &SafeTensors::deserialize(bytes)?,
            fields
                .get("transformer")
                .context("Missing Transformer metadata")?,
        )?;
        Ok((model, fusion))
    }

    pub fn validate_fusion(weights: &[f64; 4]) -> Result<()> {
        ensure!(
            weights.iter().all(|x| x.is_finite())
                && weights[0] > 0.
                && weights[1] > 0.
                && weights[2] >= 0.,
            "Invalid sentence fusion coefficients"
        );
        Ok(())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (_, header) = SafeTensors::read_metadata(bytes)?;
        let metadata = header
            .metadata()
            .as_ref()
            .and_then(|items| items.get("transformer"))
            .context("Missing Transformer metadata")?;
        Self::read(&SafeTensors::deserialize(bytes)?, metadata)
    }

    fn read(t: &SafeTensors, metadata: &str) -> Result<Self> {
        let mut meta: serde_json::Value = serde_json::from_str(metadata)?;
        let dim = |k: &str| -> Result<usize> {
            Ok(usize::try_from(
                meta[k]
                    .as_u64()
                    .with_context(|| format!("Missing transformer {k}"))?,
            )?)
        };
        let d = dim("width")?;
        let layers = dim("layers")?;
        let length = dim("length")?;
        let log_z = meta["log_z"]
            .as_f64()
            .context("Missing transformer normalization")? as f32;
        ensure!(
            (HEAD..=1024).contains(&d)
                && d.is_multiple_of(HEAD)
                && (1..=32).contains(&layers)
                && (2..=64).contains(&length)
                && log_z.is_finite(),
            "Invalid transformer dimensions"
        );
        let vocab: Vec<Box<str>> = serde_json::from_value(meta["vocab"].take())?;
        let count = vocab.len();
        ensure!(
            (SPECIAL.len() + 1..=65536).contains(&count)
                && vocab
                    .iter()
                    .take(SPECIAL.len())
                    .map(AsRef::as_ref)
                    .eq(SPECIAL),
            "Invalid transformer vocabulary"
        );
        let tokenizer = Tokenizer::new(vocab)?;
        let p = t.tensor("transformer.position")?;
        ensure!(
            p.dtype() == Dtype::F32 && p.shape() == [length, d],
            "Invalid transformer position"
        );
        let position: Vec<_> = p
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        ensure!(
            position.iter().all(|x| x.is_finite()),
            "Invalid transformer position"
        );
        let mut embedding = Matrix::read(t, "transformer.embedding", count, d, false)?;
        embedding.bias = floats(t, "transformer.bias", count)?;
        let ff = t
            .tensor("transformer.blocks.0.expand.weight")?
            .shape()
            .first()
            .copied()
            .context("Missing transformer expansion dimension")?;
        ensure!(
            ff == 3 * d || ff == 4 * d,
            "Invalid transformer expansion dimension"
        );
        let blocks = (0..layers)
            .map(|i| Block::read(t, i, d, ff))
            .collect::<Result<_>>()?;
        Ok(Self {
            tokenizer,
            embedding,
            position,
            blocks,
            norm: Norm::read(t, "transformer.norm", d)?,
            log_z,
        })
    }

    fn forward(&self, nodes: &[Node], fresh: &[usize], mut cache: Option<&mut Cache>) -> Vec<f32> {
        if fresh.is_empty() {
            return Vec::new();
        }
        let d = self.embedding.width;
        let n = fresh.len() * d;
        #[cfg(target_arch = "x86_64")]
        let kernel = cache
            .as_deref()
            .map_or(quantized::Kernel::Float, |c| c.kernel);
        let run = |m: &Matrix, x: &[f32], y: &mut [f32]| {
            #[cfg(target_arch = "x86_64")]
            kernel.run(m, x, y);
            #[cfg(not(target_arch = "x86_64"))]
            m.run(x, y);
        };
        let mut state = vec![0.; n];
        for (&idx, y) in fresh.iter().zip(state.chunks_exact_mut(d)) {
            let node = &nodes[idx];
            let scale = self.embedding.scales[node.token];
            let pos = &self.position[node.depth * d..][..d];
            for ((v, w), p) in y.iter_mut().zip(self.embedding.row(node.token)).zip(pos) {
                *v = *w as f32 * scale + p;
            }
        }
        let mut normalized = vec![0.; n];
        let mut buffer = vec![0.; self.blocks[0].reduce.width * fresh.len()];
        let mut temp = vec![0.; n];
        for (layer, block) in self.blocks.iter().enumerate() {
            block.attention_norm.apply(&state, &mut normalized);
            run(&block.qkv, &normalized, &mut buffer[..3 * n]);
            let qkv = if let Some(prev) = cache.as_deref_mut() {
                prev.qkv[layer] = prev.combine(&prev.qkv[layer], &buffer[..3 * n], 3 * d);
                &prev.qkv[layer][..]
            } else {
                &buffer[..3 * n]
            };
            attention(nodes, fresh, qkv, &mut temp, d);
            run(&block.projection, &temp, &mut normalized);
            for (x, y) in state.iter_mut().zip(&normalized) {
                *x += y;
            }
            block.ffn_norm.apply(&state, &mut normalized);
            run(&block.expand, &normalized, &mut buffer);
            gelu(&mut buffer);
            run(&block.reduce, &buffer, &mut temp);
            for (x, y) in state.iter_mut().zip(&temp) {
                *x += y;
            }
        }
        self.norm.apply(&state, &mut normalized);
        normalized
    }

    /// Number of candidate tokens scored, after applying the position limit.
    pub fn token_count(&self, text: &str) -> usize {
        self.tokenizer
            .encode(text)
            .len()
            .min(self.position.len() / self.embedding.width - 1)
    }

    /// A separate cache for a single series of keystrokes.
    fn session(&self) -> TransformerSession<&Self> {
        TransformerSession {
            model: self,
            cache: Cache::default(),
        }
    }

    /// Optional approximate path. Choose a kernel once per composition so
    /// cached prefixes never mix different activation representations.
    pub fn quantized_session(&self) -> TransformerSession<&Self> {
        #[cfg(target_arch = "x86_64")]
        {
            let mut session = self.session();
            session.cache.kernel = quantized::Kernel::detect();
            session
        }
        #[cfg(not(target_arch = "x86_64"))]
        self.session()
    }

    /// A composition owns its cache and borrows no host or engine state.
    pub fn shared_session(self: &std::sync::Arc<Self>) -> TransformerSession<std::sync::Arc<Self>> {
        TransformerSession {
            model: self.clone(),
            cache: self.quantized_session().cache,
        }
    }

    /// [recall, content, log-sum of the two boundaries, token count].
    /// Use exactly the same columns for fitting, evaluation and live input.
    pub fn features(&self, text: &str, recall: f64, [body, end, pause]: [f64; 3]) -> [f64; 4] {
        [
            recall,
            body,
            Self::boundary(end, pause),
            self.token_count(text) as f64,
        ]
    }

    pub fn boundary(end: f64, pause: f64) -> f64 {
        end.min(pause) - (-(end - pause).abs()).exp().ln_1p()
    }

    /// Explicit AVX2 measurement on CPUs that also support AVX-VNNI.
    /// Unsupported hardware returns None instead of timing a fallback.
    #[cfg(test)]
    fn avx2_session(&self) -> Option<TransformerSession<&Self>> {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            let mut session = self.session();
            session.cache.kernel = quantized::Kernel::Avx2;
            return Some(session);
        }
        None
    }

    fn tree(&self, context: &str, candidates: &[&str]) -> PrefixTree {
        let context = self.tokenizer.prior(context);
        let d = self.embedding.width;
        let capacity = self.position.len() / d - 1;
        let mut nodes = vec![Node {
            token: BOS,
            parent: 0,
            depth: 0,
        }];
        let mut edges = HashMap::new();
        let mut leaves = Vec::with_capacity(candidates.len());
        for &candidate in candidates {
            let body = self.tokenizer.encode(candidate);
            let body = &body[body.len().saturating_sub(capacity)..];
            let prefix = &context[context.len().saturating_sub(capacity - body.len())..];
            let mut parent = 0;
            for &token in prefix.iter().chain(body) {
                parent = *edges.entry((parent, token)).or_insert_with(|| {
                    let id = nodes.len();
                    nodes.push(Node {
                        token,
                        parent,
                        depth: nodes[parent].depth + 1,
                    });
                    id
                });
            }
            leaves.push((parent, body.len()));
        }
        PrefixTree {
            nodes,
            edges,
            leaves,
        }
    }

    /// Approximate negative log likelihood of content, END and PAUSE.
    /// Context tokens are conditioning only; siblings never attend each other.
    #[cfg(test)]
    fn score(&self, context: &str, candidates: &[&str]) -> Vec<[f64; 3]> {
        self.predict(context, candidates, None)
    }

    fn predict(
        &self,
        context: &str,
        candidates: &[&str],
        cache: Option<&mut Cache>,
    ) -> Vec<[f64; 3]> {
        if candidates.is_empty() {
            return vec![];
        }
        let PrefixTree {
            nodes,
            edges,
            leaves,
        } = self.tree(context, candidates);
        let d = self.embedding.width;
        let uncached;
        let hidden = if let Some(prev) = cache {
            let fresh = prev.step(&nodes, edges, self.blocks.len());
            let new = self.forward(&nodes, &fresh, Some(prev));
            prev.hidden = prev.combine(&prev.hidden, &new, d);
            &prev.hidden
        } else {
            uncached = self.forward(&nodes, &(0..nodes.len()).collect::<Vec<_>>(), None);
            &uncached
        };
        let cost = |node: usize, token: usize| {
            f64::from(self.log_z - self.embedding.logit(&hidden[node * d..][..d], token))
        };
        leaves
            .into_iter()
            .map(|(leaf, n)| {
                let mut prev = leaf;
                let mut sum = 0.;
                for _ in 0..n {
                    let node = &nodes[prev];
                    sum += cost(node.parent, node.token);
                    // An out-of-vocabulary symbol represents a class of many
                    // characters, not the probability of this particular one.
                    if node.token == UNKNOWN {
                        sum += super::UNKNOWN_COST;
                    }
                    prev = node.parent;
                }
                [sum, cost(leaf, END), cost(leaf, PAUSE)]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vocab() -> Vec<Box<str>> {
        SPECIAL
            .into_iter()
            .chain(["甲", "乙", "github", "42"])
            .map(Into::into)
            .collect()
    }
    fn tokenizer() -> Tokenizer {
        Tokenizer::new(vocab()).unwrap()
    }

    pub(super) fn matrix(rows: usize, width: usize) -> Matrix {
        let weights: Vec<i8> = (0..width * rows).map(|i| (i * 53) as i8).collect();
        let row_sums = Matrix::compute_row_sums(&weights, width);
        Matrix {
            width,
            weights,
            row_sums,
            scales: (0..rows).map(|i| 0.0001 * (i % 7 + 1) as f32).collect(),
            bias: (0..rows).map(|i| (i % 11) as f32 / 20.).collect(),
        }
    }

    #[test]
    fn signed_weights_match_scalar_on_partial_tiles() {
        let m = matrix(17, HEAD);
        let inputs: Vec<_> = (0..HEAD * 16).map(|i| (i as f32).sin()).collect();
        for n in 1..=16 {
            let mut out = vec![0.; 17 * n];
            m.run(&inputs[..n * HEAD], &mut out);
            for (offset, &actual) in out.iter().enumerate() {
                let expected = m.logit(
                    inputs.as_chunks::<HEAD>().0.get(offset / 17).unwrap(),
                    offset % 17,
                );
                assert!((actual - expected).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn deployed_model_requires_every_fusion_coefficient() {
        assert!(Transformer::validate_fusion(&[0.4, 0.5, 0.5, -0.15]).is_ok());
        for invalid in [
            [0., 0.5, 0.5, 0.],
            [0.5, -1., 0.5, 0.],
            [0.5, 0.5, -0.1, 0.],
            [0.5, 0.5, 0., f64::NAN],
        ] {
            assert!(Transformer::validate_fusion(&invalid).is_err());
        }
        assert!(Transformer::deployed(b"not a checkpoint").is_err());
    }

    #[test]
    fn gelu_matches_tanh_including_saturated_gate() {
        let mut values: Vec<_> = (-1600..=1600).map(|i| i as f32 / 100.).collect();
        let inputs = values.clone();
        gelu(&mut values);
        for (x, y) in inputs.into_iter().zip(values) {
            let expected = 0.5 * x * (1. + (0.797_884_6 * (x + 0.044715 * x * x * x)).tanh());
            assert!((y - expected).abs() < 3e-6);
        }
    }

    #[test]
    fn tokenizer_and_history_keep_only_the_conditioning_clause() {
        let tokenizer = tokenizer();
        assert_eq!(
            tokenizer.encode("甲GitHub42，乙 github 42 X9 34丙"),
            [8, LATIN, 9, 10, 11, LATIN, NUMBER, UNKNOWN]
        );
        assert_eq!(tokenizer.prior("甲。乙，\t"), [9, PAUSE]);
        assert_eq!(tokenizer.prior("甲，乙"), [9]);
        assert!(tokenizer.prior("甲。").is_empty());
        assert_eq!(tokenizer.prior("甲乙乙乙乙乙乙乙乙乙乙乙乙"), [9; 12]);
    }

    #[test]
    fn tokenizer_prefers_longest_han_match_and_respects_boundaries() {
        let mut tokenizer = tokenizer();
        for (id, word) in [(12, "甲乙"), (13, "甲乙丙"), (14, "乙甲"), (15, "丙丁")] {
            tokenizer.ids.insert(word.into(), id);
        }
        assert_eq!(tokenizer.encode("甲乙丙乙甲甲乙"), [13, 14, 12]);
        assert_eq!(tokenizer.encode("甲乙丙丁"), [13, UNKNOWN]);
        assert_eq!(
            tokenizer.encode("甲乙丙GitHub丙丁42甲乙"),
            [13, 10, 15, 11, 12]
        );
        assert_eq!(
            tokenizer.encode("甲 乙，丙\t丁甲！乙"),
            [8, 9, UNKNOWN, UNKNOWN, 8, 9]
        );
        assert_eq!(tokenizer.prior("甲。甲乙丙乙甲，"), [13, 14, PAUSE]);
    }

    #[test]
    fn ascii_suffix_spells_digits_and_unknown_english_only() {
        let mut v = vocab();
        v.extend(
            ASCII_ALPHABET
                .chars()
                .map(|c| c.to_string().into_boxed_str()),
        );
        let tokenizer = Tokenizer::new(v).unwrap();
        assert!(tokenizer.spell_ascii);
        // 42 is in the word table, but standalone numbers use digits.
        assert_eq!(
            tokenizer.encode("GitHub 42 X9 34GitHub甲"),
            [10, 42, 40, 35, 47, 41, 42, 10, 8]
        );
        assert_eq!(
            tokenizer.encode("GITHUB42"),
            [18, 20, 31, 19, 32, 13, 42, 40]
        );
        assert_eq!(
            tokenizer.prior("乙。GITHUB42，"),
            [18, 20, 31, 19, 32, 13, 42, 40, PAUSE]
        );
    }

    fn cased_vocab(suffix: &str) -> Vec<Box<str>> {
        let mut v = vocab();
        v.push("GitHub".into());
        v.extend(suffix.chars().map(|c| c.to_string().into_boxed_str()));
        v
    }

    #[test]
    fn cased_words_and_unknown_letters_retain_their_spelling() {
        let tokenizer = Tokenizer::new(cased_vocab(CASED_ALPHABET)).unwrap();
        let ids = &tokenizer.ids;
        assert_eq!(
            tokenizer.encode("甲GitHub github Xx9 42乙"),
            [
                8, 12, 10, ids["X"], ids["x"], ids["9"], ids["4"], ids["2"], 9
            ]
        );
        assert_eq!(
            tokenizer.prior("乙。GITHUB，"),
            [
                ids["G"], ids["I"], ids["T"], ids["H"], ids["U"], ids["B"], PAUSE
            ]
        );
    }

    #[test]
    fn cased_vocabulary_requires_complete_ordered_ascii_fallback() {
        for suffix in [
            "",
            ASCII_ALPHABET,
            &CASED_ALPHABET.replace('Z', ""),
            &CASED_ALPHABET[1..],
        ] {
            assert!(Tokenizer::new(cased_vocab(suffix)).is_err());
        }
        let mut v = cased_vocab(CASED_ALPHABET);
        let n = v.len();
        v.swap(n - 2, n - 1);
        assert!(Tokenizer::new(v).is_err());
    }

    pub(super) fn sample_model(expansion: usize) -> Transformer {
        let norm = || Norm {
            scale: vec![1.; HEAD],
            bias: vec![0.; HEAD],
        };
        Transformer {
            tokenizer: tokenizer(),
            embedding: matrix(vocab().len(), HEAD),
            position: (0..HEAD * 8).map(|i| (i as f32).cos() * 0.1).collect(),
            blocks: vec![Block {
                attention_norm: norm(),
                qkv: matrix(3 * HEAD, HEAD),
                projection: matrix(HEAD, HEAD),
                ffn_norm: norm(),
                expand: matrix(expansion * HEAD, HEAD),
                reduce: matrix(HEAD, expansion * HEAD),
            }],
            norm: norm(),
            log_z: 9.,
        }
    }

    #[test]
    fn sibling_prefixes_and_conditioning_do_not_change_individual_scores() {
        let model = sample_model(4);
        assert_eq!(model.token_count("甲乙GitHub 42甲"), 5);
        assert_eq!(model.token_count("甲甲甲甲甲甲甲甲"), 7);
        assert!(model.score("甲", &[]).is_empty());
        let candidates = [
            "甲乙",
            "甲甲",
            "甲",
            "乙",
            "甲乙",
            "乙甲甲甲甲甲甲甲",
            "甲甲甲甲甲甲甲",
        ];
        let scores = model.score("丙。乙，", &candidates);
        let reversed: Vec<_> = candidates.iter().rev().copied().collect();
        let mut reversed = model.score("乙，", &reversed);
        reversed.reverse();
        assert_eq!(scores, reversed);
        for (i, word) in candidates.iter().enumerate() {
            assert_eq!(scores[i], model.score("乙，", &[word])[0]);
        }
        assert_eq!(scores[0], scores[4]);
        assert_eq!(scores[5], scores[6]);
        assert_ne!(scores[0], scores[1]);
        assert_ne!(scores[0], model.score("", &[candidates[0]])[0]);
    }

    #[test]
    fn cache_follows_paths_after_edits_and_segmentation_changes() {
        let mut model = sample_model(3);
        model.tokenizer.ids.insert("甲乙".into(), 12);
        model.tokenizer.ids.insert("甲乙乙".into(), 13);
        model.embedding = matrix(model.tokenizer.ids.len(), HEAD);
        let candidates = [
            "甲",
            "甲乙",
            "甲乙乙",
            "甲乙乙甲",
            "乙甲",
            "乙甲甲甲甲甲甲甲",
            "甲甲甲甲甲甲甲",
        ];
        assert_eq!(model.token_count("甲乙乙甲乙"), 2);
        let mut session = model.session();
        let mut quantized = model.quantized_session();
        for (ctx, words) in [
            ("乙，", &candidates[..2]),
            ("乙，", &candidates[..]),
            ("乙，", &candidates[1..3]),
            ("甲，", &candidates[..6]),
            ("", &candidates[3..]),
            ("", &candidates[..3]),
            ("", &candidates[..3]),
            ("", &candidates[..0]),
            ("乙，", &candidates[..]),
        ] {
            assert_eq!(session.score(ctx, words), model.score(ctx, words));
            assert_eq!(
                quantized.score(ctx, words),
                model.quantized_session().score(ctx, words)
            );
        }
    }

    #[test]
    fn reject_invalid_dimensions_and_duplicate_tokens_before_loading_weights() {
        let tensors = SafeTensors::deserialize(b"\x02\0\0\0\0\0\0\0{}").unwrap();
        let mut vocab = SPECIAL.to_vec();
        vocab.push(SPECIAL[0]);
        let mut meta =
            serde_json::json!({"width":63,"length":32,"layers":1,"log_z":9.,"vocab":vocab});
        let error = |value: &serde_json::Value| {
            Transformer::read(&tensors, &value.to_string())
                .err()
                .unwrap()
                .to_string()
        };
        assert!(error(&meta).contains("dimensions"));
        meta["width"] = serde_json::json!(64);
        assert!(error(&meta).contains("Duplicate"));
    }
}
