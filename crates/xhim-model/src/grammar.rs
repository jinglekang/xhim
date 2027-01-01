//! Conditional character and identifier frequencies in three independent domains.
use anyhow::{Result, ensure};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

const BLOCK: usize = 16;
const SPILL: u32 = 1 << 31;
const ABSENT: usize = usize::MAX;
type Counts = [f32; 4];

pub struct Grammar {
    domains: [Domain; 3],
    english: HashMap<String, u16>,
}

/// A positive probe is only weak evidence. It cannot add routes or change
/// the exact word/identifier counts used by the dictionary and case scorer.
struct Associations {
    triples: Vec<u8>,
    quads: Vec<u8>,
}

fn contains(table: &[u8], mut x: u64) -> bool {
    // Same unsigned mixing and multiply-high range reduction as training/recall/grams.py.
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    let lo = x as u32;
    let step = (x >> 32) as u32 | 1;
    (0..4).all(|i| {
        let hash = lo.wrapping_add(step.wrapping_mul(i));
        let slot = ((u64::from(hash) * (table.len() * 8) as u64) >> 32) as usize;
        table[slot >> 3] & (1 << (slot & 7)) != 0
    })
}

impl Associations {
    fn read(t: &SafeTensors) -> Result<Self> {
        let read = |order| {
            let data = t.tensor(&format!("grams.wiki.{order}.evidence"))?;
            ensure!(
                data.dtype() == Dtype::U8 && data.shape().len() == 1 && !data.data().is_empty(),
                "Invalid association index"
            );
            Ok::<_, anyhow::Error>(data.data().to_vec())
        };
        Ok(Self {
            triples: read(3)?,
            quads: read(4)?,
        })
    }
}

struct Domain {
    associations: Option<Associations>,
    roots: Vec<u32>,
    total: f32,
    levels: [Level; 3],
}

struct Level {
    base: Vec<u32>,
    delta: Vec<u8>,
    spill: Vec<u32>,
    labels: Vec<u16>,
    count: Vec<u8>,
}

fn integers(t: &SafeTensors, name: &str) -> Result<Vec<u32>> {
    let a = t.tensor(name)?;
    ensure!(a.dtype() == Dtype::U32, "Invalid offsets in {name}");
    Ok(a.data()
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect())
}

impl Level {
    fn read(t: &SafeTensors, name: &str, parents: usize) -> Result<Self> {
        let base = integers(t, &format!("{name}.base"))?;
        let spill = integers(t, &format!("{name}.spill"))?;
        let delta = t.tensor(&format!("{name}.delta"))?;
        let labels = t.tensor(&format!("{name}.labels"))?;
        let count = t.tensor(&format!("{name}.count"))?;
        ensure!(
            base.len() == parents / BLOCK + 1
                && delta.data().len() == base.len() * BLOCK
                && spill.len().is_multiple_of(BLOCK)
                && delta.dtype() == Dtype::U8
                && labels.dtype() == Dtype::U16
                && count.dtype() == Dtype::U8
                && labels.data().len() == count.data().len() * 2,
            "Invalid continuation table {name}"
        );
        let level = Self {
            base,
            spill,
            delta: delta.data().to_vec(),
            labels: labels
                .data()
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect(),
            count: count.data().to_vec(),
        };
        let mut prev = 0;
        for (i, &b) in level.base.iter().enumerate() {
            ensure!(
                b < SPILL || ((b - SPILL) as usize) < level.spill.len() / BLOCK,
                "Invalid spill offset"
            );
            for j in 0..BLOCK {
                let start = level.offset(i * BLOCK + j);
                ensure!(
                    start >= prev && start <= level.count.len(),
                    "Invalid child offset"
                );
                prev = start;
            }
        }
        ensure!(
            level.offset(0) == 0 && level.offset(parents) == level.count.len(),
            "Invalid table bounds"
        );
        Ok(level)
    }

    #[inline]
    fn offset(&self, i: usize) -> usize {
        let b = self.base[i / BLOCK];
        if b < SPILL {
            b as usize + self.delta[i] as usize
        } else {
            self.spill[(b - SPILL) as usize * BLOCK + i % BLOCK] as usize
        }
    }

    #[inline]
    fn find(&self, parent: usize, token: u16) -> usize {
        if parent >= self.delta.len() - 1 {
            return ABSENT;
        }
        let start = self.offset(parent);
        let items = &self.labels[start..self.offset(parent + 1)];
        match items.binary_search(&token) {
            Ok(i) => start + i,
            Err(_) => ABSENT,
        }
    }
}

