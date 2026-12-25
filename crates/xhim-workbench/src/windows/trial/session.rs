//! The trial editor owns its TSF document. It never changes the system keyboard.
use windows::{
    Win32::{
        System::Com::*,
        UI::{Input::KeyboardAndMouse::GetFocus, TextServices::*, WindowsAndMessaging::*},
    },
    core::{Interface, Result},
};
use xhim_tsf::{LocalService, TextSession};

struct ActiveThread(ITfThreadMgr);

impl Drop for ActiveThread {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Deactivate();
        }
    }
}

pub(super) struct Session {
    // Disconnect the sinks before deactivating TSF, including on startup failure.
    input: TextSession,
    thread: ActiveThread,
}

impl Session {
    pub(super) fn start(service: LocalService) -> Result<Self> {
        let (thread, client) = unsafe {
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)?;
            // Finish activation before the first composition. Deferring input
            // processors until focus can terminate a just-started composition.
            let client = manager.Activate()?;
            (ActiveThread(manager), client)
        };
        let input = service.bind(&thread.0, client)?;
        Ok(Self { input, thread })
    }

    pub(super) fn pump(&self) -> Result<ITfMessagePump> {
        self.thread.0.cast()
    }

    pub(super) fn handle(&self, msg: &MSG) -> Result<bool> {
        if !matches!(msg.message, WM_KEYDOWN | WM_KEYUP) {
            return Ok(false);
        }
        let (wp, lp) = (msg.wParam, msg.lParam);
        let events = self.input.events();
        unsafe {
            // A queued key can outlive the focused document when switching tabs.
            // Don't translate it into the hidden editor or another active context.
            if GetFocus() != msg.hwnd {
                return Ok(true);
            }
            let ctx = match self.thread.0.GetFocus().and_then(|doc| doc.GetTop()) {
                Ok(ctx) => ctx,
                // TSF returns success with a null interface during a focus change.
                Err(err) if err.code().is_ok() => return Ok(true),
                Err(err) => return Err(err),
            };
            if msg.message == WM_KEYDOWN {
                Ok(events.OnTestKeyDown(&ctx, wp, lp)?.as_bool()
                    && events.OnKeyDown(&ctx, wp, lp)?.as_bool())
            } else {
                Ok(events.OnTestKeyUp(&ctx, wp, lp)?.as_bool()
                    && events.OnKeyUp(&ctx, wp, lp)?.as_bool())
            }
        }
    }

    pub(super) fn chinese(&self) -> bool {
        self.input.chinese()
    }
}
