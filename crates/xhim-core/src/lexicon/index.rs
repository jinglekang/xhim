use anyhow::{Result, ensure};
use serde::Deserialize;

// Both boundaries of a group come from consecutive offsets. The last pair
// points one past the last key byte and the last word id.
#[derive(Deserialize)]
#[cfg_attr(any(test, feature = "lexicon-build"), derive(serde::Serialize))]
pub(crate) struct Table {
    pub(super) keys: String,
    pub(super) starts: Vec<(u32, u32)>,
    pub(super) ids: Vec<u32>,
}

impl Table {
    pub(super) fn validate(&self, size: usize) -> Result<()> {
        ensure!(
            self.keys.is_ascii()
                && self.starts.first() == Some(&(0, 0))
                && self.starts.last()
                    == Some(&(self.keys.len().try_into()?, self.ids.len().try_into()?))
                && self
                    .starts
                    .windows(2)
                    .all(|s| s[0].0 < s[1].0 && s[0].1 < s[1].1)
                && self.ids.iter().all(|&id| (id as usize) < size),
            "Invalid lexicon table offsets"
        );
        ensure!(
            (1..self.len()).all(|i| self.key(i - 1) < self.key(i)),
            "Unsorted lexicon keys"
        );
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.starts.len() - 1
    }

    fn key(&self, i: usize) -> &str {
        &self.keys[self.starts[i].0 as usize..self.starts[i + 1].0 as usize]
    }

    pub(super) fn group(&self, i: usize) -> (&str, &[u32]) {
        (
            self.key(i),
            &self.ids[self.starts[i].1 as usize..self.starts[i + 1].1 as usize],
        )
    }

    pub(super) fn find(&self, key: &str) -> Option<usize> {
        let mut lo = 0;
        let mut hi = self.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.key(mid).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    pub(crate) fn get(&self, key: &str) -> Option<&[u32]> {
        self.find(key).map(|i| self.group(i).1)
    }

    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.find(key).is_some()
    }
}

// A word occurs in several lists. Its text and exact f64 cost live here once.
#[derive(Deserialize, Default)]
#[cfg_attr(any(test, feature = "lexicon-build"), derive(serde::Serialize))]
pub(super) struct Pool {
    pub(super) text: String,
    pub(super) rows: Vec<(u32, u32)>, // end byte, cost id
    pub(super) costs: Vec<f64>,
}

impl Pool {
    pub(super) fn validate(&self) -> Result<()> {
        let mut start = 0;
        for &(end, cost) in &self.rows {
            ensure!(
                end > start
                    && self.text.is_char_boundary(end as usize)
                    && (cost as usize) < self.costs.len(),
                "Invalid lexicon word reference"
            );
            start = end;
        }
        ensure!(
            start as usize == self.text.len() && self.costs.iter().all(|c| c.is_finite()),
            "Invalid lexicon word pool"
        );
        Ok(())
    }

    pub(super) fn get(&self, id: u32) -> (&str, f64) {
        let i = id as usize;
        let start = if i == 0 { 0 } else { self.rows[i - 1].0 };
        let (end, cost) = self.rows[i];
        (
            &self.text[start as usize..end as usize],
            self.costs[cost as usize],
        )
    }
}
