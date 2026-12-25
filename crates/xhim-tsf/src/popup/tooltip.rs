use super::{META_WIDTH, Panel, WIDTH};
use std::{cell::Cell, mem::size_of};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::ClientToScreen,
        UI::{Controls::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{PCWSTR, PWSTR, w},
};
use xhim_core::ChoiceKind;

pub(super) fn legend(kind: ChoiceKind) -> (&'static str, PCWSTR) {
    use ChoiceKind::*;
    match kind {
        Word => ("◆", w!("词语")),
        Character => ("●", w!("单字")),
        Phrase => ("≡", w!("整句或组合短语")),
        Prefix => ("→", w!("分步选字，选中后继续选择剩余部分")),
        English => ("A", w!("英文")),
        Mixed => ("A+", w!("中英混输")),
        Personal => ("★", w!("个人词库中的首选词")),
        Completion => ("…", w!("简拼或补全")),
        Correction => ("↺", w!("邻键纠错")),
        Literal => ("=", w!("按原文输入")),
    }
}

// Track only the two metadata columns, so browsing or clicking text stays unobstructed.
#[derive(Default)]
pub(super) struct Hover {
    target: Cell<Option<(usize, bool)>>,
    pub(super) hwnd: Cell<HWND>,
}

impl Hover {
    fn hit(panel: &Panel, lp: LPARAM) -> Option<(usize, bool)> {
        let x = lp.0 as i16 as i32;
        let i = panel.hit((lp.0 >> 16) as i16 as i32)?;
        let left = WIDTH - 14 - META_WIDTH;
        (panel.px(left)..panel.px(WIDTH - 8))
            .contains(&x)
            .then_some((i, x >= panel.px(left + 20)))
    }

    pub(super) fn clear(&self) {
        self.target.set(None);
        let hwnd = self.hwnd.take();
        if !hwnd.is_invalid() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    pub(super) fn track(&self, owner: HWND, panel: &Panel, lp: LPARAM) {
        let target = Self::hit(panel, lp);
        if self.target.get() == target {
            return;
        }
        self.clear();
        if target.is_some() {
            self.target.set(target);
            unsafe {
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_HOVER | TME_LEAVE,
                    hwndTrack: owner,
                    dwHoverTime: 350,
                });
            }
        }
    }

    pub(super) fn show(&self, owner: HWND, panel: &Panel, lp: LPARAM) {
        let Some((i, number)) = self.target.get() else {
            return;
        };
        if Self::hit(panel, lp) != Some((i, number)) || !self.hwnd.get().is_invalid() {
            return;
        }
        let text = if number {
            w!("相对排序分，最高 100 分，各页统一计算，非正确率")
        } else {
            legend(panel.rows[i].kind).1
        };
        let mut point = POINT {
            x: panel.px(WIDTH + 4),
            y: panel.row_rect(i).top,
        };
        unsafe {
            if !ClientToScreen(owner, &mut point).as_bool() {
                return;
            }
            let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_WIN95_CLASSES,
            });
            let Ok(tip) = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX | TTS_NOANIMATE | TTS_NOFADE),
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                None,
                None,
            ) else {
                return;
            };
            let tool = TTTOOLINFOW {
                // The TSF host chooses the common controls manifest. Only pass
                // the fields up to lParam, which are shared by both layouts.
                cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
                uFlags: TTF_TRACK | TTF_TRANSPARENT,
                hwnd: owner,
                uId: 1,
                lpszText: PWSTR(text.as_ptr().cast_mut()),
                ..Default::default()
            };
            let info = LPARAM((&tool as *const TTTOOLINFOW) as isize);
            if SendMessageW(tip, TTM_ADDTOOLW, None, Some(info)).0 == 0 {
                let _ = DestroyWindow(tip);
                return;
            }
            self.hwnd.set(tip);
            let pos = (point.x as u16 as u32) | ((point.y as u32) << 16);
            SendMessageW(tip, TTM_TRACKPOSITION, None, Some(LPARAM(pos as isize)));
            SendMessageW(tip, TTM_TRACKACTIVATE, Some(WPARAM(1)), Some(info));
        }
    }
}
