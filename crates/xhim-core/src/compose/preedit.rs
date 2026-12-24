use super::{Candidate, Composition, is_code, split};
use std::ops::Range;

/// One uncommitted input. All offsets are UTF-8 byte positions in the original keys.
/// Choices belong to occurrences, independently of session preferences and caches.
#[derive(Default)]
pub struct Preedit {
    keys: String,
    selection: Range<usize>,
    locks: Vec<(Range<usize>, Candidate)>,
}

impl Preedit {
    pub fn keys(&self) -> &str {
        &self.keys
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    /// An empty caret at the very end keeps the fast whole-input commit path.
    pub fn is_local(&self) -> bool {
        self.selection.start < self.keys.len()
    }

    pub fn can_target(&self, result: &Composition) -> bool {
        self.selection.is_empty() || self.selection == result.active
    }

    pub fn locked(&self) -> impl ExactSizeIterator<Item = (Range<usize>, &Candidate)> {
        self.locks.iter().map(|(r, row)| (r.clone(), row))
    }

    pub fn unlock_all(&mut self) {
        self.locks.clear();
    }

    pub fn select(&mut self, range: Range<usize>) -> bool {
        if self.keys.get(range.clone()).is_none() {
            return false;
        }
        self.selection = range;
        true
    }

    /// Replace a known span. Insertions at a lock boundary belong to its neighbour.
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        if self.keys.get(range.clone()).is_none() {
            return false;
        }
        let end = range.start + text.len();
        if !range.is_empty() || !text.is_empty() {
            self.locks.retain_mut(|(r, _)| {
                if r.start >= range.end {
                    *r = r.start - range.end + end..r.end - range.end + end;
                    true
                } else {
                    r.end <= range.start
                }
            });
            self.keys.replace_range(range, text);
        }
        self.selection = end..end;
        true
    }

    /// Synchronize a native text control that reports only the resulting buffer.
    /// Use both carets before falling back to a minimal diff, e.g. deleting one of
    /// two identical consecutive words must not move the other word's lock.
    pub fn sync(&mut self, keys: &str, selection: Range<usize>) -> bool {
        if keys.get(selection.clone()).is_none() {
            return false;
        }
        if self.keys != keys {
            let old = self.keys.as_str();
            let before = self.selection.clone();
            let caret = selection.end;
            let tail = keys.len() - caret;
            let matching_end = old
                .len()
                .checked_sub(tail)
                .filter(|&end| old.get(end..) == Some(&keys[caret..]));
            let start = before.start.min(caret);
            let (start, end, next) = if let Some(end) = matching_end
                && end >= before.end
                && old.get(..start) == keys.get(..start)
            {
                (start, end, caret)
            } else {
                let start = old
                    .chars()
                    .zip(keys.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a.len_utf8())
                    .sum::<usize>();
                let tail = old[start..]
                    .chars()
                    .rev()
                    .zip(keys[start..].chars().rev())
                    .take_while(|(a, b)| a == b)
                    .map(|(a, _)| a.len_utf8())
                    .sum::<usize>();
                (start, old.len() - tail, keys.len() - tail)
            };
            self.replace(start..end, &keys[start..next]);
        }
        self.selection = selection;
        true
    }

    /// Confirm one occurrence and return the caret to the end for continued typing.
    pub fn lock(&mut self, result: &Composition, index: usize) -> bool {
        let Some(row) = result.items.get(index) else {
            return false;
        };
        let range = result.active.clone();
        if range.is_empty()
            || !self.can_target(result)
            || self.keys.get(range.clone()) != Some(&result.code)
            || result.parts(index).concat() != self.keys
        {
            return false;
        }
        let start = self.locks.partition_point(|(r, _)| r.end <= range.start);
        let end = self.locks.partition_point(|(r, _)| r.start < range.end);
        self.locks.splice(start..end, [(range, row.clone())]);
        self.selection = self.keys.len()..self.keys.len();
        true
    }
}

pub(super) struct Chunk<'a> {
    pub range: Range<usize>,
    pub code: bool,
    pub locked: Option<&'a Candidate>,
}

/// Split at exact user selections and confirmed word boundaries before applying
/// the decoder's per-query limit. Never split a protected literal at the caret.
pub(super) fn chunks<'a>(raw: &str, edit: Option<&'a Preedit>) -> (Vec<Chunk<'a>>, Option<usize>) {
    let selection = edit.map_or(raw.len()..raw.len(), Preedit::selection);
    let mut out = Vec::new();
    let mut locks = edit.into_iter().flat_map(Preedit::locked).peekable();
    let mut offset = 0;
    let mut selected = None;
    for (end, code) in split(raw) {
        let selecting = code
            && offset <= selection.start
            && selection.end <= end
            && is_code(&raw[selection.clone()])
            && !edit.is_some_and(|e| {
                e.locks.iter().any(|(r, _)| {
                    r.start < selection.end && selection.start < r.end && *r != selection
                })
            });
        while offset < end {
            while locks.peek().is_some_and(|(r, _)| r.end <= offset) {
                locks.next();
            }
            let mut next = end;
            let mut locked = None;
            if let Some((r, row)) = locks.peek()
                && r.start < end
            {
                if r.start == offset {
                    next = r.end;
                    locked = Some(*row);
                } else {
                    next = r.start;
                }
            }
            if selecting && offset == selection.start {
                selected = Some(out.len());
                next = selection.end;
            } else if selecting && offset < selection.start {
                next = next.min(selection.start);
            }
            if code && locked.is_none() {
                next = next.min(offset + 64);
            }
            out.push(Chunk {
                range: offset..next,
                code: code || locked.is_some(),
                locked,
            });
            offset = next;
        }
    }
    let caret = selection.start;
    let active = selected
        .or_else(|| {
            out.iter()
                .rposition(|c| c.code && c.range.start < caret && caret <= c.range.end)
        })
        .or_else(|| out.iter().position(|c| c.code && c.range.start == caret))
        .or_else(|| out.iter().rposition(|c| c.code && c.range.end < caret))
        .or_else(|| out.iter().position(|c| c.code));
    (out, active)
}
