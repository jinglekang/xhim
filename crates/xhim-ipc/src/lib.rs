//! Input commands shared by native frontends. Only Windows uses the pipe transport.
mod context;
pub use context::{CONTEXT_UNITS, Context, ContextEdit, ContextSource};
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
pub use pipe::{Connection, Endpoint, Listener, Stop};
#[cfg(windows)]
mod protocol;
#[cfg(windows)]
pub use protocol::*;

pub const PAGE: usize = 5;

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
