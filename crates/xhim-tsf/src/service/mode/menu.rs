//! A single native right-click menu. Never pass commands to the host application.
use super::State;
use crate::service::startup;
use std::{mem::size_of, rc::Rc};
use windows::{
    Win32::{
        Foundation::*,
        UI::{Input::KeyboardAndMouse::GetActiveWindow, WindowsAndMessaging::*},
    },
    core::{HSTRING, Result, w},
};
use xhim_ipc::{MAX_PAGE_SIZE, SettingAction, Settings, SettingsPage};

const CHINESE: u32 = 1;
const ENGLISH: u32 = 2;
const CORRECT: u32 = 3;
const WORDS: u32 = 4;
const SHORTCUTS: u32 = 5;
const GENERAL: u32 = 6;
const ABOUT: u32 = 7;
const FIRST_SIZE: u32 = 10;
const LAST_SIZE: u32 = FIRST_SIZE + MAX_PAGE_SIZE as u32 - 1;

struct Menu(HMENU);

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

impl Menu {
    fn new() -> Result<Self> {
        unsafe { CreatePopupMenu().map(Self) }
    }

    fn item(&self, id: u32, label: &str, flags: MENU_ITEM_FLAGS) -> Result<()> {
        unsafe { AppendMenuW(self.0, flags, id as usize, &HSTRING::from(label)) }
    }

    fn separator(&self) -> Result<()> {
        unsafe { AppendMenuW(self.0, MF_SEPARATOR, 0, None) }
    }

    fn build(chinese: bool, settings: Option<Settings>) -> Result<Self> {
        let menu = Self::new()?;
        menu.item(
            CHINESE,
            if chinese {
                "中文混输"
            } else {
                "中文混输\tShift"
            },
            MF_STRING,
        )?;
        menu.item(
            ENGLISH,
            if chinese {
                "英文直通\tShift"
            } else {
                "英文直通"
            },
            MF_STRING,
        )?;
        unsafe {
            CheckMenuRadioItem(
                menu.0,
                CHINESE,
                ENGLISH,
                if chinese { CHINESE } else { ENGLISH },
                MF_BYCOMMAND.0,
            )?;
        }
        menu.separator()?;
        if let Some(settings) = settings {
            menu.item(
                CORRECT,
                "邻键纠错",
                if settings.correct() {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            )?;
            let pages = Self::new()?;
            for id in FIRST_SIZE..=LAST_SIZE {
                let size = id - FIRST_SIZE + 1;
                pages.item(id, &format!("{size} 个"), MF_STRING)?;
            }
            let current = settings.page_size() as u32;
            let label = HSTRING::from(format!("每页候选数（{current}）"));
            unsafe {
                CheckMenuRadioItem(
                    pages.0,
                    FIRST_SIZE,
                    LAST_SIZE,
                    FIRST_SIZE + current - 1,
                    MF_BYCOMMAND.0,
                )?;
                let HMENU(handle) = pages.0;
                AppendMenuW(menu.0, MF_POPUP, handle as usize, &label)?;
            }
            // DestroyMenu releases all attached submenus recursively.
            std::mem::forget(pages);
        } else {
            // An unreadable preference must never look like an unchecked option.
            menu.item(0, "无法读取输入设置", MF_GRAYED)?;
        }
        menu.separator()?;
        menu.item(WORDS, SettingsPage::Words.menu_label(), MF_STRING)?;
        menu.item(SHORTCUTS, SettingsPage::Shortcuts.menu_label(), MF_STRING)?;
        menu.separator()?;
        menu.item(GENERAL, SettingsPage::General.menu_label(), MF_STRING)?;
        menu.item(ABOUT, SettingsPage::About.menu_label(), MF_STRING)?;
        Ok(menu)
    }

    fn track(&self, point: &POINT, area: Option<&RECT>) -> Result<u32> {
        let exclude = area.map(|rect| TPMPARAMS {
            cbSize: size_of::<TPMPARAMS>() as u32,
            rcExclude: *rect,
        });
        unsafe {
            // Keep the editor active. During a taskbar click TSF can have no
            // active window on this thread, in which case supply our own owner.
            let active = GetActiveWindow();
            let owner = if active.is_invalid() {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )?
            } else {
                active
            };
            let _ = SetForegroundWindow(owner);
            let command = TrackPopupMenuEx(
                self.0,
                (TPM_NONOTIFY | TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_WORKAREA).0,
                point.x,
                point.y,
                owner,
                exclude.as_ref().map(std::ptr::from_ref),
            );
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
            if active.is_invalid() {
                let _ = DestroyWindow(owner);
            }
            Ok(command.0 as u32)
        }
    }
}

