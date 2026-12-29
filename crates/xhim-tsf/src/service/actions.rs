//! Candidate clicks are dispatched back on the editor's own TSF thread.
use super::{Key, State};
use std::rc::{Rc, Weak};
use windows::{
    Win32::{
        Foundation::*,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};
use xhim_ipc::{ACTION, NEXT, PREVIOUS, REFRESH_WORDS};

pub(super) struct Actions {
    pub hwnd: HWND,
    _owner: Box<Weak<State>>,
}

impl Actions {
    pub fn new(state: &Rc<State>) -> Result<Self> {
        let owner = Box::new(Rc::downgrade(state));
        unsafe {
            let hwnd = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                None,
                WS_CHILD,
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?;
            if !SetWindowSubclass(
                hwnd,
                Some(action),
                1,
                (&*owner as *const Weak<State>) as usize,
            )
            .as_bool()
            {
                let _ = DestroyWindow(hwnd);
                return Err(E_FAIL.into());
            }
            Ok(Self {
                hwnd,
                _owner: owner,
            })
        }
    }
}

impl Drop for Actions {
    fn drop(&mut self) {
        unsafe {
            let _ = RemoveWindowSubclass(self.hwnd, Some(action), 1);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn action(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    if msg != ACTION {
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }
    let owner = unsafe { &*(data as *const Weak<State>) };
    if let Some(state) = owner.upgrade()
        && !state.busy.get()
        && wp.0 == state.revision.get()
        && state
            .list
            .borrow()
            .as_ref()
            .is_some_and(|list| list.visible.get())
    {
        let pending = state
            .pending
            .borrow()
            .as_ref()
            .map(|p| (p.ctx.clone(), p.preview.page_size));
        if let Some((ctx, page_size)) = pending {
            let key = match lp.0 as usize {
                NEXT => Key::Page(true),
                PREVIOUS => Key::Page(false),
                REFRESH_WORDS => Key::RefreshWords,
                n if n < page_size => Key::Pick(n),
                _ => return LRESULT(0),
            };
            let _ = state.dispatch(&ctx, key);
        }
    }
    LRESULT(0)
}
