use std::ops::Range;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use xhim_core::{ChinesePunctuation, Composition, Engine, Preedit, Session};
#[cfg(test)]
mod tests;

pub const PAGE: usize = 5;
const MAX_KEYS: usize = 256;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Key {
    Type(char),
    Punctuation(char),
    Pick(usize),
    Page(bool),
    Move(usize, bool),
    Erase(bool),
    Lock(bool),
    Digits,
    Literal,
    Cancel,
    Toggle,
}

#[derive(Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub other: bool,
    pub caps: bool,
}

impl Modifiers {
    pub fn current() -> Self {
        let down = |v: VIRTUAL_KEY| unsafe { GetKeyState(v.0.into()) < 0 };
        Self {
            shift: down(VK_SHIFT),
            ctrl: down(VK_CONTROL),
            other: down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN),
            caps: unsafe { GetKeyState(VK_CAPITAL.0.into()) & 1 != 0 },
        }
    }
}

pub fn shift(vk: usize) -> bool {
    matches!(VIRTUAL_KEY(vk as u16), VK_SHIFT | VK_LSHIFT | VK_RSHIFT)
}

// Testing a key must never mutate the composition.
pub fn translate(vk: usize, m: Modifiers, enabled: bool, active: Option<&Input>) -> Option<Key> {
    use Key::*;
    if m.other || vk > 255 {
        return None;
    }
    let key = VIRTUAL_KEY(vk as u16);
    if m.ctrl {
        return (key == VK_SPACE && !m.shift).then_some(Toggle);
    }
    if !enabled || (m.caps && active.is_none()) {
        return None;
    }
    if (0x41..=0x5a).contains(&vk) {
        let ch = vk as u8 as char;
        return Some(Type(if m.shift ^ m.caps {
            ch
        } else {
            ch.to_ascii_lowercase()
        }));
    }
    let symbol = match key {
        VK_OEM_COMMA => Some(if m.shift { '<' } else { ',' }),
        VK_OEM_PERIOD => Some(if m.shift { '>' } else { '.' }),
        VK_OEM_2 => Some(if m.shift { '?' } else { '/' }),
        VK_OEM_4 => Some(if m.shift { '{' } else { '[' }),
        VK_OEM_6 => Some(if m.shift { '}' } else { ']' }),
        VK_OEM_5 => Some(if m.shift { '|' } else { '\\' }),
        VK_OEM_7 => Some(if m.shift { '"' } else { '\'' }),
        VK_OEM_1 => Some(if m.shift { ':' } else { ';' }),
        VK_OEM_MINUS if m.shift => Some('_'),
        VK_OEM_PLUS if m.shift => Some('+'),
        _ if (0x30..=0x39).contains(&vk) && m.shift => Some(b")!@#$%^&*("[vk - 0x30] as char),
        _ => None,
    };
    if let Some(ch) = symbol {
        return if active.is_some() {
            Some(Type(ch))
        } else {
            ChinesePunctuation::default()
                .convert(ch)
                .map(|_| Punctuation(ch))
        };
    }
    let active = active?;
    Some(match key {
        VK_ESCAPE => Cancel,
        VK_RETURN => Literal,
        VK_SPACE => Pick(0),
        VK_BACK => Erase(true),
        VK_DELETE => Erase(false),
        VK_LEFT | VK_RIGHT | VK_HOME | VK_END => Move(vk, m.shift),
        VK_F2 => Lock(m.shift),
        VK_F3 if !m.shift => Digits,
        VK_PRIOR | VK_OEM_MINUS if !m.shift => Page(false),
        VK_NEXT | VK_OEM_PLUS if !m.shift => Page(true),
        VK_DECIMAL => Type('.'),
        _ if (0x31..=0x35).contains(&vk) && !active.digits => Pick(vk - 0x31),
        _ if (0x30..=0x39).contains(&vk) && !m.shift => Type(vk as u8 as char),
        _ if (0x60..=0x69).contains(&vk) => Type((b'0' + (vk - 0x60) as u8) as char),
        _ => return None,
    })
}

pub enum Outcome {
    Preview,
    Commit(String),
    Cancel,
}

/// Separators are display-only. Editing and decoding always use the original ASCII keys.
#[derive(Default)]
pub struct Display {
    pub text: String,
    breaks: Vec<usize>,
}

impl Display {
    fn new(keys: &str, candidates: &Composition, index: usize) -> Self {
        let bytes = keys.as_bytes();
        let mut breaks = Vec::new();
        for span in candidates.syllables(index) {
            for pos in [span.start, span.end] {
                if pos > 0
                    && pos < bytes.len()
                    && bytes[pos - 1].is_ascii_alphanumeric()
                    && bytes[pos].is_ascii_alphanumeric()
                    && breaks.last() != Some(&pos)
                {
                    breaks.push(pos);
                }
            }
        }
        let mut text = String::with_capacity(keys.len() + breaks.len());
        let mut start = 0;
        for &pos in &breaks {
            text.push_str(&keys[start..pos]);
            text.push('\'');
            start = pos;
        }
        text.push_str(&keys[start..]);
        Self { text, breaks }
    }

    /// A caret stops before a separator. A selected run excludes separators at both ends.
    pub fn selection(&self, raw: Range<usize>) -> Range<usize> {
        let end = raw.end + self.breaks.partition_point(|&p| p < raw.end);
        let start = if raw.is_empty() {
            end
        } else {
            raw.start + self.breaks.partition_point(|&p| p <= raw.start)
        };
        start..end
    }
}

#[derive(Default)]
pub struct Input {
    session: Session,
    pub edit: Preedit,
    pub candidates: Composition,
    pub display: Display,
    pub page: usize,
    pub cursor: usize,
    pub digits: bool,
    pub context: String,
}

impl Input {
    fn update_display(&mut self) {
        self.display = Display::new(self.edit.keys(), &self.candidates, self.page * PAGE);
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
            Page(next) => {
                self.page = self
                    .page
                    .saturating_add_signed(if next { 1 } else { -1 })
                    .min(self.candidates.items.len().saturating_sub(1) / PAGE);
                self.update_display();
                return Outcome::Preview;
            }
            Pick(index) => {
                let i = self.page * PAGE + index;
                if i >= self.candidates.items.len() || !self.edit.can_target(&self.candidates) {
                    return Outcome::Preview;
                }
                if !self.edit.is_local() {
                    return Outcome::Commit(self.candidates.text(i));
                }
                self.edit.lock(&self.candidates, i);
            }
            Lock(clear) => {
                if clear {
                    self.edit.unlock_all();
                    self.edit.select(n..n);
                } else {
                    self.edit.lock(&self.candidates, self.page * PAGE);
                }
            }
            Type(c) | Punctuation(c) => {
                if n - span.len() >= MAX_KEYS {
                    return Outcome::Preview;
                }
                self.edit.replace(span, &c.to_string());
            }
            Erase(back) => {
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
        self.page = 0;
        self.update_display();
        Outcome::Preview
    }
}
