use crate::{info, panel, window, words};
use cpui::{Align, App, IconName, Ui, Window, raw_window_handle::HasWindowHandle};
use std::collections::HashMap;
use xhim_ipc::SettingsPage;

const ITEMS: [(SettingsPage, IconName); 4] = [
    (SettingsPage::General, IconName::Settings),
    (SettingsPage::Words, IconName::KeyValue),
    (SettingsPage::Shortcuts, IconName::Keyboard),
    (SettingsPage::About, IconName::Info),
];

fn spec(page: SettingsPage) -> (&'static str, (u32, u32)) {
    match page {
        SettingsPage::General => ("行鹤设置", (470, 286)),
        SettingsPage::Words => ("行鹤自定义词", (640, 460)),
        SettingsPage::Shortcuts => ("行鹤快捷键", info::SHORTCUTS_SIZE),
        SettingsPage::About => ("关于行鹤", info::ABOUT_SIZE),
    }
}

fn activate(title: &str) -> bool {
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
        },
        core::HSTRING,
    };

    unsafe {
        if let Ok(hwnd) = FindWindowW(None, &HSTRING::from(title)) {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
            return true;
        }
    }
    false
}

fn content(page: SettingsPage) -> Box<dyn App> {
    match page {
        SettingsPage::General => Box::new(panel::Panel::load()),
        SettingsPage::Words => Box::new(words::Words::load()),
        SettingsPage::Shortcuts => Box::new(info::Shortcuts),
        SettingsPage::About => Box::new(info::About),
    }
}

pub fn run(page: SettingsPage) -> Result<(), Box<dyn std::error::Error>> {
    let (title, size) = spec(page);
    if !activate(title) {
        let page = window::Page {
            title,
            content: content(page),
        };
        cpui::run(window::options(title, size), page)?;
    }
    Ok(())
}

/// Returns whether the menu covers the workbench's native editor.
pub fn menu(ui: &mut Ui<'_>) -> bool {
    let button = ui
        .button("设置菜单")
        .icon(IconName::Gear)
        .icon_only()
        .ghost()
        .tooltip("设置菜单")
        .response();
    ui.dropdown_menu(&button)
        .align(Align::End)
        .children(|ui| {
            for (page, icon) in ITEMS {
                if page == SettingsPage::About {
                    ui.menu_separator();
                }
                if ui.menu_item(page.menu_label()).icon(icon).clicked() {
                    let (title, size) = spec(page);
                    if ui.window_handle().is_err() || !activate(title) {
                        ui.open_window(Window::named(title), window::options(title, size));
                    }
                }
            }
        })
        .is_some()
}

/// Each secondary window keeps its edits until closed, just like the standalone app.
#[derive(Default)]
pub struct SettingsWindows(HashMap<Window, window::Page>);

impl SettingsWindows {
    pub fn draw(&mut self, ui: &mut Ui<'_>) {
        let id = ui.window();
        let Some((page, _)) = ITEMS
            .into_iter()
            .find(|(page, _)| Window::named(spec(*page).0) == id)
        else {
            return;
        };
        self.0
            .entry(id)
            .or_insert_with(|| window::Page {
                title: spec(page).0,
                content: content(page),
            })
            .ui(ui);
    }

    pub fn retain(&mut self, windows: &[Window]) {
        self.0.retain(|id, _| windows.contains(id));
    }
}
