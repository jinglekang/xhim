//! One ephemeral span per TSF input context. Never retain an application COM
//! object just to identify it. The thread manager notifies us before it is popped.
use super::Modifiers;
use std::{collections::HashMap, ffi::c_void};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::{Input::KeyboardAndMouse::*, TextServices::ITfContext},
    },
    core::Interface,
};
use xhim_ipc::{Context, ContextEdit};

#[derive(Default)]
pub(super) struct History {
    documents: HashMap<*mut c_void, (HWND, Context)>,
    active: Option<*mut c_void>,
}

impl History {
    pub fn resolve(&mut self, ctx: &ITfContext, actual: Option<&str>) -> String {
        let focus = unsafe { GetFocus() };
        if focus.is_invalid() {
            self.remove(ctx);
            return actual.unwrap_or_default().to_owned();
        }
        self.active = Some(ctx.as_raw());
        let (hwnd, state) = self.documents.entry(ctx.as_raw()).or_default();
        if *hwnd != focus {
            *hwnd = focus;
            state.clear();
        }
        state.resolve(actual)
    }

    fn current(&mut self, ctx: &ITfContext) -> Option<&mut Context> {
        let (hwnd, state) = self.documents.get_mut(&ctx.as_raw())?;
        if unsafe { GetFocus() } != *hwnd {
            state.clear();
            return None;
        }
        Some(state)
    }

    pub fn commit(&mut self, ctx: &ITfContext, text: &str) {
        if let Some(state) = self.current(ctx) {
            state.commit(text);
        }
    }

    pub fn remove(&mut self, ctx: &ITfContext) {
        self.documents.remove(&ctx.as_raw());
        if self.active == Some(ctx.as_raw()) {
            self.active = None;
        }
    }

    pub fn suspend(&mut self) {
        if let Some(key) = self.active.take()
            && let Some((_, state)) = self.documents.get_mut(&key)
        {
            state.suspend();
        }
    }

    // TSF normally skips OnKeyDown when OnTestKeyDown returns false.
    // Do not retain raw keys or infer text from keystrokes handled by the app.
    pub fn passed(&mut self, ctx: &ITfContext, vk: usize, lp: isize) {
        let Some(state) = self.current(ctx) else {
            return;
        };
        let key = VIRTUAL_KEY(vk as u16);
        let m = Modifiers::current();
        if matches!(
            key,
            VK_SHIFT
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_CONTROL
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_MENU
                | VK_LMENU
                | VK_RMENU
                | VK_CAPITAL
                | VK_NUMLOCK
        ) || (m.ctrl && !m.other && !m.shift && vk == b'C' as usize)
        {
            return;
        }
        if m.shift || m.ctrl || m.other {
            state.suspend();
            return;
        }
        let change = match key {
            VK_BACK => ContextEdit::Backspace,
            VK_DELETE => ContextEdit::Delete,
            VK_LEFT => ContextEdit::Left,
            VK_RIGHT => ContextEdit::Right,
            VK_HOME => ContextEdit::Home,
            VK_END => ContextEdit::End,
            VK_RETURN | VK_TAB | VK_ESCAPE => ContextEdit::Boundary,
            _ => return state.suspend(),
        };
        for _ in 0..(lp as u16).max(1) {
            state.edit(change);
        }
    }
}