impl Domain {
    fn read(t: &SafeTensors, name: &str) -> Result<Self> {
        let prefix = format!("grams.{name}");
        let roots = integers(t, &format!("{prefix}.roots"))?;
        ensure!(
            roots.len() == 65536 && roots[1] > 0 && roots[2] > 0,
            "Invalid n-gram roots"
        );
        let total = roots.iter().map(|&x| u64::from(x)).sum::<u64>() as f32;
        let pair = Level::read(t, &format!("{prefix}.2"), roots.len())?;
        let triple = Level::read(t, &format!("{prefix}.3"), pair.labels.len())?;
        let quad = Level::read(t, &format!("{prefix}.4"), triple.labels.len())?;
        Ok(Self {
            roots,
            total,
            levels: [pair, triple, quad],
            associations: (name == "wiki")
                .then(|| Associations::read(t))
                .transpose()?,
        })
    }

    fn score(&self, words: &[u16], complete: bool) -> f32 {
        let mut counts = [[0.; 4]; 66];
        let mut state = History::start(self);
        counts[0] = state.counts;
        let n = words.len() + usize::from(complete);
        for (i, t) in words.iter().copied().chain([2]).take(n).enumerate() {
            state.append(self, t);
            counts[i + 1] = state.counts;
        }
        if !complete {
            return state.cost;
        }
        // The same n-gram has the same occurrence count in both directions.
        // Read along diagonals to condition on the following words.
        let mut prev = [counts[n][0], 0., 0., 0.];
        let mut reverse = 0.;
        for i in (0..n).rev() {
            let mut f = [0.; 4];
            for j in 0..4.min(n + 1 - i) {
                f[j] = counts[i + j][j];
            }
            reverse += self.cost(f, prev);
            prev = f;
        }
        (state.cost + reverse) * 0.5
    }

    #[inline]
    fn cost(&self, f: Counts, prev: Counts) -> f32 {
        let mut p = (f[0] + 0.2) / (self.total + 3500.);
        for j in 1..4 {
            let h = prev[j - 1];
            if h == 0. {
                break;
            }
            let alpha = if j == 1 {
                (0.02 * h).min(500.) + 1.2 * h.sqrt() + 1.
            } else {
                let prior = (0.04 * h).min(100.) + 4.;
                // The encyclopedia drops many rare continuations. Keep a
                // shorter-context prior even when the prefix is frequent.
                if self.associations.is_some() {
                    prior.max(0.1 * h)
                } else {
                    prior
                }
            };
            p = (f[j] + alpha * p) / (h + alpha);
        }
        -p.ln()
    }
}

static FREQUENCIES: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|i| {
        if i < 16 {
            i as f32
        } else {
            16. * ((i as f32 - 16.) / 8.).exp2()
        }
    })
});

impl Grammar {
    pub fn read(t: &SafeTensors, words: &[String]) -> Result<Self> {
        ensure!(
            words.len() <= 18000 && words.iter().all(|w| !w.is_empty() && w.is_ascii()),
            "Invalid term labels"
        );
        let english = words
            .iter()
            .enumerate()
            .map(|(i, w)| (w.clone(), i as u16 + 32))
            .collect();
        let domains = [
            Domain::read(t, "wiki")?,
            Domain::read(t, "mdn")?,
            Domain::read(t, "talk")?,
        ];
        Ok(Self { domains, english })
    }

    /// Strongest observed two-character neighbor of a short Latin word.
    /// Counts are quantized and used only as capped evidence.
    pub fn collocation(&self, left: &str, key: &str, right: &str) -> f64 {
        let Some(&id) = self.english.get(key) else {
            return 0.;
        };
        let mut counts = 0.0_f32;
        let mut count = |a: u16, b: u16, c: u16| {
            for domain in &self.domains {
                let pair = domain.levels[0].find(a as usize, b);
                let tri = domain.levels[1].find(pair, c);
                if tri != ABSENT {
                    counts = counts.max(FREQUENCIES[domain.levels[1].count[tri] as usize]);
                }
            }
        };
        let han = |c: &char| ('一'..='鿿').contains(c);
        let mut right = right.chars().take_while(han);
        if let (Some(a), Some(b)) = (right.next(), right.next()) {
            count(id, a as u16, b as u16)
        }
        let mut left = left.chars().rev().take_while(han);
        if let (Some(a), Some(b)) = (left.next(), left.next()) {
            count(b as u16, a as u16, id)
        }
        f64::from(counts)
    }
    /// Exact retained n-grams only. A hit in the probabilistic backoff
    /// index is too weak to validate a spelling by itself.
    pub fn observed(&self, text: &str) -> f32 {
        let mut chars = text.encode_utf16();
        let Some(first) = chars.next() else {
            return 0.;
        };
        self.domains
            .iter()
            .map(|domain| {
                let mut id = first as usize;
                let mut n = 0;
                for c in chars.clone() {
                    if n == domain.levels.len() {
                        return 0.;
                    }
                    id = domain.levels[n].find(id, c);
                    if id == ABSENT {
                        return 0.;
                    }
                    n += 1;
                }
                if n == 0 {
                    0.
                } else {
                    FREQUENCIES[domain.levels[n - 1].count[id] as usize]
                }
            })
            .fold(0., f32::max)
    }

