use std::ops::Range;
use xhim_core::{
    ChinesePunctuation, Choice, Composition, Engine, Preedit, RankedChoice, Session,
    words::Personal,
};
#[cfg(test)]
mod display_tests;
#[cfg(test)]
mod tests;

pub use xhim_ipc::{Context, ContextEdit, ContextSource, Direction, Key, PAGE};
const MAX_KEYS: usize = 256;

pub enum Outcome {
    Preview,
    Commit(String),
    Cancel,
}

/// Separators are display-only. Editing and decoding always use the original ASCII keys.
#[derive(Default)]
pub struct Display {
    pub text: String,
    // UTF-8 byte offsets before and after a possible separator at each raw key.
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
        let mut pos = 0;
        // Moving into the composition exposes the original editable keys again.
        let mut prefixes = edit
            .locked()
            .filter(|(_, row)| !edit.is_local() && row.kind == "prefix")
            .peekable();
        while pos < bytes.len() {
            if let Some((range, row)) = prefixes.next_if(|(r, _)| r.start == pos) {
                stops.extend(range.clone().map(|_| text.len()..text.len()));
                text.push_str(&row.text);
                pos = range.end;
                breaks[pos] = false;
                continue;
            }
            let before = text.len();
            if breaks[pos] {
                text.push('\'');
            }
            stops.push(before..text.len());
            text.push(bytes[pos] as char);
            pos += 1;
        }
        stops.push(text.len()..text.len());
        Self { text, stops }
    }

    /// A caret stops before a separator. A selected run excludes separators at both ends.
    pub fn byte_selection(&self, raw: Range<usize>) -> Range<usize> {
        let end = self.stops[raw.end].start;
        let start = if raw.is_empty() {
            end
        } else {
            self.stops[raw.start].end
        };
        start..end
    }

    /// TSF uses UTF-16 units instead of byte offsets.
    pub fn selection(&self, raw: Range<usize>) -> Range<usize> {
        let bytes = self.byte_selection(raw);
        let start = self.text[..bytes.start].encode_utf16().count();
        start..start + self.text[bytes].encode_utf16().count()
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
    source: ContextSource,
    tsf: Option<String>,
    info: Vec<String>,
}

pub fn punctuation(context: &str, ch: char) -> Option<&'static str> {
    match ch {
        '.' if context.ends_with(|c: char| c.is_ascii_digit()) => Some("."),
        ':' if context.ends_with(|c: char| c.is_ascii_digit()) => Some(":"),
        _ => ChinesePunctuation::after(context).convert(ch),
    }
}

pub enum Learning {
    Assembled { code: String, text: String },
    Alternatives(Vec<(String, String)>),
}

impl Learning {
    /// Only changes to the custom dictionary require a UI refresh.
    pub fn save(self, personal: &Personal) -> Option<bool> {
        match self {
            Self::Assembled { code, text } => match personal.learn(&code, &text) {
                Ok(false) => None,
                result => Some(result.is_ok()),
            },
            Self::Alternatives(pairs) => {
                for (code, text) in pairs {
                    personal.record(&code, &text);
                }
                None
            }
        }
    }
}

impl Input {
    pub fn learning(&self, key: Key, engine: &Engine, text: &str) -> Option<Learning> {
        if !matches!(
            key,
            Key::Pick(_) | Key::Confirm | Key::Candidate { confirm: true, .. }
        ) {
            return None;
        }
        if self.edit.assembled_word(engine, &self.candidates, text) {
            return Some(Learning::Assembled {
                code: self.edit.keys().into(),
                text: text.into(),
            });
        }
        let choices = self.edit.alternatives(engine, &self.candidates, text);
        (!choices.is_empty()).then(|| {
            Learning::Alternatives(
                choices
                    .into_iter()
                    .map(|(k, w)| (k.into(), w.into()))
                    .collect(),
            )
        })
    }

