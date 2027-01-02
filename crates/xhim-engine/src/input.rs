use std::ops::Range;
use xhim_core::{
    ChinesePunctuation, Choice, Composition, Engine, Preedit, RankedChoice, Session,
    words::Personal,
};
#[cfg(test)]
mod display_tests;
#[cfg(test)]
mod tests;

pub use xhim_ipc::{
    Context, ContextEdit, DEFAULT_PAGE_SIZE, Direction, Key, MAX_PAGE_SIZE, Settings,
    selection_index,
};
const MAX_KEYS: usize = 256;

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CustomWord {
    pub snapshot: xhim_core::words::Dictionary,
    pub code: String,
    pub text: String,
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
    settings: Settings,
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
    CustomWord { code: String, text: String },
    Alternatives(Vec<(String, String)>),
}

impl Learning {
    /// Acknowledges admission to the local index, not disk durability.
    /// Only changes to the custom dictionary require a UI refresh.
    pub fn save(self, personal: &Personal) -> Option<bool> {
        match self {
            Self::CustomWord { code, text } => match personal.queue_learn(&code, &text) {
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
        let picked = match key {
            Key::Pick(_) | Key::Candidate { confirm: true, .. } => true,
            Key::Confirm => self.highlighted != 0,
            Key::Literal | Key::Toggle => false,
            _ => return None,
        };
        let literal = matches!(key, Key::Literal | Key::Toggle);
        if self.is_info() {
            return None;
        }
        // A deliberate selection counts under the exact stored key, including
        // English completions and aliases. Neither Space on the default nor
        // literal commits should reinforce a spelling without a choice.
        if picked {
            let index = match key {
                Key::Pick(row) => self.page() * self.page_size() + row,
                Key::Candidate { index, .. } => index,
                _ => self.highlighted,
            };
            if let Some((code, saved)) = self.custom_word(index)
                && saved == text
            {
                return Some(Learning::Alternatives(vec![(code.into(), saved.into())]));
            }
        }
        // Space may accept a model default that happens to equal the raw keys.
        // It is neither a request to learn that spelling nor a literal commit.
        let english = (picked || literal)
            && self
                .edit
                .english_word(engine, &self.candidates, text, picked);
        if english || (!literal && self.edit.assembled_word(engine, &self.candidates, text)) {
            let code = if english { text } else { self.edit.keys() }.to_ascii_lowercase();
            if self.session.dictionary().find(&code, text).is_some() {
                return None;
            }
            return Some(Learning::CustomWord {
                code,
                text: text.into(),
            });
        }
        if literal {
            return None;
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
        Self {
            session,
            context,
            ..Self::default()
        }
    }

    pub fn with_settings(mut self, settings: Settings) -> Self {
        self.settings = settings;
        self
    }

    #[cfg(windows)]
    pub fn with_tsf(mut self, version: String) -> Self {
        self.tsf = Some(version);
        self
    }

    fn show_version(&mut self, engine: &Engine) {
        self.info
            .push(format!("行鹤 {}", env!("CARGO_PKG_VERSION")));
        if let Some(version) = &self.tsf {
            self.info.push(format!("TSF {version}"));
        }
        self.info.push(format!("模型 {}", engine.fingerprint));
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

    /// Use the exact entry behind this absolute choice, including its original
    /// manual/learned status. The settings window may have edited it since.
    pub fn custom_word(&self, index: usize) -> Option<(&str, &str)> {
        let (code, text) = self
            .candidates
            .custom_word(&self.choices.get(index)?.target)?;
        let (key, saved) = self
            .session
            .dictionary()
            .find(&code.to_ascii_lowercase(), text)?;
        Some((key, &saved.text))
    }

    #[cfg(windows)]
    pub(crate) fn custom_word_snapshot(&self, index: usize) -> Option<CustomWord> {
        let (code, text) = self.custom_word(index)?;
        Some(CustomWord {
            snapshot: self.session.dictionary().clone(),
            code: code.into(),
            text: text.into(),
        })
    }

    pub fn remove_custom_word(
        &mut self,
        index: usize,
        personal: &Personal,
        engine: &Engine,
    ) -> bool {
        let Some((code, text)) = self.custom_word(index) else {
            return false;
        };
        let removed = personal
            .remove(self.session.dictionary(), code, text)
            .is_ok();
        self.reload_words(personal);
        self.recompute(engine);
        removed
    }

    pub(crate) fn reload_words(&mut self, personal: &Personal) {
        self.session.set_words(personal.words());
    }

    pub fn page_size(&self) -> usize {
        // The version panel is read-only and always fits on one page.
        self.settings.page_size().max(self.info.len())
    }

    pub fn page(&self) -> usize {
        self.highlighted / self.page_size()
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
            #[cfg(windows)]
            RefreshWords => {
                self.recompute(engine);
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
                    let page = self
                        .page()
                        .saturating_add_signed(delta)
                        .min(last / self.page_size());
                    if page == self.page() {
                        return Outcome::Preview;
                    }
                    page * self.page_size()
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
                    Pick(row) if row >= self.page_size() => return Outcome::Preview,
                    Pick(row) => self.page() * self.page_size() + row,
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
        self.recompute(engine);
        Outcome::Preview
    }

    fn recompute(&mut self, engine: &Engine) {
        self.highlighted = 0;
        self.info.clear();
        if self.edit.keys() == "xhimver" && self.edit.locked().next().is_none() {
            self.candidates = Composition::default();
            self.choices.clear();
            self.show_version(engine);
        } else {
            self.candidates = self.session.compose_edit(
                engine,
                &self.edit,
                &self.context,
                self.settings.correct(),
            );
            self.choices = engine.choices(&self.edit, &self.candidates);
        }
        self.update_display();
    }
}
