use super::{Key, MAX_PAGE_SIZE};
use serde::{Deserialize, Serialize};
use std::ops::Range;

/// Report the frontend actually loaded in the host, not the DLL on disk.
/// Headless clients do not have a TSF frontend.
#[derive(Serialize, Deserialize)]
pub struct Frontend {
    pub tsf: String,
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    /// A separate control connection to the installed engine, never a composition.
    Shutdown,
    /// Query the running engine on a separate connection. No text or keys.
    Status,
    /// Preferences use a separate connection, never a live composition.
    Settings(SettingAction),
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

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum SettingAction {
    Read,
    PageSize(usize),
    Correct(bool),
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
    pub page_size: usize,
    /// Same order as the popup, including prefix choices. Selection is absolute.
    pub choices: Vec<String>,
    pub highlighted: usize,
}

#[derive(Serialize, Deserialize)]
pub enum Reply {
    Preview(Preview),
    Commit {
        text: String,
        learn: bool,
    },
    Cancel,
    /// The engine handled Learn. Database writes can still be pending.
    Saved,
}

// Only post selection and refresh actions to the TSF thread. Text travels exclusively over the pipe.
pub const ACTION: u32 = 0x8000 + 1;
// Paging actions must never overlap an available candidate row.
pub const PREVIOUS: usize = MAX_PAGE_SIZE;
pub const NEXT: usize = MAX_PAGE_SIZE + 1;
pub const REFRESH_WORDS: usize = MAX_PAGE_SIZE + 2;
