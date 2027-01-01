//! Lookup tables for the phonetic pruning model.
use anyhow::{Result, ensure};
use safetensors::{Dtype, SafeTensors};

const WIDTH: usize = 60;

pub struct Reviewer {
    ids: Vec<u16>,
    pub(crate) groups: Vec<[u16; WIDTH]>,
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
        Ok(Self { ids, groups })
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
}

pub(crate) fn code(a: u8, b: u8) -> usize {
    usize::from(a - b'a') * 26 + usize::from(b - b'a') + 1
}
