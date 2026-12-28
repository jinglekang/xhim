use anyhow::{Context, Result, ensure};
use safetensors::{Dtype, SafeTensors};
use std::collections::HashMap;

pub struct Topics {
    words: HashMap<[char; 2], usize>,
    vectors: Vec<u8>,
    width: usize,
}

impl Topics {
    pub(super) fn read(tensors: &SafeTensors, vocabulary: &str) -> Result<Self> {
        let vectors = tensors.tensor("topic.weight")?;
        let [size, width] = *vectors.shape() else {
            anyhow::bail!("Invalid topic matrix")
        };
        ensure!(
            vectors.dtype() == Dtype::I8
                && size > 0
                && vocabulary.chars().count() == 2 * size
                && (1..=256).contains(&width),
            "Invalid topic vectors"
        );
        let mut chars = vocabulary.chars();
        let mut words = HashMap::with_capacity(size);
        for i in 0..size {
            let pair = [
                chars.next().context("Missing topic word")?,
                chars.next().context("Incomplete topic word")?,
            ];
            ensure!(words.insert(pair, i).is_none(), "Duplicate topic word");
        }
        Ok(Self {
            words,
            vectors: vectors.data().to_vec(),
            width,
        })
    }

    fn vector(&self, word: &str) -> Option<&[u8]> {
        let mut chars = word.chars();
        let start = self.words.get(&[chars.next()?, chars.next()?])? * self.width;
        chars
            .next()
            .is_none()
            .then(|| &self.vectors[start..start + self.width])
    }

    /// The training vectors have unit length and a common INT8 scale.
    pub fn similarity(&self, left: &str, right: &str) -> Option<f64> {
        let a = self.vector(left)?;
        let b = self.vector(right)?;
        let dot: i32 = a
            .iter()
            .zip(b)
            .map(|(&a, &b)| (a as i8 as i32) * (b as i8 as i32))
            .sum();
        Some((dot as f64 / (127. * 127.)).clamp(-1., 1.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use safetensors::tensor::{TensorView, serialize};

    #[test]
    fn lookup_validates_two_character_ids_and_signed_int8_rows() {
        let matrix = TensorView::new(Dtype::I8, vec![2, 2], &[127, 0, 129, 0]).unwrap();
        let bytes = serialize([("topic.weight", matrix)], None).unwrap();
        let tensors = SafeTensors::deserialize(&bytes).unwrap();
        let topics = Topics::read(&tensors, "甲乙丙丁").unwrap();
        assert_eq!(topics.similarity("甲乙", "甲乙"), Some(1.));
        assert_eq!(topics.similarity("甲乙", "丙丁"), Some(-1.));
        for term in ["甲", "甲乙丙", "甲丁"] {
            assert_eq!(topics.similarity(term, "丙丁"), None);
        }
        for words in ["甲乙甲乙", "甲乙丙", "甲乙丙丁戊"] {
            assert!(Topics::read(&tensors, words).is_err());
        }
        let matrix = TensorView::new(Dtype::U8, vec![2, 2], &[127, 0, 129, 0]).unwrap();
        let bytes = serialize([("topic.weight", matrix)], None).unwrap();
        assert!(Topics::read(&SafeTensors::deserialize(&bytes).unwrap(), "甲乙丙丁").is_err());
    }
}
