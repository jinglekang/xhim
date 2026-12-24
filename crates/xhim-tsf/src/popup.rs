use super::{
    input::{Input, Key, PAGE},
    module,
};
#[cfg(test)]
mod tests;
use std::{
    cell::{Cell, RefCell},
    mem::size_of,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Accessibility::NotifyWinEvent,
            Controls::WM_MOUSELEAVE,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Result, w},
};

const WIDTH: i32 = 282;
const HEADER: i32 = 33;
const ROW: i32 = 32;
const PAD: i32 = 5;
const RADIUS: i32 = 10;
const PAGE_WIDTH: i32 = 60;
const INK: u32 = 0x1b2636;
const MUTED: u32 = 0x596575;
const RED: u32 = 0xab372d;
const PRIMARY: u32 = 0xfbece8;
const PRIMARY_HOVER: u32 = 0xf8d9d2;
const HOVER: u32 = 0xeceff4;

fn color(rgb: u32) -> COLORREF {
    COLORREF(rgb.swap_bytes() >> 8)
}

fn rounded(area: RECT, radius: i32) -> HRGN {
    // CreateRoundRectRgn drops the last pixel on both axes relative to a RECT.
    unsafe {
        CreateRoundRectRgn(
            area.left,
            area.top,
            area.right + 1,
            area.bottom + 1,
            radius * 2,
            radius * 2,
        )
    }
}

#[derive(Default)]
pub(super) struct Panel {
    digits: bool,
    preview: String,
    page: String,
    rows: Vec<String>,
    dpi: i32,
}

impl Panel {
    pub(super) fn from_input(input: &Input) -> Self {
        let start = input.page * PAGE;
        let items = &input.candidates.items;
        let pages = items.len().div_ceil(PAGE);
        let mut preview = String::new();
        if !input.candidates.prefix.is_empty() || !input.candidates.suffix.is_empty() {
            let text = input.candidates.text(start);
            if text != input.display.text && text != input.edit.keys() {
                preview = text;
            }
        }
        Self {
            digits: input.digits,
            preview,
            page: if pages > 1 {
                format!("{} / {pages}", input.page + 1)
            } else {
                String::new()
            },
            rows: items
                .iter()
                .skip(start)
                .take(PAGE)
                .map(|c| c.text.clone())
                .collect(),
            dpi: 96,
        }
    }

    fn px(&self, n: i32) -> i32 {
        (n * self.dpi + 48) / 96
    }

    fn has_header(&self) -> bool {
        self.digits || !self.preview.is_empty()
    }

    fn rows_top(&self) -> i32 {
        if self.has_header() { HEADER } else { PAD }
    }

    fn height(&self) -> i32 {
        self.rows_top() + ROW * self.rows.len() as i32 + PAD
    }

    fn size(&self) -> (i32, i32) {
        (self.px(WIDTH), self.px(self.height()))
    }

    fn row_rect(&self, i: usize) -> RECT {
        let top = self.rows_top() + ROW * i as i32;
        RECT {
            left: self.px(PAD),
            top: self.px(top),
            right: self.px(WIDTH - PAD),
            bottom: self.px(top + ROW),
        }
    }

    fn hit(&self, y: i32) -> Option<usize> {
        (0..self.rows.len()).find(|&i| {
            let r = self.row_rect(i);
            (r.top..r.bottom).contains(&y)
        })
    }