    pub fn tokens(&self, mut s: &str, words: &mut [u16]) -> usize {
        let mut n = 0;
        while let Some(c) = s.chars().next() {
            if n >= words.len() {
                return 0;
            }
            if c.is_ascii_alphabetic() {
                let len = s.bytes().take_while(u8::is_ascii_alphanumeric).count();
                words[n] = self
                    .english
                    .get(&s[..len].to_ascii_lowercase())
                    .copied()
                    .unwrap_or(3);
                s = &s[len..];
            } else if c.is_ascii_digit() {
                words[n] = 4;
                s = s.trim_start_matches(|c: char| c.is_ascii_digit());
            } else {
                words[n] = u16::try_from(c as u32).unwrap_or(0);
                s = &s[c.len_utf8()..];
            }
            n += 1;
        }
        n
    }
    /// Forward surprise of the next boundary, separate from the text itself.
    pub fn endpoint(&self, s: &str) -> [f64; 3] {
        let mut words = [0u16; 64];
        let n = self.tokens(s, &mut words);
        std::array::from_fn(|i| {
            let domain = &self.domains[i];
            let mut state = History::start(domain);
            for &token in &words[..n] {
                state.append(domain, token);
            }
            let content = state.cost;
            state.append(domain, 2);
            f64::from(state.cost - content)
        })
    }

    pub fn score(&self, s: &str, complete: bool) -> [f64; 3] {
        let mut words = [0u16; 64];
        let n = self.tokens(s, &mut words);
        std::array::from_fn(|i| self.domains[i].score(&words[..n], complete) as f64)
    }
}

#[derive(Clone, Copy)]
pub struct Prefix {
    bytes: usize,
    states: [History; 3],
}

#[derive(Clone, Copy)]
struct History {
    recent: u64,
    last: usize,
    pair: usize,
    triple: usize,
    counts: Counts,
    cost: f32,
}

impl History {
    fn start(domain: &Domain) -> Self {
        Self {
            last: 1,
            recent: 1,
            pair: ABSENT,
            triple: ABSENT,
            counts: [domain.roots[1] as f32, 0., 0., 0.],
            cost: 0.,
        }
    }

    #[inline]
    fn append(&mut self, domain: &Domain, t: u16) {
        let four = domain.levels[2].find(self.triple, t);
        self.triple = domain.levels[1].find(self.pair, t);
        self.pair = domain.levels[0].find(self.last, t);
        self.last = t as usize;
        let mut f = [domain.roots[self.last] as f32, 0., 0., 0.];
        for (j, id) in [self.pair, self.triple, four].into_iter().enumerate() {
            if id == ABSENT {
                break;
            }
            f[j + 1] = FREQUENCIES[domain.levels[j].count[id] as usize];
        }
        if let Some(index) = &domain.associations {
            self.recent = (self.recent << 16) | u64::from(t);
            // Restore only absent continuations. In either direction their
            // estimated counts must not exceed either overlapping context.
            let pair = self.counts[1].min(f[1]);
            if f[2] == 0. && pair > 0. && contains(&index.triples, self.recent & 0xffffffffffff) {
                f[2] = pair.min(4.);
            }
            if f[3] == 0.
                && self.recent >> 48 != 0
                && (self.counts[2] > 0. || f[2] > 0.)
                && contains(&index.quads, self.recent)
            {
                f[3] = self.counts[2].min(f[2]).min(6.);
                // A four-token match supported on at least one side also
                // contributes a bounded bonus when the other side is missing.
                self.cost -= 2.;
            }
        }
        self.cost += domain.cost(f, self.counts);
        self.counts = f;
    }
}

impl Grammar {
    pub fn start(&self) -> Prefix {
        Prefix {
            bytes: 0,
            states: std::array::from_fn(|i| History::start(&self.domains[i])),
        }
    }

