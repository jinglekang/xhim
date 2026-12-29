//! Shared menu labels and entry points for Windows settings.
use std::ffi::OsStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Words,
    Shortcuts,
    About,
}

impl SettingsPage {
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::General => "设置",
            Self::Words => "自定义词",
            Self::Shortcuts => "快捷键",
            Self::About => "关于行鹤",
        }
    }

    pub fn argument(self) -> Option<&'static str> {
        match self {
            Self::General => None,
            Self::Words => Some("--words"),
            Self::Shortcuts => Some("--shortcuts"),
            Self::About => Some("--about"),
        }
    }

    pub fn from_argument(argument: Option<&OsStr>) -> Option<Self> {
        [Self::General, Self::Words, Self::Shortcuts, Self::About]
            .into_iter()
            .find(|page| page.argument().map(OsStr::new) == argument)
    }
}
