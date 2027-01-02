//! Fcitx owns the input contexts. All calls run on its event thread.
#![cfg(target_os = "linux")]

use std::{
    ffi::{CStr, c_char},
    os::unix::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::Arc,
};
use xhim_core::{Engine, words::Personal};
use xhim_engine::input::{
    Context, ContextEdit, Direction, Input, Key, Learning, Outcome, Settings, punctuation,
    selection_index,
};

unsafe extern "C" {
    fn xhim_factory() -> *mut std::ffi::c_void;
}

// Fcitx 5.1.7 and newer share this factory entry point. C++ owns the singleton.
#[unsafe(no_mangle)]
extern "C" fn fcitx_addon_factory_instance() -> *mut std::ffi::c_void {
    unsafe { xhim_factory() }
}

struct Model {
    engine: Engine,
    personal: Option<Arc<Personal>>,
}

#[derive(Default)]
struct State {
    settings: Settings,
    input: Option<Input>,
    choices: Vec<Bytes>,
    commit: String,
    learning: Option<Learning>,
}

// The caller copies these borrowed slices before updating the input panel.
// Their backing strings live until the next key or destruction of this state.
#[repr(C)]
#[derive(Default)]
struct Bytes {
    data: *const u8,
    len: usize,
}

impl From<&str> for Bytes {
    fn from(text: &str) -> Self {
        Self {
            data: text.as_ptr(),
            len: text.len(),
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct View {
    preedit: Bytes,
    commit: Bytes,
    choices: *const Bytes,
    count: usize,
    page_size: usize,
    highlighted: usize,
    // Display UTF-8 byte offsets, never TSF UTF-16 or original key positions.
    start: usize,
    end: usize,
    cursor: usize,
    digits: bool,
}

// Fcitx supplies printable ASCII or the canonical key name. The addon marks
// explicit clicks separately from accepting the highlighted row with Space.
fn translate(symbol: &str, shift: bool, input: Option<&Input>, selected: i32) -> Option<Key> {
    use Key::*;
    if let [b] = symbol.as_bytes() {
        let ch = *b as char;
        if ch.is_ascii_alphabetic() {
            return Some(Type(ch));
        }
        let Some(input) = input else {
            return punctuation("", ch).map(|_| Punctuation(ch));
        };
        return Some(match ch {
            ' ' => Confirm,
            '-' => Page(false),
            '=' => Page(true),
            '0'..='9' if !input.digits => selection_index(ch, input.page_size())
                .map(Pick)
                .unwrap_or(Type(ch)),
            _ if ch.is_ascii_graphic() => Type(ch),
            _ => return None,
        });
    }
    input?;
    Some(match symbol {
        "XhimCandidate" => Candidate {
            index: usize::try_from(selected).ok()?,
            confirm: true,
        },
        "Escape" => Cancel,
        "Return" | "KP_Enter" | "Shift_L" | "Shift_R" => Literal,
        "Up" | "Down" if !shift => Step(symbol == "Down"),
        "BackSpace" => Erase(true),
        "Delete" => Erase(false),
        "Home" => Move(Direction::Home, shift),
        "End" => Move(Direction::End, shift),
        "Left" => Move(Direction::Left, shift),
        "Right" => Move(Direction::Right, shift),
        "F2" => Lock(shift),
        "F3" if !shift => Digits,
        "Page_Up" | "Prior" if !shift => Page(false),
        "Page_Down" | "Next" if !shift => Page(true),
        _ => match symbol.as_bytes() {
            [b'K', b'P', b'_', b @ b'0'..=b'9'] => Type(*b as char),
            _ => return None,
        },
    })
}

impl State {
    fn step(
        &mut self,
        model: &Model,
        key: Key,
        history: &mut Context,
        actual: Option<&str>,
        selected: i32,
    ) -> View {
        if let Key::Punctuation(ch) = key {
            self.commit = punctuation(&history.resolve(actual), ch).unwrap().into();
            return View {
                commit: self.commit.as_str().into(),
                ..View::default()
            };
        }
        let input = self.input.get_or_insert_with(|| {
            let session = model
                .personal
                .as_ref()
                .map(|p| p.session())
                .unwrap_or_default();
            Input::new(session, history.resolve(actual)).with_settings(self.settings)
        });
        // Page buttons and mouse selection may move the native list independently.
        if let Ok(index) = usize::try_from(selected) {
            input.highlight(index);
        }
        match input.apply(key, &model.engine) {
            Outcome::Cancel => View::default(),
            Outcome::Commit(text) => {
                self.learning = input.learning(key, &model.engine, &text);
                // Release the dictionary snapshot before the worker edits its index.
                self.input = None;
                self.commit = text;
                View {
                    commit: self.commit.as_str().into(),
                    ..View::default()
                }
            }
            Outcome::Preview => self.preview(),
        }
    }

    fn preview(&mut self) -> View {
        let input = self.input.as_ref().unwrap();
        self.choices.clear();
        self.choices
            .extend((0..input.choice_count()).map(|i| Bytes::from(input.choice_text(i).unwrap())));
        let raw = input.edit.selection();
        let selection = input.display.byte_selection(raw.clone());
        View {
            preedit: input.display.text.as_str().into(),
            choices: self.choices.as_ptr(),
            count: self.choices.len(),
            page_size: input.page_size(),
            highlighted: input.highlighted,
            start: selection.start,
            end: selection.end,
            cursor: if input.cursor == raw.start {
                selection.start
            } else {
                selection.end
            },
            digits: input.digits,
            ..View::default()
        }
    }
}

// Only called from addon.cpp. Paths are native NUL-terminated byte strings.
// Each returned allocation has a single C++ owner with a matching deleter.
#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_load(model: *const c_char, user: *const c_char) -> *mut Model {
    catch_unwind(|| {
        let model = unsafe { CStr::from_ptr(model) };
        let user = unsafe { CStr::from_ptr(user) };
        let path = Path::new(std::ffi::OsStr::from_bytes(model.to_bytes()));
        let data = Path::new(std::ffi::OsStr::from_bytes(user.to_bytes()));
        if !path.is_absolute() {
            return std::ptr::null_mut();
        }
        let Ok(engine) = Engine::load(path) else {
            return std::ptr::null_mut();
        };
        let personal = if data.is_absolute() {
            Personal::open(data).ok()
        } else {
            None
        };
        Box::into_raw(Box::new(Model { engine, personal }))
    })
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_unload(model: *mut Model) {
    let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(model) })));
}

