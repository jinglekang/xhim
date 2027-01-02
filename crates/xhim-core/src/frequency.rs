//! Scores for recalled model candidates and exact custom words.
use crate::{Candidate, Engine};
use std::{
    collections::HashMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// A delayed selection from another writer may arrive a few seconds out of order.
pub(crate) const CLOCK_TOLERANCE: i64 = 60;
const HALF_LIFE: f64 = 90. * 86400.;

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Weight {
    pub mass: f64,
    pub last: i64,
}

impl Weight {
    fn at(self, time: i64) -> f64 {
        self.mass * (-(time.saturating_sub(self.last).max(0) as f64) / HALF_LIFE).exp2()
    }

    pub fn selected(self, time: i64) -> Self {
        Self {
            mass: self.at(time) + 1.,
            last: if self.last > time.saturating_add(CLOCK_TOLERANCE) {
                time
            } else {
                time.max(self.last)
            },
        }
    }
}

// A preference transferred to a different phrase or context is weak evidence.
// Only repeated choices for the entire input can discount its original gap.
const TRANSFER_LIMIT: f64 = 1.2;
const PRIOR_PICKS: f64 = 4.;

fn bonus(mass: f64) -> f64 {
    0.75 * mass.ln_1p()
}

fn supported(engine: &Engine, code: &str, row: &Candidate, offsets: &[u8; 65]) -> bool {
    if code.len() == 2
        || row.text.contains(|c: char| c.is_ascii_alphabetic())
        || engine.has_direct_word(code, &row.text)
        || engine
            .lm
            .as_ref()
            .and_then(|lm| lm.word_score(code, &row.text))
            .is_some_and(|s| s >= 6.)
    {
        return true;
    }
    // Known words must cover the entire spelling. Consecutive pairs
    // can also support a phrase whose best segmentation ends in a single.
    code.len() > 4
        && ((!row.parts.is_empty() && row.parts.iter().all(|part| part.len() >= 4))
            || (0..=code.len() - 4).step_by(2).all(|i| {
                let pair = &row.text[offsets[i] as usize..offsets[i + 4] as usize];
                engine.has_direct_word(&code[i..i + 4], pair)
            }))
}

fn adjustment(
    best: f64,
    full: f64,
    gap: f64,
    single: bool,
    contextual: bool,
    supported: impl FnOnce() -> bool,
) -> f64 {
    let scale = if single { 0.5 } else { 1. };
    let ordinary = scale * bonus(best).min(TRANSFER_LIMIT);
    // A standalone character must not overturn a continuation such as
    // a question ending. Its gain stays strictly below the original gap.
    if contextual && single && gap > 0. {
        let gain = scale * bonus(full);
        return gap * gain / (gap + gain);
    }
    if full <= PRIOR_PICKS {
        return ordinary;
    }

    // Count the opening picks as the model's prior. Later choices reduce
    // the original gap as well as contributing a logarithmic preference.
    let trust = (full - PRIOR_PICKS) / (1. + full);
    if !contextual && supported() {
        scale * bonus(full) + trust * gap
    } else {
        // Split spellings and preferences carried into a new context can
        // narrow a large gap without overturning the contextual winner.
        ordinary + trust * (gap - ordinary).max(0.)
    }
}

// A letter stands for itself, a Han character consumes a complete syllable.
// Only learn mixed text when the Latin spelling matches the original keys.
pub(crate) const MAX_KEYS: usize = 16;
const INLINE: usize = 15;
const EXTENDED: usize = 1 + (MAX_KEYS * 5).div_ceil(8) + 2 * MAX_KEYS;

pub(crate) fn width(ch: char) -> Option<usize> {
    match ch {
        'a'..='z' | 'A'..='Z' => Some(1),
        '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' => Some(2),
        _ => None,
    }
}

// Lowercase keys use five bits each, followed by the exact UTF-16 spelling.
// Up to four Han characters fit inline. Lookups borrow the same bytes from
// a stack buffer, including for longer entries. No hash-only identities.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Pair {
    Short([u8; INLINE]),
    Long(Box<[u8; EXTENDED]>),
    // A zero tag separates full custom keys from both compact encodings.
    // A thin pointer keeps the hot key layout at 16 bytes. Pending and
    // recorded selections can share a long spelling.
    Custom(Arc<String>),
}

