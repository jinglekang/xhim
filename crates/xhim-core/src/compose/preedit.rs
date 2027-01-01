use super::{Candidate, Composition, Engine, is_code, split};
use crate::frequency;
use std::ops::Range;

/// A dictionary match that deliberately leaves keys for the next choice.
/// It never competes with a whole-input result in model evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct WordPrefix {
    pub text: String,
    pub(super) code: String,
}

/// One uncommitted input. All offsets are UTF-8 byte positions in the original keys.
/// Choices belong to occurrences, independently of session preferences and caches.
#[derive(Default)]
pub struct Preedit {
    keys: String,
    selection: Range<usize>,
    // The flag marks an explicitly chosen alternative, not a prefix or default.
    locks: Vec<(Range<usize>, Candidate, bool)>,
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
        self.locks.iter().map(|(r, row, _)| (r.clone(), row))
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
            self.locks.retain_mut(|(r, ..)| {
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
        let alternative = index > usize::from(result.promoted_pin)
            && row.kind == "exact"
            && range.len() <= frequency::MAX_KEYS;
        self.insert_lock(range, row.clone(), alternative);
        true
    }

    /// Return only the explicit choices that survived editing and commit.
    /// Prefix assembly has a separate learning path in the custom dictionary.
    pub fn alternatives<'a>(
        &'a self,
        engine: &Engine,
        result: &'a Composition,
        text: &str,
    ) -> Vec<(&'a str, &'a str)> {
        let mut selected = Vec::new();
        if self.is_local() || !self.keys.bytes().all(|b| b.is_ascii_lowercase()) {
            return selected;
        }
        let Some(active) = text
            .strip_prefix(&result.prefix)
            .and_then(|s| s.strip_suffix(&result.suffix))
        else {
            return selected;
        };
        if !self.locks.is_empty() {
            for (range, row, alternative) in &self.locks {
                if *alternative && (range != &result.active || row.text == active) {
                    let code = &self.keys[range.clone()];
                    if engine.exact_reading(code, &row.text) {
                        selected.push((code, row.text.as_str()));
                    }
                }
            }
            // Prefix picks belong to assembly. Do not count a locked
            // occurrence a second time when the caret ends on it.
            if self
                .locks
                .iter()
                .any(|(range, row, _)| *range == result.active || row.kind == "prefix")
            {
                return selected;
            }
        } else if result.active != (0..self.keys.len()) {
            return selected;
        }
        if self.keys.get(result.active.clone()) != Some(&result.code) {
            return selected;
        }
        let first = usize::from(result.promoted_pin);
        let Some(chosen) = result
            .items
            .iter()
            .skip(first + 1)
            .find(|row| row.kind == "exact" && row.text == active)
        else {
            return selected;
        };
        let code = result.code.as_str();
        let pair = if code.len() <= frequency::MAX_KEYS {
            Some((code, chosen.text.as_str()))
        } else {
            frequency::changed_span(code, &result.items[first], chosen)
        };
        if let Some((keys, word)) = pair
            && engine.exact_reading(keys, word)
        {
            selected.push((keys, word));
        }
        selected
    }

    /// Learn a single English word under its full spelling. An explicit pick
    /// can teach a model completion, but a shortcut must stay a shortcut.
    pub fn english_word(
        &self,
        engine: &Engine,
        result: &Composition,
        text: &str,
        picked: bool,
    ) -> bool {
        if !self.locks.is_empty()
            || !is_code(text)
            || !text.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return false;
        }
        if !picked {
            // Enter on "nihc" must not displace 你好. Accepting a contextual
            // default such as "AI" for "ai" also leaves the spelling alone.
            return self.keys == text
                && (text.bytes().any(|b| b.is_ascii_uppercase()) || !engine.lex.chinese_run(text));
        }
        self.keys.eq_ignore_ascii_case(text)
            || (text
                .get(..self.keys.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&self.keys))
                && result
                    .items
                    .iter()
                    .any(|row| row.kind == "predict" && row.text == text))
    }

    /// A whole word deliberately assembled from a locked start and a final pick.
    /// The surrounding document and any default-converted clauses are excluded.
    pub fn assembled_word(&self, engine: &Engine, result: &Composition, text: &str) -> bool {
        if self.locks.is_empty()
            || self.is_local()
            || result.active.end != self.keys.len()
            || !is_code(&self.keys)
            || !engine.matches_word(&self.keys, text)
        {
            return false;
        }
        let mut pos = 0;
        for (range, row, _) in &self.locks {
            if range.start != pos || !matches!(row.kind, "prefix" | "exact") {
                return false;
            }
            pos = range.end;
        }
        pos == result.active.start && !result.active.is_empty()
    }

    pub fn can_lock_prefix(&self, result: &Composition) -> bool {
        !self.is_local()
            && self.keys.get(result.active.clone()) == Some(&result.code)
            && self
                .locks
                .last()
                .is_none_or(|(r, ..)| r.end <= result.active.start)
    }

    pub fn lock_prefix(&mut self, result: &Composition, prefix: &WordPrefix) -> bool {
        if !self.can_lock_prefix(result)
            || !result.code.starts_with(&prefix.code)
            || prefix.code.len() >= result.code.len()
        {
            return false;
        }
        let len = prefix.code.len();
        self.insert_lock(
            result.active.start..result.active.start + len,
            Candidate {
                text: prefix.text.clone(),
                parts: vec![prefix.code.clone()],
                syllables: (0..len).step_by(2).map(|i| i..i + 2).collect(),
                kind: "prefix",
                cost: 0.,
            },
            false,
        );
        true
    }

    pub fn undo_prefix(&mut self, start: usize) -> bool {
        if !self.is_local()
            && self
                .locks
                .last()
                .is_some_and(|(r, row, _)| r.end == start && row.kind == "prefix")
        {
            self.locks.pop();
            return true;
        }
        false
    }

    fn insert_lock(&mut self, range: Range<usize>, row: Candidate, alternative: bool) {
        let start = self.locks.partition_point(|(r, ..)| r.end <= range.start);
        let end = self.locks.partition_point(|(r, ..)| r.start < range.end);
        self.locks.splice(start..end, [(range, row, alternative)]);
        self.selection = self.keys.len()..self.keys.len();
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
                e.locks.iter().any(|(r, ..)| {
                    r.start < selection.end && selection.start < r.end && *r != selection
                })
            });
        while offset < end {
            while locks.peek().is_some_and(|(r, ..)| r.end <= offset) {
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