    pub fn new(session: Session, context: String) -> Self {
        let source = if context.is_empty() {
            ContextSource::None
        } else {
            ContextSource::History
        };
        Self {
            session,
            context,
            source,
            ..Self::default()
        }
    }

    pub fn with_source(mut self, source: ContextSource) -> Self {
        self.source = source;
        self
    }

    #[cfg(windows)]
    pub fn with_tsf(mut self, version: String) -> Self {
        self.tsf = Some(version);
        self
    }

    fn show_version(&mut self, engine: &Engine) {
        let source = match self.source {
            ContextSource::None => "无",
            ContextSource::Tsf => "TSF",
            ContextSource::Imm => "IMM32",
            ContextSource::Surrounding => "Fcitx",
            ContextSource::History => "上屏记录",
        };
        let empty = if self.context.is_empty() && self.source != ContextSource::None {
            "（空）"
        } else {
            ""
        };
        self.info
            .push(format!("行鹤 {}", env!("CARGO_PKG_VERSION")));
        if let Some(version) = &self.tsf {
            self.info.push(format!("TSF {version}"));
        }
        self.info.push(format!("模型 {}", engine.fingerprint));
        self.info.push(format!("前文 {source}{empty}"));
    }

    pub fn is_info(&self) -> bool {
        !self.info.is_empty()
    }

    pub fn choice_count(&self) -> usize {
        if self.is_info() {
            self.info.len()
        } else {
            self.choices.len()
        }
    }

    pub fn choice_text(&self, i: usize) -> Option<&str> {
        if self.is_info() {
            return self.info.get(i).map(String::as_str);
        }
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

    pub fn highlight(&mut self, index: usize) {
        if index != self.highlighted && index < self.choices.len() {
            self.highlighted = index;
            self.update_display();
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
        if self.is_info() {
            match key {
                Confirm | Pick(_) | Candidate { confirm: true, .. } => return Outcome::Cancel,
                Lock(_) | Step(_) | Page(_) | Candidate { confirm: false, .. } => {
                    return Outcome::Preview;
                }
                _ => {}
            }
        }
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
                self.highlight(next);
                return Outcome::Preview;
            }
            Candidate {
                index,
                confirm: false,
            } => {
                self.highlight(index);
                return Outcome::Preview;
            }
            Pick(_) | Candidate { confirm: true, .. } | Confirm | Lock(false) => {
                let index = match key {
                    Pick(row) => self.page() * PAGE + row,
                    Candidate { index, .. } => index,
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
                    Choice::Whole(i) if key != Lock(false) && !self.edit.is_local() => {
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
            Move(direction, extend) => {
                self.undo_step = false;
                // Every accepted key occupies one ASCII byte and one UTF-16 unit.
                let anchor = if span.start == self.cursor {
                    span.end
                } else {
                    span.start
                };
                self.cursor = match direction {
                    Direction::Home => 0,
                    Direction::End => n,
                    Direction::Left if !extend && !span.is_empty() => span.start,
                    Direction::Right if !extend && !span.is_empty() => span.end,
                    Direction::Left => self.cursor.saturating_sub(1),
                    Direction::Right => (self.cursor + 1).min(n),
                };
                let anchor = if extend { anchor } else { self.cursor };
                self.edit
                    .select(anchor.min(self.cursor)..anchor.max(self.cursor));
            }
        }
        if !matches!(key, Move(..)) {
            self.cursor = self.edit.selection().end;
        }
        self.highlighted = 0;
        self.info.clear();
        if self.edit.keys() == "xhimver" && self.edit.locked().next().is_none() {
            self.candidates = Composition::default();
            self.choices.clear();
            self.show_version(engine);
        } else {
            self.candidates = self
                .session
                .compose_edit(engine, &self.edit, &self.context, false);
            self.choices = engine.choices(&self.edit, &self.candidates);
        }
        self.update_display();
        Outcome::Preview
    }
}