impl std::borrow::Borrow<[u8]> for Pair {
    fn borrow(&self) -> &[u8] {
        match self {
            Self::Short(bytes) => bytes,
            Self::Long(bytes) => bytes.as_slice(),
            Self::Custom(text) => text.as_bytes(),
        }
    }
}

impl std::hash::Hash for Pair {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let bytes: &[u8] = std::borrow::Borrow::borrow(self);
        bytes.hash(state);
    }
}

impl Pair {
    pub fn custom(code: &str, word: &str) -> Option<Self> {
        crate::words::validate(code, word).ok()?;
        let end = 2 + code.len() + word.len();
        if end <= INLINE {
            let mut bytes = [0; INLINE];
            bytes[1..1 + code.len()].copy_from_slice(code.as_bytes());
            bytes[2 + code.len()..end].copy_from_slice(word.as_bytes());
            return Some(Self::Short(bytes));
        }
        Some(Self::Custom(Arc::new(format!("\0{code}\0{word}"))))
    }

    pub fn stored(code: &str, word: &str) -> Option<Self> {
        Self::new(code, word).or_else(|| Self::custom(code, word))
    }

    pub fn new(code: &str, word: &str) -> Option<Self> {
        let mut bytes = [0; EXTENDED];
        let key = encode(code, word, &mut bytes)?;
        Some(if let Ok(short) = key.try_into() {
            Self::Short(short)
        } else {
            Self::Long(Box::new(bytes))
        })
    }
}

fn encode<'a>(code: &str, word: &str, buf: &'a mut [u8; EXTENDED]) -> Option<&'a [u8]> {
    if !(2..=MAX_KEYS).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let packed = code
        .bytes()
        .fold(0u128, |n, b| (n << 5) | u128::from(b - b'a'));
    let mut end = 1 + (code.len() * 5).div_ceil(8);
    buf[0] = code.len() as u8;
    buf[1..end].copy_from_slice(&packed.to_le_bytes()[..end - 1]);
    let mut pos = 0;
    let mut han = false;
    for ch in word.chars() {
        let step = width(ch)?;
        if step == 1 && !code.as_bytes().get(pos)?.eq_ignore_ascii_case(&(ch as u8)) {
            return None;
        }
        han |= step == 2;
        pos += step;
        if pos > code.len() {
            return None;
        }
        buf[end..end + 2].copy_from_slice(&(ch as u16).to_le_bytes());
        end += 2;
    }
    if !han || pos != code.len() {
        return None;
    }
    Some(if end <= INLINE { &buf[..INLINE] } else { buf })
}

// A small negative filter shared by all rows of a query. A bit identifies a
// recorded key length for its first two letters, never the spelling itself.
pub(crate) struct Lengths([u16; 26 * 26]);

impl Default for Lengths {
    fn default() -> Self {
        Self([0; 26 * 26])
    }
}

impl Lengths {
    fn index(code: &str) -> usize {
        let keys = code.as_bytes();
        usize::from(keys[0] - b'a') * 26 + usize::from(keys[1] - b'a')
    }

    pub fn insert(&mut self, code: &str) {
        // Arbitrary custom spellings do not participate in substring scoring.
        if !(2..=MAX_KEYS).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return;
        }
        self.0[Self::index(code)] |= 1 << (code.len() - 1);
    }

    fn matches(&self, code: &str) -> u16 {
        self.0[Self::index(code)] & (u16::MAX >> MAX_KEYS.saturating_sub(code.len()))
    }
}

