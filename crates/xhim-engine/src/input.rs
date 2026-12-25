use std::ops::Range;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use xhim_core::{Choice, Composition, Engine, Preedit, RankedChoice, Session};
#[cfg(test)]
mod tests;

pub use xhim_ipc::PAGE;
const MAX_KEYS: usize = 256;

pub use xhim_ipc::Key;
pub enum Outcome {
    Preview,
    Commit(String),
    Cancel,
}

/// Separators are display-only. Editing and decoding always use the original ASCII keys.
#[derive(Default)]
pub struct Display {
    pub text: String,
    // UTF-16 caret offsets before and after a possible separator at each raw key.
    stops: Vec<Range<usize>>,
}

impl Display {
    fn new(edit: &Preedit, candidates: &Composition, index: usize) -> Self {
        let keys = edit.keys();
        let bytes = keys.as_bytes();
        let mut breaks = vec![false; keys.len() + 1];
        for span in candidates.syllables(index) {
            for pos in [span.start, span.end] {
                if pos > 0
                    && pos < bytes.len()
                    && bytes[pos - 1].is_ascii_alphanumeric()
                    && bytes[pos].is_ascii_alphanumeric()
                {
                    breaks[pos] = true;
                }
            }
        }
        let mut text = String::with_capacity(keys.len());
        let mut stops = Vec::with_capacity(keys.len() + 1);
        let mut units = 0;
        let mut pos = 0;
        // Moving into the composition exposes the original editable keys again.
        let mut prefixes = edit
            .locked()
            .filter(|(_, row)| !edit.is_local() && row.kind == "prefix")
            .peekable();
        while pos < bytes.len() {
            if let Some((range, row)) = prefixes.next_if(|(r, _)| r.start == pos) {
                stops.extend(range.clone().map(|_| units..units));
                text.push_str(&row.text);
                units += row.text.encode_utf16().count();
                pos = range.end;
                breaks[pos] = false;
                continue;
            }
            let before = units;
            if breaks[pos] {
                text.push('\'');
                units += 1;
            }
            stops.push(before..units);
            text.push(bytes[pos] as char);
            units += 1;
            pos += 1;
        }
        stops.push(units..units);
        Self { text, stops }
    }

    /// A caret stops before a separator. A selected run excludes separators at both ends.
    pub fn selection(&self, raw: Range<usize>) -> Range<usize> {
        let end = self.stops[raw.end].start;
        let start = if raw.is_empty() {
            end
        } else {
            self.stops[raw.start].end
        };
        start..end
    }
}

#[derive(Default)]
pub struct Input {
    session: Session,
    pub edit: Preedit,
    pub candidates: Composition,
    pub choices: Vec<RankedChoice>,
    undo_step: bool,
    pub display: Display,
    // Absolute rank. Paging and the highlighted row always refer to the same choice.
    pub highlighted: usize,
    pub cursor: usize,
    pub digits: bool,
    pub context: String,
}

impl Input {
    pub fn new(session: Session, context: String) -> Self {
        Self {
            session,
            context,
            ..Self::default()
        }
    }

    pub fn choice_text(&self, i: usize) -> Option<&str> {
        Some(match &self.choices.get(i)?.target {
            Choice::Whole(i) => &self.candidates.items[*i].text,
            Choice::Prefix(prefix) => &prefix.text,
        })
    }

    pub fn page(&self) -> usize {
        self.highlighted / PAGE
    }

    pub fn highlighted_whole(&self) -> Option<usize> {
        match &self.choices.get(self.highlighted)?.target {
            Choice::Whole(index) => Some(*index),
            Choice::Prefix(_) => None,
        }
    }

    fn update_display(&mut self) {
        self.display = Display::new(
            &self.edit,
            &self.candidates,
            self.highlighted_whole().unwrap_or(0),
        );
    }

    pub fn apply(&mut self, key: Key, engine: &Engine) -> Outcome {
        use Key::*;
        let span = self.edit.selection();
        let n = self.edit.keys().len();
        match key {
            Digits => {
                self.digits = !self.digits;
                return Outcome::Preview;
            }
            Cancel => return Outcome::Cancel,
            Literal | Toggle => return Outcome::Commit(self.edit.keys().into()),
            Step(next) | Page(next) => {
                let delta = if next { 1 } else { -1 };
                let last = self.choices.len().saturating_sub(1);
                let next = if matches!(key, Step(_)) {
                    self.highlighted.saturating_add_signed(delta).min(last)
                } else {
                    let page = self.page().saturating_add_signed(delta).min(last / PAGE);
                    if page == self.page() {
                        return Outcome::Preview;
                    }
                    page * PAGE
                };
                if next != self.highlighted {
                    self.highlighted = next;
                    self.update_display();
                }
                return Outcome::Preview;
            }
            Pick(_) | Confirm | Lock(false) => {
                let index = match key {
                    Pick(row) => self.page() * PAGE + row,
                    _ => self.highlighted,
                };
                let Some(choice) = self.choices.get(index) else {
                    return Outcome::Preview;
                };
                if !self.edit.can_target(&self.candidates) {
                    return Outcome::Preview;
                }
                match &choice.target {
                    Choice::Prefix(prefix) => {
                        self.undo_step = self.edit.lock_prefix(&self.candidates, prefix);
                    }
                    Choice::Whole(i)
                        if matches!(key, Pick(_) | Confirm) && !self.edit.is_local() =>
                    {
                        return Outcome::Commit(self.candidates.text(*i));
                    }
                    Choice::Whole(i) => {
                        self.edit.lock(&self.candidates, *i);
                        self.undo_step = false;
                    }
                }
            }
            Lock(true) => {
                self.edit.unlock_all();
                self.edit.select(n..n);
                self.undo_step = false;
            }
            Type(c) | Punctuation(c) => {
                if n - span.len() >= MAX_KEYS {
                    return Outcome::Preview;
                }
                self.edit.replace(span, &c.to_string());
                self.undo_step = false;
            }
            Erase(true)
                if self.undo_step && self.edit.undo_prefix(self.candidates.active.start) => {}
            Erase(back) => {
                self.undo_step = false;
                let mut remove = span;
                if remove.is_empty() {
                    if back {
                        remove.start = remove.start.saturating_sub(1);
                    } else {
                        remove.end = (remove.end + 1).min(n);
                    }
                }
                self.edit.replace(remove, "");
                if self.edit.keys().is_empty() {
                    return Outcome::Cancel;
                }
            }
            Move(vk, extend) => {
                self.undo_step = false;
                // Every accepted key occupies one ASCII byte and one UTF-16 unit.
                let anchor = if span.start == self.cursor {
                    span.end
                } else {
                    span.start
                };
                self.cursor = match VIRTUAL_KEY(vk as u16) {
                    VK_HOME => 0,
                    VK_END => n,
                    VK_LEFT if !extend && !span.is_empty() => span.start,
                    VK_RIGHT if !extend && !span.is_empty() => span.end,
                    VK_LEFT => self.cursor.saturating_sub(1),
                    _ => (self.cursor + 1).min(n),
                };
                let anchor = if extend { anchor } else { self.cursor };
                self.edit
                    .select(anchor.min(self.cursor)..anchor.max(self.cursor));
            }
        }
        if !matches!(key, Move(..)) {
            self.cursor = self.edit.selection().end;
        }
        self.candidates = self
            .session
            .compose_edit(engine, &self.edit, &self.context, false);
        self.highlighted = 0;
        self.choices = engine.choices(&self.edit, &self.candidates);
        self.update_display();
        Outcome::Preview
    }
}