#[unsafe(no_mangle)]
extern "C" fn xhim_create(page_size: usize, correct: bool) -> *mut State {
    Box::into_raw(Box::new(State {
        settings: Settings::new(page_size, correct),
        ..State::default()
    }))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_destroy(state: *mut State) {
    let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(state) })));
}

// One per Fcitx input context, across the short-lived compositions above.
#[unsafe(no_mangle)]
extern "C" fn xhim_history_create() -> *mut Context {
    Box::into_raw(Box::<Context>::default())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_history_destroy(history: *mut Context) {
    drop(unsafe { Box::from_raw(history) });
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_history_edit(history: &mut Context, symbol: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(key) = (unsafe { optional_text(symbol) }) else {
            return history.suspend();
        };
        history.edit(match key {
            "BackSpace" => ContextEdit::Backspace,
            "Delete" | "KP_Delete" => ContextEdit::Delete,
            "Left" | "KP_Left" => ContextEdit::Left,
            "Right" | "KP_Right" => ContextEdit::Right,
            "Home" | "KP_Home" => ContextEdit::Home,
            "End" | "KP_End" => ContextEdit::End,
            "Return" | "KP_Enter" | "Tab" | "ISO_Left_Tab" => ContextEdit::Boundary,
            _ => return history.suspend(),
        });
    }));
}

// The caller keeps a non-null pointer alive and NUL-terminated for the call.
// None means unavailable. Some("") is an authoritative document start.
unsafe fn optional_text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        None
    } else {
        unsafe { CStr::from_ptr(p) }.to_str().ok()
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn xhim_key(
    model: &Model,
    state: &mut State,
    history: &mut Context,
    symbol: *const c_char,
    shift: bool,
    context: *const c_char,
    selected: i32,
    view: &mut View,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let symbol = unsafe { CStr::from_ptr(symbol) }
            .to_str()
            .unwrap_or_default();
        let Some(key) = translate(symbol, shift, state.input.as_ref(), selected) else {
            return false;
        };
        *view = state.step(
            model,
            key,
            history,
            unsafe { optional_text(context) },
            selected,
        );
        true
    }))
    .unwrap_or_else(|_| {
        // Drop the failed composition without unwinding through Fcitx.
        *view = View::default();
        true
    })
}

#[unsafe(no_mangle)]
extern "C" fn xhim_custom_word(state: &State, index: usize) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        state
            .input
            .as_ref()
            .is_some_and(|input| input.custom_word(index).is_some())
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn xhim_remove_custom_word(
    model: &Model,
    state: &mut State,
    index: usize,
    view: &mut View,
) -> bool {
    catch_unwind(AssertUnwindSafe(|| {
        let (Some(input), Some(personal)) = (&mut state.input, &model.personal) else {
            return false;
        };
        let removed = input.remove_custom_word(index, personal, &model.engine);
        // The dictionary can change while a menu is open. Publish the current
        // choices even when the original entry no longer matches.
        *view = state.preview();
        removed
    }))
    .unwrap_or(false)
}

#[unsafe(no_mangle)]
extern "C" fn xhim_committed(model: &Model, state: &mut State, history: &mut Context) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        history.commit(&state.commit);
        if let (Some(learning), Some(personal)) = (state.learning.take(), &model.personal) {
            learning.save(personal);
        }
    }));
}
