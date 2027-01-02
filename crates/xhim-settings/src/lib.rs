//! CPUI window frame and the Windows settings pages shared with the workbench.
#[path = "../../../resources/icon.rs"]
mod icon;
#[cfg(windows)]
mod info;
pub mod list;
#[cfg(windows)]
mod pages;
#[path = "../../../resources/theme.rs"]
pub mod palette;
#[cfg(windows)]
mod panel;
pub mod window;
#[cfg(any(windows, test))]
mod word_list;
#[cfg(any(windows, test))]
mod words;

#[cfg(windows)]
pub use pages::{SettingsWindows, menu, run};

static CRANE: std::sync::LazyLock<cpui::Bitmap> = std::sync::LazyLock::new(|| {
    cpui::Bitmap::from_png(icon::png(include_bytes!("../../../resources/xhim.ico")))
        .expect("decode XHIM icon")
});
