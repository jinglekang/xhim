//! A native RichEdit child hosted in the CPUI layout. Only its thread runs the
//! TSF message pump, so typing in other parts of the workbench stays independent.
mod session;
#[cfg(test)]
mod tests;

use cpui::{
    Ui, Waker,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};
use session::Session;
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    thread,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Com::*, LibraryLoader::*},
        UI::{
            Controls::RichEdit::*,
            HiDpi::*,
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, Error, Result, w},
};
use xhim_core::Engine;
use xhim_engine::Server;
use xhim_tsf::LocalService;

const FOCUS: u32 = WM_APP + 1;
const CLEAR: u32 = WM_APP + 2;
const STOP: u32 = WM_APP + 3;

#[derive(Default)]
pub struct Trial {
    server: Option<Server>,
    service: Option<LocalService>,
    word_updates: Option<Receiver<bool>>,
    events: Option<Receiver<Result<isize>>>,
    edit: isize,
    bounds: Option<RECT>,
    pub error: Option<String>,
}

impl Trial {
    pub fn reload(&self, model: Arc<Engine>) {
        if let Some(server) = &self.server {
            server.reload(model);
        }
    }

    pub fn chinese(&self) -> bool {
        self.service.as_ref().is_none_or(LocalService::chinese)
    }

    fn ready(&self) -> bool {
        self.edit != 0
    }

    pub fn clear(&self) {
        if self.ready() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.edit as _)), CLEAR, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn word_update(&self) -> Option<bool> {
        self.word_updates.as_ref()?.try_iter().reduce(|a, b| a && b)
    }

    pub fn hide(&mut self) {
        if self.bounds.take().is_some() {
            unsafe {
                let hwnd = HWND(self.edit as _);
                if GetFocus() == hwnd
                    && let Ok(parent) = GetParent(hwnd)
                {
                    let _ = SetFocus(Some(parent));
                }
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    fn start(
        &mut self,
        parent: HWND,
        model: Arc<Engine>,
        store: &crate::cases::Store,
        wake: Waker,
    ) {
        let (tx, rx) = mpsc::channel();
        let (words, updates) = mpsc::channel();
        self.word_updates = Some(updates);
        let redraw = wake.clone();
        let server = match Server::local(
            model,
            Some(store.personal.clone()),
            Some(&store.root),
            move |ok| {
                let _ = words.send(ok);
                redraw.wake();
            },
        ) {
            Ok(server) => server,
            Err(error) => {
                self.error = Some(format!("无法启动本地输入引擎，{error}"));
                return;
            }
        };
        let service = LocalService::new(server.endpoint());
        self.server = Some(server);
        self.service = Some(service.clone());
        self.events = Some(rx);
        let parent = parent.0 as isize;
        // Never block the parent waiting for CreateWindowEx: Windows sends
        // synchronous messages to it while creating a cross-thread child.
        thread::spawn(move || {
            let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
                .ok()
                .and_then(|_| {
                    let result = (|| {
                        let session = Session::start(service)?;
                        let editor = Editor::new(HWND(parent as _))?;
                        if tx.send(Ok(editor.hwnd.0 as isize)).is_ok() {
                            wake.wake();
                            editor.run(&session, &wake)?;
                        }
                        Ok(())
                    })();
                    unsafe {
                        CoUninitialize();
                    }
                    result
                });
            if let Err(err) = result {
                let _ = tx.send(Err(err));
                wake.wake();
            }
        });
    }

    pub fn place(
        &mut self,
        ui: &mut Ui<'_>,
        area: cpui::Rect,
        model: &Arc<Engine>,
        store: &crate::cases::Store,
    ) {
        let Ok(handle) = ui.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return;
        };
        let parent = HWND(raw.hwnd.get() as _);
        if self.events.is_none() {
            unsafe {
                let style = GetWindowLongPtrW(parent, GWL_STYLE);
                SetWindowLongPtrW(parent, GWL_STYLE, style | WS_CLIPCHILDREN.0 as isize);
            }
            self.start(parent, model.clone(), store, ui.waker());
        }
        if let Some(rx) = &self.events {
            for event in rx.try_iter() {
                match event {
                    Ok(edit) => self.edit = edit,
                    Err(err) => {
                        self.error = Some(format!("无法启用输入体验，{err}"));
                        self.edit = 0;
                        self.bounds = None;
                    }
                }
                ui.request_repaint();
            }
        }
        if area.w <= 0. || area.h <= 0. {
            ui.request_repaint();
            return;
        }
        let px = |v: f32| (v * ui.scale_factor()).round() as i32;
        let r = RECT {
            left: px(area.x),
            top: px(area.y),
            right: px(area.x + area.w),
            bottom: px(area.y + area.h),
        };
        if !self.ready() || self.bounds == Some(r) {
            return;
        }
        let edit = HWND(self.edit as _);
        unsafe {
            let _ = SetWindowPos(
                edit,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER,
            );
            // Restoring the editor after the menu closes must not steal a
            // newly opened settings window's focus.
            if self.bounds.is_none() && ui.window_focused() {
                let _ = PostMessageW(Some(edit), FOCUS, WPARAM(0), LPARAM(0));
            }
        }
        self.bounds = Some(r);
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        if self.ready() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.edit as _)), STOP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct Editor {
    hwnd: HWND,
    font: HFONT,
}

impl Editor {
    fn new(parent: HWND) -> Result<Self> {
        unsafe {
            LoadLibraryExW(w!("Msftedit.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                MSFTEDIT_CLASS,
                w!(""),
                WS_CHILD
                    | WS_VSCROLL
                    | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32),
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?;
            SendMessageW(
                hwnd,
                EM_SETTEXTMODE,
                Some(WPARAM(TM_PLAINTEXT.0 as usize)),
                None,
            );
            SendMessageW(
                hwnd,
                EM_SETEDITSTYLE,
                Some(WPARAM(SES_USECTF as usize)),
                Some(LPARAM(SES_USECTF as isize)),
            );
            let size = (19 * GetDpiForWindow(hwnd) as i32 + 48) / 96;
            let font = CreateFontW(
                -size,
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
            );
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            Ok(Self { hwnd, font })
        }
    }

    fn run(&self, session: &Session, wake: &Waker) -> Result<()> {
        let pump = session.pump()?;
        let mut msg = MSG::default();
        let mut ok = BOOL::default();
        let mut chinese = session.chinese();
        loop {
            unsafe {
                pump.GetMessageW(&mut msg, HWND::default(), 0, 0, &mut ok)?;
            }
            match ok.0 {
                -1 => return Err(Error::from_thread()),
                0 => return Ok(()),
                _ if msg.hwnd == self.hwnd && msg.message == STOP => return Ok(()),
                _ => self.dispatch(session, &msg)?,
            }
            if session.chinese() != chinese {
                chinese = session.chinese();
                wake.wake();
            }
        }
    }

    fn dispatch(&self, session: &Session, msg: &MSG) -> Result<()> {
        unsafe {
            if msg.hwnd == self.hwnd {
                if matches!(msg.message, FOCUS | CLEAR) {
                    if msg.message == CLEAR {
                        let _ = SetFocus(None);
                        SetWindowTextW(self.hwnd, w!(""))?;
                    }
                    let _ = SetFocus(Some(self.hwnd));
                    return Ok(());
                }
                if session.handle(msg)? {
                    return Ok(());
                }
            }
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
        }
        Ok(())
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(self.font.into());
        }
    }
}