#[derive(Default)]
pub(crate) struct Counts {
    pub entries: HashMap<Pair, Weight>,
    pub lengths: Lengths,
    // A different process can commit while our updates are still queued.
    pub pending: HashMap<Pair, usize>,
    pub pending_total: usize,
}

#[derive(Default)]
pub(crate) struct Frequencies {
    pub counts: RwLock<Counts>,
    revision: AtomicU64,
}

impl Frequencies {
    pub fn version(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn changed(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }

    /// A custom group has no model cost gap. Use the same decayed mass
    /// as ordinary selections, including any history from before it was saved.
    pub fn rank_custom(&self, code: &str, words: &mut [&str]) {
        if words.len() < 2 {
            return;
        }
        let counts = self.counts.read().unwrap();
        let time = now();
        words.sort_by_cached_key(|word| {
            let weight = Pair::stored(code, word)
                .and_then(|pair| counts.entries.get(&pair))
                .map_or(0., |weight| weight.at(time));
            // Non-negative finite floats have the same order as their bit patterns.
            std::cmp::Reverse(weight.to_bits())
        });
    }

    pub fn adjust(&self, engine: &Engine, code: &str, window: &str, rows: &mut [Candidate]) {
        if !(2..=64).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return;
        }
        let counts = self.counts.read().unwrap();
        if counts.entries.is_empty() {
            return;
        }
        // A single character is meaningful on its own, but should never vote
        // in every word containing the same syllable.
        let mut spans = [0u16; 64];
        let mut starts = 0u64;
        for start in 0..code.len() - 1 {
            let mut lengths = counts.lengths.matches(&code[start..]);
            if code.len() > 2 {
                lengths &= !2;
            }
            if lengths != 0 {
                spans[start] = lengths;
                starts |= 1 << start;
            }
        }
        if starts == 0 {
            return;
        }
        // Candidates are not sorted until after personalization. Compute the
        // reference before mutating any row, and only for a possible full hit.
        let first = if code.len() <= MAX_KEYS && spans[0] & (1 << (code.len() - 1)) != 0 {
            rows.iter()
                .map(|row| row.cost)
                .fold(f64::INFINITY, f64::min)
        } else {
            // Substring matches use only the bounded transfer bonus.
            0.
        };
        let time = now();
        for row in rows.iter_mut().filter(|row| row.kind == "exact") {
            let Some(offsets) = offsets(code, &row.text) else {
                continue;
            };
            let mut positions = starts;
            let mut best: f64 = 0.;
            let mut full = 0.;
            while positions != 0 {
                let start = positions.trailing_zeros() as usize;
                positions &= positions - 1;
                if offsets[start] == INVALID {
                    continue;
                }
                let mut lengths = spans[start];
                while lengths != 0 {
                    let end = start + lengths.trailing_zeros() as usize + 1;
                    lengths &= lengths - 1;
                    if offsets[end] == INVALID {
                        continue;
                    }
                    let word = &row.text[offsets[start] as usize..offsets[end] as usize];
                    let mut buf = [0; EXTENDED];
                    if let Some(key) = encode(&code[start..end], word, &mut buf)
                        && let Some(weight) = counts.entries.get(key)
                    {
                        let mass = weight.at(time);
                        best = best.max(mass);
                        if start == 0 && end == code.len() {
                            full = mass;
                        }
                    }
                }
            }
            // Overlaps and repetitions must not multiply a personal preference.
            if best > 0. {
                row.cost -= adjustment(
                    best,
                    full,
                    row.cost - first,
                    code.len() == 2,
                    !window.is_empty(),
                    || supported(engine, code, row, &offsets),
                );
            }
        }
    }
}

const INVALID: u8 = u8::MAX;

