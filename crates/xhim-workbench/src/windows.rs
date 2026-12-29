//! Workbench integration on Windows. Only the registered hotkey is global.
pub mod icon;
pub mod trial;

use cpui::Waker;
use std::{
    ptr::null_mut,
    sync::mpsc::{self, Receiver},
};
use windows_sys::Win32::UI::Input::Ime::{IACE_DEFAULT, ImmAssociateContextEx};
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

// Only the code box needs raw keys. Other text fields accept the system IME.
pub fn raw_input(ui: &cpui::Ui<'_>, raw: bool) {
    use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // A settings window can have focus while the workbench repaints.
    if let Ok(handle) = ui.window_handle()
        && let RawWindowHandle::Win32(main) = handle.as_raw()
    {
        unsafe {
            ImmAssociateContextEx(
                main.hwnd.get() as _,
                null_mut(),
                if raw { 0 } else { IACE_DEFAULT },
            );
        }
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    handle: usize,
    pid: u32,
}
impl Target {
    fn foreground() -> Self {
        let mut pid = 0;
        // SAFETY: query the current foreground handle and its owning process.
        let handle = unsafe {
            let h = GetForegroundWindow();
            GetWindowThreadProcessId(h, &mut pid);
            h as usize
        };
        Self { handle, pid }
    }
    pub fn ours(self) -> bool {
        self.pid == std::process::id()
    }
    pub fn send(self, text: &str) -> bool {
        if self.ours() || self.pid == 0 || text.is_empty() {
            return false;
        }
        let mut pid = 0;
        let handle = self.handle as _;
        let input: Vec<_> = text
            .encode_utf16()
            .flat_map(|ch| {
                [0, KEYEVENTF_KEYUP].map(move |extra| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wScan: ch,
                            dwFlags: KEYEVENTF_UNICODE | extra,
                            ..Default::default()
                        },
                    },
                })
            })
            .collect();
        // SAFETY: the handle is only used for Win32 queries/activation. Check the target
        // again after focus changes and keep the whole input slice alive for SendInput.
        unsafe {
            GetWindowThreadProcessId(handle, &mut pid);
            if pid != self.pid || !Self::foreground().ours() || SetForegroundWindow(handle) == 0 {
                return false;
            }
            let current = Self::foreground();
            current.pid == pid
                && current.handle == self.handle
                && !modifiers()
                && SendInput(
                    input.len() as u32,
                    input.as_ptr(),
                    size_of::<INPUT>() as i32,
                ) == input.len() as u32
        }
    }
}
pub fn modifiers() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk as i32) < 0 })
}
pub fn listen(waker: Waker) -> Receiver<Option<Target>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // Register to this message thread. Windows releases the registration on process exit.
        unsafe {
            if RegisterHotKey(
                null_mut(),
                1,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE as u32,
            ) == 0
            {
                let _ = tx.send(None);
                waker.wake();
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, null_mut(), WM_HOTKEY, WM_HOTKEY) > 0 {
                if tx.send(Some(Target::foreground())).is_err() {
                    break;
                }
                waker.wake();
            }
            UnregisterHotKey(null_mut(), 1);
        }
    });
    rx
}
