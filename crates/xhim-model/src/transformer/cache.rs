use super::{Node, Transformer};
use std::{borrow::Borrow, collections::HashMap};

/// Per-composition state. Dropping it releases the previous query's tokens
/// and activations. No shared mutable state, no cross-model reuse.
pub struct TransformerSession<M> {
    pub(super) model: M,
    pub(super) cache: Cache,
}

impl<M: Borrow<Transformer>> TransformerSession<M> {
    /// Discard the previous query on cancellation, commit or focus change.
    pub fn clear(&mut self) {
        self.cache = Cache {
            #[cfg(target_arch = "x86_64")]
            kernel: self.cache.kernel,
            ..Cache::default()
        };
    }

    /// Match by the complete token path, including BOS, context, and PAUSE.
    /// Works after an edit, a different order, or a greedy tokenizer change.
    pub fn score(&mut self, context: &str, candidates: &[&str]) -> Vec<[f64; 3]> {
        if candidates.is_empty() {
            self.clear();
            return vec![];
        }
        self.model
            .borrow()
            .predict(context, candidates, Some(&mut self.cache))
    }
}

#[derive(Default)]
pub(super) struct Cache {
    #[cfg(target_arch = "x86_64")]
    pub(super) kernel: super::quantized::Kernel,
    edges: HashMap<(usize, usize), usize>,
    reuse: Vec<Option<usize>>,
    pub(super) hidden: Vec<f32>,
    pub(super) qkv: Vec<Vec<f32>>,
}

impl Cache {
    pub(super) fn step(
        &mut self,
        nodes: &[Node],
        edges: HashMap<(usize, usize), usize>,
        layers: usize,
    ) -> Vec<usize> {
        self.qkv.resize_with(layers, Vec::new);
        self.reuse.clear();
        let mut fresh = vec![];
        for (i, node) in nodes.iter().enumerate() {
            let old = if i == 0 {
                (!self.hidden.is_empty()).then_some(0)
            } else {
                self.reuse[node.parent].and_then(|id| self.edges.get(&(id, node.token)).copied())
            };
            self.reuse.push(old);
            if old.is_none() {
                fresh.push(i);
            }
        }
        self.edges = edges;
        fresh
    }

    /// Keep the rows of this query in node order, dropping unseen branches.
    /// Only fresh nodes passed through the expensive projections.
    pub(super) fn combine(&self, previous: &[f32], new: &[f32], width: usize) -> Vec<f32> {
        let mut rows = Vec::with_capacity(self.reuse.len() * width);
        let mut incoming = new.chunks_exact(width);
        for old in &self.reuse {
            let values = if let Some(id) = old {
                &previous[id * width..][..width]
            } else {
                incoming.next().expect("one projection per fresh node")
            };
            rows.extend_from_slice(values);
        }
        rows
    }
}
