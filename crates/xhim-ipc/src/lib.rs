//! Input commands shared by native frontends. Only Windows uses the pipe transport.
mod context;
pub use context::{CONTEXT_UNITS, Context, ContextEdit};
#[cfg(windows)]
mod pages;
#[cfg(windows)]
pub use pages::SettingsPage;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub use pipe::{Connection, Endpoint, Listener, Stop};
#[cfg(windows)]
mod protocol;
#[cfg(windows)]
pub use protocol::*;

pub const DEFAULT_PAGE_SIZE: usize = 5;
pub const MAX_PAGE_SIZE: usize = 10;

/// Snapshot for a single composition. Saving a preference must not move
/// numbered candidates while a user is selecting one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    windows,
    derive(serde::Serialize, serde::Deserialize),
    serde(default, deny_unknown_fields)
)]
pub struct Settings {
    page_size: usize,
    correct: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new(DEFAULT_PAGE_SIZE, true)
    }
}

impl Settings {
    pub fn new(page_size: usize, correct: bool) -> Self {
        let page_size = if (1..=MAX_PAGE_SIZE).contains(&page_size) {
            page_size
        } else {
            DEFAULT_PAGE_SIZE
        };
        Self { page_size, correct }
    }

    pub fn page_size(self) -> usize {
        self.page_size
    }

    pub fn correct(self) -> bool {
        self.correct
    }
}

/// Selection labels follow the top keyboard row: 1 through 9, then 0.
/// A digit outside the configured page remains ordinary input.
pub fn selection_index(digit: char, page_size: usize) -> Option<usize> {
    let index = match digit {
        '1'..='9' => digit as usize - '1' as usize,
        '0' => 9,
        _ => return None,
    };
    (index < page_size).then_some(index)
}

// Fixed protocol values, independent of the frontend's native key symbols.
#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(
    windows,
    derive(serde_repr::Serialize_repr, serde_repr::Deserialize_repr)
)]
#[repr(u8)]
pub enum Direction {
    Home = 0x24,
    End = 0x23,
    Left = 0x25,
    Right = 0x27,
}

#[derive(Debug, PartialEq, Clone, Copy)]
#[cfg_attr(windows, derive(serde::Serialize, serde::Deserialize))]
pub enum Key {
    Type(char),
    Punctuation(char),
    Pick(usize),
    /// Absolute selection by an application that renders the candidate list.
    Candidate {
        index: usize,
        confirm: bool,
    },
    Confirm,
    /// Read the latest local dictionary after a candidate menu edit.
    #[cfg(windows)]
    RefreshWords,
    Step(bool),
    Page(bool),
    Move(Direction, bool),
    Erase(bool),
    Lock(bool),
    Digits,
    Literal,
    Cancel,
    Toggle,
}
