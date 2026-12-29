//! Context for a single editor that may expose only its current composition.
//! Only confirmed output is retained. Never store text borrowed from an app.
pub const CONTEXT_UNITS: usize = 128; // UTF-16 units accepted by the native engine.

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(windows, derive(serde::Serialize, serde::Deserialize))]
pub enum ContextSource {
    #[default]
    None,
    Tsf,
    Imm,
    Surrounding,
    History,
}

#[derive(Default)]
pub struct Context {
    before: String,
    // The next character to the right is on top.
    after: Vec<char>,
    suspended: bool,
}

#[derive(Clone, Copy)]
pub enum ContextEdit {
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Boundary,
}

impl Context {
    /// Some("") is an authoritative beginning of the document. None means
    /// the application cannot tell us what is before this selection.
    pub fn resolve(&mut self, actual: Option<&str>) -> String {
        match actual {
            Some(text) => {
                if self.before.is_empty() || !text.ends_with(&self.before) {
                    self.clear();
                }
                self.suspended = false;
                text.to_owned()
            }
            None if self.suspended => String::new(),
            None => self.before.clone(),
        }
    }

    pub fn commit(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.suspended {
            self.clear();
        }
        if let Some((_, line)) = text.rsplit_once(['\r', '\n']) {
            self.clear();
            self.before.push_str(line);
        } else {
            self.before.push_str(text);
        }
        // Keep the nearest characters on each side without splitting a
        // surrogate pair at the Windows IPC boundary.
        let mut used = 0;
        for (i, ch) in self.before.char_indices().rev() {
            used += ch.len_utf16();
            if used > CONTEXT_UNITS {
                self.before.drain(..i + ch.len_utf8());
                break;
            }
        }
        for (i, ch) in self.after.iter().enumerate().rev() {
            used += ch.len_utf16();
            if used > CONTEXT_UNITS {
                self.after.drain(..=i);
                break;
            }
        }
    }

    /// Observe a key left to the editor, never a preedit key.
    pub fn edit(&mut self, edit: ContextEdit) {
        use ContextEdit::*;
        if self.suspended {
            return;
        }
        match edit {
            Backspace => {
                self.before.pop();
            }
            Delete => {
                self.after.pop();
            }
            Left => match self.before.pop() {
                Some(ch) => self.after.push(ch),
                None => self.suspend(),
            },
            Right => match self.after.pop() {
                Some(ch) => self.before.push(ch),
                None => self.suspend(),
            },
            Home => {
                self.after.extend(self.before.chars().rev());
                self.before.clear();
            }
            End => self.before.extend(self.after.drain(..).rev()),
            Boundary => self.clear(),
        }
    }

    /// Require real text to revalidate this span after an untracked edit.
    pub fn suspend(&mut self) {
        self.suspended = true;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::{CONTEXT_UNITS, Context, ContextEdit::*};

    #[test]
    fn only_successful_commits_survive_missing_surrounding_text() {
        let mut span = Context::default();
        assert_eq!(span.resolve(Some("外部内容")), "外部内容");
        assert_eq!(span.resolve(None), "");
        span.commit("能配置");
        span.commit("shift");
        span.commit("上屏");
        for _ in 0..5 {
            assert_eq!(span.resolve(None), "能配置shift上屏");
        }
        assert_eq!(span.resolve(Some("验证")), "验证");
        assert_eq!(span.resolve(None), "");
        span.commit("好");
        assert_eq!(span.resolve(Some("")), "");
        assert_eq!(span.resolve(None), "");
    }

    #[test]
    fn cursor_movement_and_editing_use_characters() {
        let mut span = Context::default();
        span.commit("好🐦验证");
        span.edit(Left);
        span.edit(Left);
        span.edit(Backspace);
        assert_eq!(span.resolve(None), "好");
        span.commit("的");
        span.edit(Right);
        assert_eq!(span.resolve(None), "好的验");
        span.edit(Delete);
        span.edit(Home);
        assert!(span.resolve(None).is_empty());
        span.edit(End);
        assert_eq!(span.resolve(None), "好的验");
        span.edit(Right);
        assert_eq!(span.resolve(None), "");
        span.commit("新");
        assert_eq!(span.resolve(None), "新");
        span.edit(Boundary);
        assert_eq!(span.resolve(None), "");
    }

    #[test]
    fn suspension_requires_confirmation_and_privacy_reset_forgets_both_sides() {
        let mut span = Context::default();
        span.commit("验证");
        span.suspend();
        assert_eq!(span.resolve(None), "");
        assert_eq!(span.resolve(Some("请验证")), "请验证");
        assert_eq!(span.resolve(None), "验证");
        span.edit(Left);
        span.clear();
        span.edit(End);
        assert_eq!(span.resolve(None), "");
        span.commit("上一句\r\n下一句");
        assert_eq!(span.resolve(None), "下一句");
    }

    #[test]
    fn history_fits_the_engine_window_across_edits() {
        let mut span = Context::default();
        let tail = "文".repeat(CONTEXT_UNITS - 1);
        span.commit(&format!("开头🐦{tail}"));
        assert_eq!(span.resolve(None), tail);
        span.edit(Home);
        span.commit("好🐦");
        span.edit(End);
        assert_eq!(
            span.resolve(None),
            format!("好🐦{}", "文".repeat(CONTEXT_UNITS - 3))
        );
    }
}
