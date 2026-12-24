use cpui::{
    Ui,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
};
use std::sync::Once;
use windows::{
    Win32::{
        Foundation::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
};

pub fn main_window(ui: &Ui<'_>) {
    // CPUI creates one main window, including the startup-error path.
    static ICON: Once = Once::new();
    if !ICON.is_completed()
        && let Ok(handle) = ui.window_handle()
        && let RawWindowHandle::Win32(window) = handle.as_raw()
    {
        ICON.call_once(|| apply(HWND(window.hwnd.get() as _)));
    }
}

// Windows reads separate small (caption) and large (taskbar) icon slots.
// LR_SHARED keeps both resources alive for the lifetime of the executable.
fn apply(hwnd: HWND) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let dpi = GetDpiForWindow(hwnd);
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let size = GetSystemMetricsForDpi(metric, dpi);
            if let Ok(icon) = LoadImageW(
                Some(module.into()),
                PCWSTR(1 as _),
                IMAGE_ICON,
                size,
                size,
                LR_SHARED,
            ) {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}