    fn paint(&self, dc: HDC, hovered: Option<usize>) {
        let px = |v| self.px(v);
        let rect = |x, y, w, h| RECT {
            left: px(x),
            top: px(y),
            right: px(x + w),
            bottom: px(y + h),
        };
        let fill = |area, radius, rgb| unsafe {
            let region = rounded(area, px(radius));
            let brush = CreateSolidBrush(color(rgb));
            let _ = FillRgn(dc, region, brush);
            let _ = DeleteObject(brush.into());
            let _ = DeleteObject(region.into());
        };
        let label = |s: &str, mut area, rgb, align| unsafe {
            let mut buf: Vec<_> = s.encode_utf16().collect();
            SetTextColor(dc, color(rgb));
            DrawTextW(
                dc,
                &mut buf,
                &mut area,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | align,
            );
        };
        let font = |size, weight| unsafe {
            CreateFontW(
                -px(size),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            )
        };
        let height = self.height();
        fill(rect(0, 0, WIDTH, height), RADIUS, 0xd8dde3);
        fill(rect(1, 1, WIDTH - 2, height - 2), RADIUS - 1, 0xffffff);
        let small = font(13, 400);
        let normal = font(16, 400);
        unsafe {
            let old = SelectObject(dc, small.into());
            let bg = SetBkMode(dc, TRANSPARENT);
            let page_width = if self.page.is_empty() { 0 } else { PAGE_WIDTH };
            let top = self.rows_top();
            if self.digits {
                label("数字", rect(13, 0, 33, HEADER), RED, DT_LEFT);
            }
            if !self.preview.is_empty() {
                let x = if self.digits { 52 } else { 13 };
                label(
                    &self.preview,
                    rect(x, 0, WIDTH - x - 14 - page_width, HEADER),
                    MUTED,
                    DT_LEFT,
                );
            }
            for (i, text) in self.rows.iter().enumerate() {
                let y = top + i as i32 * ROW;
                let background = match (i == 0, hovered == Some(i)) {
                    (true, true) => Some(PRIMARY_HOVER),
                    (true, false) => Some(PRIMARY),
                    (false, true) => Some(HOVER),
                    (false, false) => None,
                };
                if let Some(rgb) = background {
                    fill(self.row_rect(i), RADIUS - PAD, rgb);
                }
                SelectObject(dc, small.into());
                if !self.digits {
                    label(
                        &(i + 1).to_string(),
                        rect(8, y, 26, ROW),
                        if i == 0 { RED } else { MUTED },
                        DT_CENTER,
                    );
                }
                SelectObject(dc, normal.into());
                let x = if self.digits { 13 } else { 40 };
                let right = if i == 0 && !self.has_header() {
                    14 + page_width
                } else {
                    12
                };
                label(
                    text,
                    rect(x, y, WIDTH - x - right, ROW),
                    if i == 0 { RED } else { INK },
                    DT_LEFT,
                );
            }
            if !self.page.is_empty() {
                let (y, h) = if self.has_header() {
                    (0, HEADER)
                } else {
                    (top, ROW)
                };
                SelectObject(dc, small.into());
                label(
                    &self.page,
                    rect(WIDTH - 14 - PAGE_WIDTH, y, PAGE_WIDTH, h),
                    MUTED,
                    DT_RIGHT,
                );
            }
            SetBkMode(dc, BACKGROUND_MODE(bg as u32));
            SelectObject(dc, old);
            let _ = DeleteObject(normal.into());
            let _ = DeleteObject(small.into());
        }
    }
}

struct View {
    panel: RefCell<Panel>,
    hovered: Cell<Option<usize>>,
    notify: Rc<dyn Fn(Key)>,
}

impl View {
    fn hit(&self, lp: LPARAM) -> Option<usize> {
        let y = (lp.0 >> 16) as i16 as i32;
        self.panel.try_borrow().ok()?.hit(y)
    }