    /// A path can extend a previous Latin token. Re-tokenize the joined
    /// identifier in that case. All other prefixes are already complete.
    pub fn extend(&self, mut prefix: Prefix, text: &str) -> (Prefix, [f64; 3]) {
        let at = prefix.bytes;
        if !text.is_char_boundary(at)
            || (at > 0
                && text.as_bytes()[at - 1].is_ascii_alphanumeric()
                && text
                    .as_bytes()
                    .get(at)
                    .is_some_and(u8::is_ascii_alphanumeric))
        {
            prefix = self.start();
        }
        let mut words = [0u16; 64];
        let n = self.tokens(&text[prefix.bytes..], &mut words);
        for (state, domain) in prefix.states.iter_mut().zip(&self.domains) {
            for &word in &words[..n] {
                state.append(domain, word);
            }
        }
        prefix.bytes = text.len();
        (prefix, prefix.states.map(|s| f64::from(s.cost)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use safetensors::tensor::{TensorView, serialize};

    #[test]
    fn association_probes_agree_with_training() {
        let table = [4, 2, 32, 1, 0, 3, 128, 0, 0, 0, 0, 0, 0, 0, 0, 0, 64, 0, 0];
        let key = |s: &str| s.encode_utf16().fold(0u64, |a, c| (a << 16) | u64::from(c));
        assert!(contains(&table, key("语气词")));
        assert!(contains(&table, key("联合开发")));
        assert!(!contains(&table, key("联和开发")));
    }

    #[test]
    fn empty_evidence_is_rejected_before_probing() {
        let t = TensorView::new(Dtype::U8, vec![0], &[]).unwrap();
        let bytes = serialize([("grams.wiki.3.evidence", t)], None).unwrap();
        let t = SafeTensors::deserialize(&bytes).unwrap();
        assert!(Associations::read(&t).is_err());
    }

    fn tiny() -> Grammar {
        let level = |n| Level {
            base: vec![0; n / BLOCK + 1],
            delta: vec![0; (n / BLOCK + 1) * BLOCK],
            spill: vec![],
            labels: vec![],
            count: vec![],
        };
        let domains = std::array::from_fn(|i| {
            let mut roots = vec![0; 65536];
            roots[1] = 10;
            roots[2] = 10;
            roots[3] = 4;
            roots[32] = 7;
            roots['用' as usize] = i as u32 + 1;
            let mut pairs = level(65536);
            pairs.labels.push('用' as u16);
            pairs.count.push(1);
            pairs.delta[2..BLOCK].fill(1);
            pairs.base[1..].fill(1);
            Domain {
                total: roots.iter().sum::<u32>() as f32,
                roots,
                levels: [pairs, level(1), level(0)],
                associations: None,
            }
        });
        Grammar {
            domains,
            english: HashMap::from([("git".into(), 32)]),
        }
    }

    #[test]
    fn pruned_high_order_continuations_keep_shorter_context_evidence() {
        let mut grammar = tiny();
        let domain = &mut grammar.domains[0];
        domain.associations = Some(Associations {
            triples: vec![0],
            quads: vec![0],
        });
        let token = [600., 300., 0., 0.];
        let short = domain.cost(token, [40000., 0., 0., 0.]);
        let long = domain.cost(token, [40000., 25000., 0., 0.]);
        // A missing triple retains at least one eleventh of the pair's probability.
        assert!(long > short && long - short <= 11.0_f32.ln() + 1e-5);
    }

    #[test]
    fn extending_a_latin_token_is_equivalent_to_full_scoring() {
        let grammar = tiny();
        let mut state = grammar.start();
        for text in ["用", "用G", "用Gi", "用Git", "用Git提交", "用Git提交了"] {
            let (next, score) = grammar.extend(state, text);
            assert_eq!(score, grammar.score(text, false));
            assert!(grammar.score(text, true).iter().all(|v| v.is_finite()));
            state = next;
        }
        let mut ids = [0; 4];
        assert_eq!(grammar.tokens("用Git17😀", &mut ids), 3);
        assert_eq!(ids[2], 0);
    }

    #[test]
    fn reject_out_of_range_spills_and_decreasing_offsets() {
        let check = |base: u32, delta: [u8; BLOCK]| {
            let bytes = base.to_le_bytes();
            let tensors = [
                (
                    "t.base",
                    TensorView::new(Dtype::U32, vec![1], &bytes).unwrap(),
                ),
                (
                    "t.spill",
                    TensorView::new(Dtype::U32, vec![0], &[]).unwrap(),
                ),
                (
                    "t.delta",
                    TensorView::new(Dtype::U8, vec![BLOCK], &delta).unwrap(),
                ),
                (
                    "t.labels",
                    TensorView::new(Dtype::U16, vec![1], &[1, 0]).unwrap(),
                ),
                (
                    "t.count",
                    TensorView::new(Dtype::U8, vec![1], &[2]).unwrap(),
                ),
            ];
            let buf = serialize(tensors, None).unwrap();
            Level::read(&SafeTensors::deserialize(&buf).unwrap(), "t", 3)
        };
        let mut delta = [1; BLOCK];
        delta[0] = 0;
        assert!(check(0, delta).is_ok());
        assert!(check(SPILL, delta).is_err());
        delta[2] = 0;
        assert!(check(0, delta).is_err());
    }
}
