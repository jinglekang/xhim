//! Personal scores only apply to exact, already recalled short Chinese candidates.
use crate::Candidate;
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

    fn bonus(self, time: i64) -> f64 {
        (0.75 * self.at(time).ln_1p()).min(1.2)
    }
}

// Eight ASCII keys followed by up to four BMP Han characters. No per-entry
// strings or per-candidate allocations on the typing path.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Pair([u8; 8], [u16; 4]);

impl Pair {
    pub fn new(code: &str, word: &str) -> Option<Self> {
        if !matches!(code.len(), 4 | 6 | 8) || !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let mut pair = Self([0; 8], [0; 4]);
        pair.0[..code.len()].copy_from_slice(code.as_bytes());
        let mut chars = word.chars();
        for slot in &mut pair.1[..code.len() / 2] {
            let ch = chars.next()?;
            if !matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}') {
                return None;
            }
            *slot = ch as u16;
        }
        chars.next().is_none().then_some(pair)
    }
}

#[derive(Default)]
pub(crate) struct Counts {
    pub entries: HashMap<Pair, Weight>,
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

    pub fn adjust(&self, code: &str, rows: &mut [Candidate]) {
        if !matches!(code.len(), 4 | 6 | 8) {
            return;
        }
        let counts = self.counts.read().unwrap();
        if counts.entries.is_empty() {
            return;
        }
        let time = now();
        for row in rows {
            if row.kind == "exact"
                && let Some(pair) = Pair::new(code, &row.text)
                && let Some(weight) = counts.entries.get(&pair)
            {
                row.cost -= weight.bonus(time);
            }
        }
    }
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
    fn bounded_bonus_fades_and_does_not_reactivate_old_counts() {
        let mut w = Weight::default();
        for _ in 0..20 {
            w = w.selected(1);
        }
        assert_eq!(w.bonus(1), 1.2);
        assert_eq!(w.at(1 + HALF_LIFE as i64), 10.);
        assert_eq!(w.selected(0).last, 1);
        let later = 1 + 12 * HALF_LIFE as i64;
        assert!(w.bonus(later) < 0.01);
        assert!(w.selected(later).mass < 1.01);
    }
}