pub(super) fn show(state: &Rc<State>, point: &POINT, area: Option<&RECT>) -> Result<()> {
    let endpoint = state.endpoint()?;
    if !endpoint.is_installed() {
        return Err(E_ACCESSDENIED.into());
    }
    let settings = state
        .startup
        .connect(endpoint)
        .and_then(|mut pipe| pipe.settings(SettingAction::Read))
        .ok();
    let command = Menu::build(state.chinese(), settings)?.track(point, area)?;
    match command {
        CHINESE | ENGLISH => state.switch_mode(command == CHINESE),
        WORDS => startup::settings(endpoint, SettingsPage::Words),
        SHORTCUTS => startup::settings(endpoint, SettingsPage::Shortcuts),
        GENERAL => startup::settings(endpoint, SettingsPage::General),
        ABOUT => startup::settings(endpoint, SettingsPage::About),
        CORRECT | FIRST_SIZE..=LAST_SIZE => {
            let current = settings.ok_or(E_UNEXPECTED)?;
            let action = if command == CORRECT {
                SettingAction::Correct(!current.correct())
            } else {
                SettingAction::PageSize((command - FIRST_SIZE + 1) as usize)
            };
            // A menu can stay open across many keystrokes or an engine restart.
            if state
                .startup
                .connect(endpoint)
                .and_then(|mut pipe| pipe.settings(action))
                .is_err()
            {
                return startup::settings(endpoint, SettingsPage::General);
            }
            Ok(())
        }
        _ => Ok(()), // Dismissed without making a selection.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(menu: HMENU, id: u32) -> bool {
        let flags = unsafe { GetMenuState(menu, id, MF_BYCOMMAND) };
        assert_ne!(flags, u32::MAX);
        flags & MF_CHECKED.0 != 0
    }

    #[test]
    fn native_menu_reflects_live_mode_and_every_candidate_page_size() -> Result<()> {
        for size in 1..=MAX_PAGE_SIZE {
            for chinese in [true, false] {
                let correct = size % 2 == 0;
                let menu = Menu::build(chinese, Some(Settings::new(size, correct)))?;
                assert_eq!(checked(menu.0, CHINESE), chinese);
                assert_eq!(checked(menu.0, ENGLISH), !chinese);
                assert_eq!(checked(menu.0, CORRECT), correct);
                for (id, expected) in [
                    (WORDS, "自定义词"),
                    (SHORTCUTS, "快捷键"),
                    (GENERAL, "设置"),
                    (ABOUT, "关于行鹤"),
                ] {
                    let mut text = [0u16; 32];
                    let len = unsafe { GetMenuStringW(menu.0, id, Some(&mut text), MF_BYCOMMAND) };
                    assert_eq!(String::from_utf16_lossy(&text[..len as usize]), expected);
                }
                let pages = unsafe { GetSubMenu(menu.0, 4) };
                assert_eq!(
                    unsafe { GetMenuItemCount(Some(pages)) },
                    MAX_PAGE_SIZE as i32
                );
                for id in FIRST_SIZE..=LAST_SIZE {
                    assert_eq!(checked(pages, id), (id - FIRST_SIZE + 1) as usize == size);
                }
                drop(menu);
                assert!(!unsafe { IsMenu(pages) }.as_bool());
            }
        }
        Ok(())
    }

    #[test]
    fn unavailable_preferences_leave_mode_and_all_pages_accessible() -> Result<()> {
        let menu = Menu::build(true, None)?;
        assert_eq!(
            unsafe { GetMenuState(menu.0, CORRECT, MF_BYCOMMAND) },
            u32::MAX
        );
        for id in [CHINESE, ENGLISH, WORDS, SHORTCUTS, GENERAL, ABOUT] {
            let flags = unsafe { GetMenuState(menu.0, id, MF_BYCOMMAND) };
            assert_eq!(flags & (MF_DISABLED | MF_GRAYED).0, 0);
        }
        Ok(())
    }
}
