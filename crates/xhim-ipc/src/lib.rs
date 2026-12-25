//! One local pipe per composition. Dropping it ends the session and closes its popup.
#![cfg(windows)]

mod pipe;
pub use pipe::{Connection, Endpoint, Listener, Stop};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Debug, PartialEq, Clone, Copy, Serialize, Deserialize)]
pub enum Key {
    Type(char),
    Punctuation(char),
    Pick(usize),
    Confirm,
    Step(bool),
    Page(bool),
    Move(usize, bool),
    Erase(bool),
    Lock(bool),
    Digits,
    Literal,
    Cancel,
    Toggle,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    /// A separate control connection to the installed engine, never a composition.
    Shutdown,
    /// Query the running engine on a separate connection. No text or keys.
    Status,
    Begin {
        context: String,
        key: Key,
        target: isize,
    },
    Key(Key),
    Show {
        rect: [i32; 4],
        owner: isize,
        revision: usize,
    },
    Learn,
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub personal_error: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Preview {
    pub keys: String,
    pub text: String,
    pub selection: Range<usize>,
    pub reverse: bool,
    pub digits: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Preview(Preview),
    Commit { text: String, learn: bool },
    Cancel,
    Saved,
}

// Post only row/page actions to the TSF thread. Text travels exclusively over the pipe.
pub const ACTION: u32 = 0x8000 + 1;
pub const PAGE: usize = 5;
pub const PREVIOUS: usize = PAGE;
pub const NEXT: usize = PAGE + 1;