// Byte offset in the candidate at each legal key boundary. Start/end inside
// a syllable or English identifier cannot be used to match a personal word.
pub(crate) fn offsets(code: &str, text: &str) -> Option<[u8; 65]> {
    if code.len() > 64 {
        return None;
    }
    let mut result = [INVALID; 65];
    let mut key = 0;
    let mut latin = false;
    for (byte, ch) in text.char_indices() {
        let step = width(ch)?;
        if step == 1 && !code.as_bytes().get(key)?.eq_ignore_ascii_case(&(ch as u8)) {
            return None;
        }
        if !latin || step != 1 {
            result[key] = byte as u8;
        }
        latin = step == 1;
        key += step;
        if key > code.len() {
            return None;
        }
    }
    result[key] = text.len() as u8;
    (key == code.len()).then_some(result)
}

// A long composition is not a personal phrase. Compare only complete
// segments whose raw boundaries agree in both routes. Disjoint edits do
// not justify retaining the intervening text.
pub(crate) fn changed_span<'a>(
    code: &'a str,
    original: &Candidate,
    chosen: &'a Candidate,
) -> Option<(&'a str, &'a str)> {
    if original.kind != "exact" || chosen.kind != "exact" {
        return None;
    }
    let left = offsets(code, &original.text)?;
    let right = offsets(code, &chosen.text)?;
    let mut boundaries = [false; 65];
    let mut end = 0;
    for part in &original.parts {
        end += part.len();
        *boundaries.get_mut(end)? = true;
    }
    let mut start = 0;
    let mut changed: Option<std::ops::Range<usize>> = None;
    end = 0;
    for part in &chosen.parts {
        end += part.len();
        if !*boundaries.get(end)? || left[end] == INVALID || right[end] == INVALID {
            continue;
        }
        let before = &original.text[left[start] as usize..left[end] as usize];
        let after = &chosen.text[right[start] as usize..right[end] as usize];
        if before != after {
            match &mut changed {
                None => changed = Some(start..end),
                Some(span) if span.end == start => span.end = end,
                _ => return None,
            }
        }
        start = end;
    }
    let span = changed?;
    let word = &chosen.text[right[span.start] as usize..right[span.end] as usize];
    (start == code.len() && span.len() <= MAX_KEYS).then(|| (&code[span], word))
}

#[derive(Default)]
pub(crate) struct Preferences {
    pub temporary: HashMap<String, String>,
    pub frequencies: Option<Arc<Frequencies>>,
    pub version: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_keys_keep_the_frequency_budget_and_exact_identity() {
        assert!(size_of::<Pair>() <= 16);
        assert!(size_of::<(Pair, Weight)>() <= 32);
        assert_ne!(Pair::stored("lina", "Lina"), Pair::stored("lina", "lina"));
        assert_ne!(Pair::stored("ab", "c"), Pair::stored("a", "bc"));
        assert_ne!(Pair::stored("lina", "Lina"), Pair::stored("lina", "丽娜"));
        assert_ne!(
            Pair::stored("xh", "行鹤自定义短语甲"),
            Pair::stored("xh", "行鹤自定义短语乙")
        );
        assert_eq!(Pair::stored("lina", "丽娜"), Pair::new("lina", "丽娜"));
    }

    #[test]
    fn clock_rollback_restarts_decay_but_short_reordering_is_harmless() {
        let time = 1_000;
        let weight = Weight::default().selected(time + 365 * 86400);
        let reset = weight.selected(time);
        assert_eq!(reset.last, time);
        assert_eq!(reset.mass, 2.);
        assert_eq!(reset.at(time + HALF_LIFE as i64), 1.);
        assert_eq!(reset.selected(time - CLOCK_TOLERANCE).last, time);
    }

    #[test]
    fn accumulated_bonus_fades_and_does_not_reactivate_old_counts() {
        let mut w = Weight::default();
        for _ in 0..20 {
            w = w.selected(1);
        }
        assert!(bonus(w.at(1)) > bonus(4.));
        assert_eq!(w.at(1 + HALF_LIFE as i64), 10.);
        assert_eq!(w.selected(0).last, 1);
        let later = 1 + 12 * HALF_LIFE as i64;
        assert!(bonus(w.at(later)) < 0.01);
        assert!(w.selected(later).mass < 1.01);
    }
}
