use super::input::{CustomWord, Input, Key};
#[cfg(test)]
mod tests;
mod tooltip;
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
            Controls::{WM_MOUSEHOVER, WM_MOUSELEAVE},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, Result, w},
};

const MIN_WIDTH: i32 = 282;
const INFO_WIDTH: i32 = 180;
const INFO_ROW: i32 = 26;
const INFO_VALUE_LEFT: i32 = 60;
const HEADER: i32 = 33;
const ROW: i32 = 32;
const ROW_GAP: i32 = 4;
const PAD: i32 = 5;
const RADIUS: i32 = 10;
const META_WIDTH: i32 = 48;
const REMOVE_WIDTH: i32 = 96;
const TYPE_WIDTH: i32 = 20;
const RIGHT_INSET: i32 = 14;
const TEXT_GAP: i32 = 10;
const NORMAL: i32 = 16;
const SMALL: i32 = 13;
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

struct Row {
    text: String,
    full_text: Option<HSTRING>,
    kind: xhim_core::ChoiceKind,
    score: u8,
    removable: Option<CustomWord>,
}

impl Row {
    // Reserve the action area before opening it so a button never covers the word.
    fn trailing_width(&self) -> i32 {
        if self.removable.is_some() {
            REMOVE_WIDTH
        } else {
            META_WIDTH
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    digits: bool,
    preview: String,
    full_preview: Option<HSTRING>,
    width: i32,
    rows: Vec<Row>,
    info: Vec<(String, String)>,
    highlighted: usize,
    dpi: i32,
}

impl Panel {
    pub(super) fn from_input(input: &Input) -> Self {
        if input.is_info() {
            // Read-only details have no candidate metadata or mouse targets.
            let info = (0..input.choice_count())
                .filter_map(|i| input.choice_text(i))
                .map(|text| {
                    let (name, value) = text.split_once(' ').unwrap_or(("", text));
                    (name.to_owned(), value.to_owned())
                })
                .collect();
            return Self {
                info,
                width: INFO_WIDTH,
                dpi: 96,
                ..Self::default()
            };
        }
        let size = input.page_size();
        let start = input.page() * size;
        let mut preview = String::new();
        if (!input.candidates.prefix.is_empty() || !input.candidates.suffix.is_empty())
            && let Some(index) = input.highlighted_whole()
        {
            let text = input.candidates.text(index);
            if text != input.display.text && text != input.edit.keys() {
                preview = text;
            }
        }
        Self {
            digits: input.digits,
            highlighted: input.highlighted % size,
            preview,
            full_preview: None,
            width: MIN_WIDTH,
            info: Vec::new(),
            rows: (start..(start + size).min(input.choices.len()))
                .map(|i| Row {
                    text: input.choice_text(i).unwrap().into(),
                    full_text: None,
                    kind: input.choices[i].kind,
                    score: input.choices[i].score,
                    removable: input.custom_word_snapshot(i),
                })
                .collect(),
            dpi: 96,
        }
    }

    fn px(&self, n: i32) -> i32 {
        (n * self.dpi + 48) / 96
    }

    fn text_left(&self) -> i32 {
        if self.digits { 13 } else { 40 }
    }

    fn preview_left(&self) -> i32 {
        if self.digits { 52 } else { 13 }
    }

    fn meta_left(&self) -> i32 {
        self.width - RIGHT_INSET - META_WIDTH
    }

    fn remove_rect(&self, row: usize) -> RECT {
        let top = self.row_top(row);
        RECT {
            left: self.px(self.width - RIGHT_INSET - REMOVE_WIDTH),
            top: self.px(top + 3),
            right: self.px(self.width - RIGHT_INSET),
            bottom: self.px(top + ROW - 3),
        }
    }

    fn font(&self, size: i32) -> HFONT {
        unsafe {
            CreateFontW(
                -self.px(size),
                0,
                0,
                0,
                400,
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
        }
    }

    // Measure the visible page with the same GDI fonts and flags used for drawing.
    // Round the text outwards and the monitor inwards at fractional DPI scales.
    fn fit_width(&mut self, hwnd: HWND, work_px: i32) {
        let limit = work_px * 96 / self.dpi;
        let min_width = if self.info.is_empty() {
            MIN_WIDTH
        } else {
            INFO_WIDTH
        };
        let mut width = min_width.min(limit);
        let row_insets = self.text_left() + TEXT_GAP + RIGHT_INSET;
        let preview_insets = self.preview_left() + RIGHT_INSET;
        let dpi = self.dpi;
        unsafe {
            let dc = GetDC(Some(hwnd));
            if dc.is_invalid() {
                self.width = width;
                return;
            }
            let mut buf = Vec::new();
            let mut measure = |text: &str, insets: i32| {
                buf.clear();
                buf.extend(text.encode_utf16());
                let mut bounds = RECT::default();
                DrawTextW(
                    dc,
                    &mut buf,
                    &mut bounds,
                    DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT,
                );
                let needed = insets + (bounds.right * 96 + dpi - 1) / dpi + 1;
                width = width.max(needed.min(limit));
                (needed > limit).then(|| HSTRING::from(text))
            };
            let normal = self.font(NORMAL);
            let old = SelectObject(dc, normal.into());
            for (_, value) in &self.info {
                measure(value, INFO_VALUE_LEFT + RIGHT_INSET);
            }
            for row in &mut self.rows {
                row.full_text = measure(&row.text, row_insets + row.trailing_width());
            }
            SelectObject(dc, old);
            let _ = DeleteObject(normal.into());
            if !self.preview.is_empty() {
                let small = self.font(SMALL);
                SelectObject(dc, small.into());
                self.full_preview = measure(&self.preview, preview_insets);
                SelectObject(dc, old);
                let _ = DeleteObject(small.into());
            }
            ReleaseDC(Some(hwnd), dc);
        }
        self.width = width;
    }

    fn has_header(&self) -> bool {
        self.digits || !self.preview.is_empty()
    }

    fn rows_top(&self) -> i32 {
        if self.has_header() { HEADER } else { PAD }
    }

    fn row_top(&self, i: usize) -> i32 {
        self.rows_top() + (ROW + ROW_GAP) * i as i32
    }

    fn height(&self) -> i32 {
        if !self.info.is_empty() {
            return PAD * 2 + self.info.len() as i32 * INFO_ROW;
        }
        let n = self.rows.len();
        self.rows_top() + ROW * n as i32 + ROW_GAP * n.saturating_sub(1) as i32 + PAD
    }

    fn size(&self) -> (i32, i32) {
        (self.px(self.width), self.px(self.height()))
    }

    fn row_rect(&self, i: usize) -> RECT {
        let top = self.row_top(i);
        RECT {
            left: self.px(PAD),
            top: self.px(top),
            right: self.px(self.width - PAD),
            bottom: self.px(top + ROW),
        }
    }

    fn hit(&self, y: i32) -> Option<usize> {
        (0..self.rows.len()).find(|&i| {
            let r = self.row_rect(i);
            (r.top..r.bottom).contains(&y)
        })
    }

    fn outline(&self) -> HRGN {
        let (right, bottom) = self.size();
        rounded(
            RECT {
                right,
                bottom,
                ..Default::default()
            },
            self.px(RADIUS),
        )
    }

    fn paint(&self, dc: HDC, hovered: Option<usize>, remove: Option<RemoveButton>) {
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
        let height = self.height();
        // SetWindowRgn already clips the outer corners. Filling the same rounded
        // region again can block the first paint past the keyboard IPC deadline.
        unsafe {
            let brush = CreateSolidBrush(color(0xd8dde3));
            FillRect(dc, &rect(0, 0, self.width, height), brush);
            let _ = DeleteObject(brush.into());
        }
        fill(rect(1, 1, self.width - 2, height - 2), RADIUS - 1, 0xffffff);
        let small = self.font(SMALL);
        let normal = self.font(NORMAL);
        unsafe {
            let old = SelectObject(dc, small.into());
            let bg = SetBkMode(dc, TRANSPARENT);
            if self.digits {
                label("数字", rect(13, 0, 33, HEADER), RED, DT_LEFT);
            }
            if !self.preview.is_empty() {
                let x = self.preview_left();
                label(
                    &self.preview,
                    rect(x, 0, self.width - x - RIGHT_INSET, HEADER),
                    MUTED,
                    DT_LEFT,
                );
            }
            for (i, (name, value)) in self.info.iter().enumerate() {
                let y = PAD + i as i32 * INFO_ROW;
                SelectObject(dc, small.into());
                label(
                    name,
                    rect(
                        RIGHT_INSET,
                        y,
                        INFO_VALUE_LEFT - RIGHT_INSET - TEXT_GAP,
                        INFO_ROW,
                    ),
                    MUTED,
                    DT_LEFT,
                );
                SelectObject(dc, normal.into());
                label(
                    value,
                    rect(
                        INFO_VALUE_LEFT,
                        y,
                        self.width - INFO_VALUE_LEFT - RIGHT_INSET,
                        INFO_ROW,
                    ),
                    INK,
                    DT_LEFT,
                );
            }
            for (i, row) in self.rows.iter().enumerate() {
                let y = self.row_top(i);
                let selected = i == self.highlighted;
                let background = match (selected, hovered == Some(i)) {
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
                        &((i + 1) % 10).to_string(),
                        rect(8, y, 26, ROW),
                        if selected { RED } else { MUTED },
                        DT_CENTER,
                    );
                }
                SelectObject(dc, normal.into());
                let x = self.text_left();
                let right = self.width - RIGHT_INSET - row.trailing_width();
                label(
                    &row.text,
                    rect(x, y, right - x - TEXT_GAP, ROW),
                    if selected { RED } else { INK },
                    DT_LEFT,
                );
                SelectObject(dc, small.into());
                if let Some(button) = remove.filter(|button| button.row == i) {
                    let area = self.remove_rect(i);
                    let (ink, bg) = if button.hovered {
                        (0xffffff, RED)
                    } else {
                        (RED, 0xffffff)
                    };
                    fill(area, RADIUS - PAD, bg);
                    label("删除自定义词", area, ink, DT_CENTER);
                    continue;
                }
                let meta = self.meta_left();
                let tint = if selected { RED } else { MUTED };
                label(
                    tooltip::legend(row.kind).0,
                    rect(meta, y, TYPE_WIDTH, ROW),
                    tint,
                    DT_CENTER,
                );
                label(
                    &row.score.to_string(),
                    rect(meta + TYPE_WIDTH, y, META_WIDTH - TYPE_WIDTH, ROW),
                    tint,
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct RemoveButton {
    row: usize,
    hovered: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Click {
    Pick(usize),
    Remove(usize),
}

struct View {
    panel: RefCell<Panel>,
    hovered: Cell<Option<usize>>,
    button: Cell<Option<RemoveButton>>,
    pressed: Cell<Option<Click>>,
    tip: tooltip::Hover,
    notify: Rc<dyn Fn(Key)>,
    remove: Rc<dyn Fn(CustomWord)>,
}

impl View {
    fn hit(&self, lp: LPARAM) -> Option<usize> {
        let y = (lp.0 >> 16) as i16 as i32;
        self.panel.try_borrow().ok()?.hit(y)
    }

    fn remove_at(&self, lp: LPARAM) -> Option<RemoveButton> {
        let row = self.hit(lp)?;
        let panel = self.panel.try_borrow().ok()?;
        panel.rows[row].removable.as_ref()?;
        let rect = panel.remove_rect(row);
        let hovered = (rect.left..rect.right).contains(&(lp.0 as i16 as i32))
            && (rect.top..rect.bottom).contains(&((lp.0 >> 16) as i16 as i32));
        Some(RemoveButton { row, hovered })
    }

    fn click(&self, lp: LPARAM) -> Option<Click> {
        if let Some(button) = self.button.get() {
            let target = self.remove_at(lp)?;
            return (target.row == button.row && target.hovered)
                .then_some(Click::Remove(target.row));
        }
        self.hit(lp).map(Click::Pick)
    }

    fn set_button(&self, hwnd: HWND, button: Option<RemoveButton>) {
        let old = self.button.replace(button);
        if old != button {
            if !button.is_some_and(|b| b.hovered) {
                self.pressed.set(None);
            }
            self.redraw(hwnd, old.map(|b| b.row), button.map(|b| b.row));
        }
    }

    fn redraw(&self, hwnd: HWND, old: Option<usize>, new: Option<usize>) {
        if let Ok(panel) = self.panel.try_borrow() {
            for i in old.into_iter().chain(new.filter(|&i| Some(i) != old)) {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&panel.row_rect(i)), false);
                }
            }
        }
    }

    fn cancel(&self, hwnd: HWND) {
        self.tip.clear();
        self.pressed.set(None);
        self.set_button(hwnd, None);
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
        }
        self.redraw(hwnd, old, row);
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
                        panel.paint(dc, view.hovered.get(), view.button.get());
                    }
                    let _ = EndPaint(hwnd, &ps);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    view.hover(hwnd, view.hit(lp));
                    if let Some(button) = view.button.get() {
                        view.set_button(hwnd, view.remove_at(lp).filter(|b| b.row == button.row));
                    }
                    if view.button.get().is_none()
                        && let Ok(panel) = view.panel.try_borrow()
                    {
                        view.tip.track(hwnd, &panel, lp);
                    }
                    return LRESULT(0);
                }
                WM_MOUSEHOVER => {
                    if let Ok(panel) = view.panel.try_borrow() {
                        view.tip.show(hwnd, &panel, lp);
                    }
                    return LRESULT(0);
                }
                WM_MOUSELEAVE | WM_CANCELMODE | WM_CLOSE => {
                    view.cancel(hwnd);
                    view.hover(hwnd, None);
                    return LRESULT(0);
                }
                WM_RBUTTONUP => {
                    // Keep keyboard IPC pumping. A modal popup would block the engine thread.
                    view.tip.clear();
                    view.pressed.set(None);
                    view.hover(hwnd, view.hit(lp));
                    view.set_button(hwnd, view.remove_at(lp));
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    view.tip.clear();
                    view.pressed.set(view.click(lp));
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    let click = view.pressed.take().filter(|&c| view.click(lp) == Some(c));
                    view.cancel(hwnd);
                    match click {
                        Some(Click::Pick(row)) => view.notify.clone()(Key::Pick(row)),
                        Some(Click::Remove(row)) => {
                            let word = view
                                .panel
                                .try_borrow()
                                .ok()
                                .and_then(|p| p.rows.get(row)?.removable.clone());
                            if let Some(word) = word {
                                view.remove.clone()(word);
                            }
                        }
                        None => {}
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    view.cancel(hwnd);
                    if view.panel.try_borrow().is_ok_and(|p| !p.rows.is_empty()) {
                        view.notify.clone()(Key::Page(((wp.0 >> 16) as i16) < 0));
                    }
                    return LRESULT(0);
                }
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
    pub fn new(
        notify: impl Fn(Key) + 'static,
        remove: impl Fn(CustomWord) + 'static,
    ) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let class = HSTRING::from(format!(
            "XHIM.Candidates.{}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let instance =
            HINSTANCE(unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? }.0);
        let view = Box::new(View {
            panel: RefCell::default(),
            hovered: Cell::default(),
            button: Cell::default(),
            pressed: Cell::default(),
            tip: tooltip::Hover::default(),
            notify: Rc::new(notify),
            remove: Rc::new(remove),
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
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*view as *const View) as _);
            Ok(Self {
                hwnd,
                class,
                instance,
                view,
            })
        }
    }

    fn set_panel(&self, panel: Panel) -> Result<()> {
        self.view.cancel(self.hwnd);
        if self.view.panel.borrow().size() != panel.size() {
            let region = panel.outline();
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
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(MonitorFromRect(&caret, MONITOR_DEFAULTTONEAREST), &mut info).ok()?;
            panel.fit_width(self.hwnd, info.rcWork.right - info.rcWork.left);
            let (width, height) = panel.size();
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
        self.view.cancel(self.hwnd);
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
        self.hide();
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(&self.class, Some(self.instance));
        }
    }
}