    fn hover(&self, hwnd: HWND, row: Option<usize>) {
        let old = self.hovered.replace(row);
        if old == row {
            return;
        }
        unsafe {
            if old.is_none() {
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                });
            }
            if let Ok(panel) = self.panel.try_borrow() {
                for i in old.into_iter().chain(row) {
                    let _ = InvalidateRect(Some(hwnd), Some(&panel.row_rect(i)), false);
                }
            }
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const View;
        if let Some(view) = data.as_ref() {
            match msg {
                WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut ps);
                    if let Ok(panel) = view.panel.try_borrow() {
                        panel.paint(dc, view.hovered.get());
                    }
                    let _ = EndPaint(hwnd, &ps);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    view.hover(hwnd, view.hit(lp));
                    return LRESULT(0);
                }
                WM_MOUSELEAVE => {
                    view.hover(hwnd, None);
                    return LRESULT(0);
                }
                WM_LBUTTONUP | WM_MOUSEWHEEL => {
                    let action = if msg == WM_MOUSEWHEEL {
                        Some(Key::Page(((wp.0 >> 16) as i16) < 0))
                    } else {
                        view.hit(lp).map(Key::Pick)
                    };
                    if let Some(key) = action {
                        let send = view.notify.clone();
                        send(key);
                    }
                    return LRESULT(0);
                }
                WM_CLOSE => return LRESULT(0),
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn position(caret: RECT, work: RECT, width: i32, height: i32, gap: i32) -> (i32, i32) {
    let x = caret
        .left
        .clamp(work.left, (work.right - width).max(work.left));
    let y = if caret.bottom + gap + height <= work.bottom {
        caret.bottom + gap
    } else {
        caret.top - gap - height
    };
    (x, y.clamp(work.top, (work.bottom - height).max(work.top)))
}

pub struct Popup {
    hwnd: HWND,
    class: HSTRING,
    instance: HINSTANCE,
    view: Box<View>,
}

impl Popup {
    pub fn new(notify: impl Fn(Key) + 'static) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let class = HSTRING::from(format!(
            "XHIM.Candidates.{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let instance = HINSTANCE(module()?.0);
        let view = Box::new(View {
            panel: RefCell::default(),
            hovered: Cell::default(),
            notify: Rc::new(notify),
        });
        unsafe {
            let wc = WNDCLASSW {
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: windows::core::PCWSTR(class.as_ptr()),
                lpfnWndProc: Some(window_proc),
                style: CS_DROPSHADOW,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                &class,
                w!("行鹤候选"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
            .inspect_err(|_| {
                let _ = UnregisterClassW(&class, Some(instance));
            })?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*view as *const View) as isize);
            Ok(Self {
                hwnd,
                class,
                instance,
                view,
            })
        }
    }

    fn set_panel(&self, panel: Panel) -> Result<()> {
        let (right, bottom) = panel.size();
        if self.view.panel.borrow().size() != (right, bottom) {
            let region = rounded(
                RECT {
                    right,
                    bottom,
                    ..Default::default()
                },
                panel.px(RADIUS),
            );
            // Windows owns the region after a successful SetWindowRgn.
            unsafe {
                if region.is_invalid() {
                    return Err(E_OUTOFMEMORY.into());
                }
                if SetWindowRgn(self.hwnd, Some(region), false) == 0 {
                    let _ = DeleteObject(region.into());
                    return Err(E_FAIL.into());
                }
            }
        }
        self.view.panel.replace(panel);
        self.view.hovered.set(None);
        Ok(())
    }

    pub fn show(&self, mut panel: Panel, caret: RECT, owner: HWND) -> Result<()> {
        unsafe {
            panel.dpi = GetDpiForWindow(owner).clamp(96, 768) as i32;
            let (width, height) = panel.size();
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST), &mut info).ok()?;
            let (x, y) = position(caret, info.rcWork, width, height, panel.px(5));
            self.set_panel(panel)?;
            let visible = IsWindowVisible(self.hwnd).as_bool();
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            )?;
            let _ = InvalidateRect(Some(self.hwnd), None, false);
            NotifyWinEvent(
                if visible {
                    EVENT_OBJECT_IME_CHANGE
                } else {
                    EVENT_OBJECT_IME_SHOW
                },
                self.hwnd,
                OBJID_CLIENT.0,
                CHILDID_SELF as i32,
            );
        }
        Ok(())
    }

    pub fn hide(&self) {
        self.view.hovered.set(None);
        unsafe {
            if ShowWindow(self.hwnd, SW_HIDE).as_bool() {
                NotifyWinEvent(
                    EVENT_OBJECT_IME_HIDE,
                    self.hwnd,
                    OBJID_CLIENT.0,
                    CHILDID_SELF as i32,
                );
            }
        }
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(&self.class, Some(self.instance));
        }
    }
}
