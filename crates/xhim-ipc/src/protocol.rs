use super::{Key, PAGE};
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Report the frontend actually loaded in the host, not the DLL on disk.
/// Headless clients do not have a TSF frontend.
#[derive(Serialize, Deserialize)]
pub struct Frontend {
    pub tsf: String,
    pub source: super::ContextSource,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    /// A separate control connection to the installed engine, never a composition.
    Shutdown,
    /// Query the running engine on a separate connection. No text or keys.
    Status,
    Begin {
        context: String,
        frontend: Option<Frontend>,
        key: Key,
        target: isize,
    },
    Key(Key),
    Show {
        rect: [i32; 4],
        owner: isize,
        revision: usize,
    },
    Hide,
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
    /// UTF-16 units in `text`, for TSF. Linux View uses UTF-8 bytes separately.
    pub selection: Range<usize>,
    pub reverse: bool,
    pub digits: bool,
    /// Same order as the popup, including prefix choices. Selection is absolute.
    pub choices: Vec<String>,
    pub highlighted: usize,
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
pub const PREVIOUS: usize = PAGE;
pub const NEXT: usize = PAGE + 1;
