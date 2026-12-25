//! Resolve a screen-space anchor even for editors without a native caret.
use windows::Win32::{
    Foundation::*,
    Graphics::Gdi::ClientToScreen,
    UI::{Input::KeyboardAndMouse::GetFocus, TextServices::*, WindowsAndMessaging::*},
};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    pub rect: RECT,
    pub hwnd: HWND,
    pub approximate: bool,
}

fn visible(hwnd: HWND) -> bool {
    unsafe {
        !hwnd.is_invalid()
            && IsWindowVisible(hwnd).as_bool()
            && !IsIconic(GetAncestor(hwnd, GA_ROOT)).as_bool()
    }
}

// XAML can give both TSF and GetFocus the same invisible, zero-size input
// site. Its visible frame supplies the DPI, while TSF supplies screen bounds.
fn anchor_window(owner: HWND, focus: HWND) -> Option<HWND> {
    if visible(owner) {
        return Some(owner);
    }
    unsafe {
        let windowless = owner.is_invalid() || GetParent(owner).ok() == Some(HWND_MESSAGE);
        if focus.is_invalid() {
            return windowless.then_some(HWND::default());
        }
        let frame = GetAncestor(focus, GA_ROOT);
        if !windowless && GetAncestor(owner, GA_ROOT) != frame {
            // A hidden document in another window must not borrow this focus.
            return None;
        }
        if visible(focus) {
            return Some(focus);
        }
        visible(frame).then_some(frame)
    }
}

fn text_rect(view: &ITfContextView, ec: u32, range: &ITfRange) -> Option<RECT> {
    let extent = |r: &ITfRange| {
        let mut rect = RECT::default();
        unsafe {
            view.GetTextExt(ec, r, &mut rect, &mut Default::default())
                .ok()?;
        }
        (rect.bottom > rect.top && rect.right >= rect.left).then_some(rect)
    };
    if let Some(rect) = extent(range) {
        return Some(rect);
    }
    // Windowless editors may only implement bounds for nonempty ranges.
    // Work on a copy and keep the document's actual selection intact.
    unsafe {
        if !range.IsEmpty(ec).ok()?.as_bool() {
            return None;
        }
        let previous = range.Clone().ok()?;
        let mut moved = 0;
        previous
            .ShiftStart(ec, -1, &mut moved, std::ptr::null())
            .ok()?;
        if moved != -1 {
            return None;
        }
        let rect = extent(&previous)?;
        Some(RECT {
            left: rect.right,
            ..rect
        })
    }
}

fn native_caret(focus: HWND) -> Option<RECT> {
    if !visible(focus) {
        return None;
    }
    unsafe {
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(GetWindowThreadProcessId(focus, None), &mut gui).ok()?;
        let caret = gui.hwndCaret;
        if gui.hwndFocus != focus
            || !visible(caret)
            || GetAncestor(caret, GA_ROOT) != GetAncestor(focus, GA_ROOT)
        {
            return None;
        }
        let mut point = POINT {
            x: gui.rcCaret.left,
            y: gui.rcCaret.top,
        };
        ClientToScreen(caret, &mut point).ok().ok()?;
        Some(RECT {
            left: point.x,
            right: point.x,
            top: point.y,
            bottom: point.y + (gui.rcCaret.bottom - gui.rcCaret.top).max(1),
        })
    }
}

pub(super) fn locate(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Option<Anchor> {
    unsafe {
        let view = ctx.GetActiveView().ok();
        let owner = view
            .as_ref()
            .and_then(|v| v.GetWnd().ok())
            .unwrap_or_default();
        let focus = GetFocus();
        let hwnd = anchor_window(owner, focus)?;
        if let Some(rect) = view.as_ref().and_then(|v| text_rect(v, ec, range)) {
            return Some(Anchor {
                rect,
                hwnd,
                approximate: false,
            });
        }
        let same_window =
            !focus.is_invalid() && GetAncestor(focus, GA_ROOT) == GetAncestor(hwnd, GA_ROOT);
        if same_window && let Some(rect) = native_caret(focus) {
            return Some(Anchor {
                rect,
                hwnd: focus,
                approximate: false,
            });
        }
        // A TSF view can temporarily have no layout and no native caret. Anchor
        // to the visible field until the read session gets the final text bounds.
        let mut rect = view
            .as_ref()
            .and_then(|v| v.GetScreenExt().ok())
            .unwrap_or_default();
        if rect.bottom <= rect.top || rect.right <= rect.left {
            let field = if same_window && visible(focus) {
                focus
            } else {
                hwnd
            };
            if !visible(field) {
                return None;
            }
            GetWindowRect(field, &mut rect).ok()?;
            if rect.bottom <= rect.top || rect.right <= rect.left {
                return None;
            }
        }
        rect.right = rect.left;
        rect.bottom = rect.bottom.min(rect.top + 24);
        Some(Anchor {
            rect,
            hwnd,
            approximate: true,
        })
    }
}
