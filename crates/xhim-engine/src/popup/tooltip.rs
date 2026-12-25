use super::{Panel, RIGHT_INSET, TEXT_GAP, TYPE_WIDTH};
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
        Personal => ("★", w!("使用了本机自定义词")),
        Completion => ("…", w!("简拼或补全")),
        Correction => ("↺", w!("邻键纠错")),
        Literal => ("=", w!("按原文输入")),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Preview,
    Candidate(usize),
    Kind(usize),
    Score(usize),
}

#[derive(Default)]
pub(super) struct Hover {
    target: Cell<Option<Target>>,
    pub(super) hwnd: Cell<HWND>,
}

impl Hover {
    fn hit(panel: &Panel, lp: LPARAM) -> Option<Target> {
        let x = lp.0 as i16 as i32;
        let y = (lp.0 >> 16) as i16 as i32;
        if y < panel.px(panel.rows_top()) {
            return (panel.full_preview.is_some()
                && (panel.px(panel.preview_left())..panel.px(panel.width - RIGHT_INSET))
                    .contains(&x))
            .then_some(Target::Preview);
        }
        let i = panel.hit(y)?;
        let left = panel.meta_left();
        if (panel.px(left)..panel.px(panel.width - 8)).contains(&x) {
            return Some(if x < panel.px(left + TYPE_WIDTH) {
                Target::Kind(i)
            } else {
                Target::Score(i)
            });
        }
        (panel.rows[i].full_text.is_some()
            && (panel.px(panel.text_left())..panel.px(left - TEXT_GAP)).contains(&x))
        .then_some(Target::Candidate(i))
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
        let Some(target) = self.target.get() else {
            return;
        };
        if Self::hit(panel, lp) != Some(target) || !self.hwnd.get().is_invalid() {
            return;
        }
        // Clipped strings live in the panel until clear() destroys the tooltip.
        let (text, mut point) = match target {
            Target::Preview => (
                PCWSTR(panel.full_preview.as_ref().unwrap().as_ptr()),
                POINT {
                    x: panel.px(panel.preview_left()),
                    y: panel.px(panel.rows_top()),
                },
            ),
            Target::Candidate(i) => (
                PCWSTR(panel.rows[i].full_text.as_ref().unwrap().as_ptr()),
                POINT {
                    x: panel.px(panel.text_left()),
                    y: panel.row_rect(i).bottom,
                },
            ),
            Target::Kind(i) | Target::Score(i) => {
                let text = if matches!(target, Target::Score(_)) {
                    w!("相对排序分，最高 100 分，各页统一计算，非正确率")
                } else {
                    legend(panel.rows[i].kind).1
                };
                (
                    text,
                    POINT {
                        x: panel.px(panel.width + 4),
                        y: panel.row_rect(i).top,
                    },
                )
            }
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
            if matches!(target, Target::Preview | Target::Candidate(_)) {
                let wrap = panel.px((panel.width - 60).clamp(100, 600));
                SendMessageW(tip, TTM_SETMAXTIPWIDTH, None, Some(LPARAM(wrap as isize)));
            }
            self.hwnd.set(tip);
            let pos = (point.x as u16 as u32) | ((point.y as u32) << 16);
            SendMessageW(tip, TTM_TRACKPOSITION, None, Some(LPARAM(pos as isize)));
            SendMessageW(tip, TTM_TRACKACTIVATE, Some(WPARAM(1)), Some(info));
        }
    }
}
