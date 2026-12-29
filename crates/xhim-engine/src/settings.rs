//! Per-user Windows preferences. The server observes changes between
//! compositions. No foreground TSF host needs to open the file.
use crate::input::{MAX_PAGE_SIZE, Settings};
use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};
use windows::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
use xhim_core::{diagnostics, words};
use xhim_ipc::SettingAction;

const FILE: &str = "settings.json";
const MAX_BYTES: usize = 64 * 1024;

pub fn load() -> io::Result<Settings> {
    let root = words::user_dir().map_err(io::Error::other)?;
    load_at(&root.join(FILE))
}

fn load_at(path: &Path) -> io::Result<Settings> {
    match read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Settings::default()),
        result => result,
    }
}

/// The menu can change a different preference while this panel is open.
/// None means the user explicitly chose to reset or replace damaged settings.
pub fn save_changes(original: Option<Settings>, edited: Settings) -> io::Result<()> {
    save_at(
        &words::user_dir().map_err(io::Error::other)?,
        original,
        edited,
    )
}

fn save_at(root: &Path, original: Option<Settings>, edited: Settings) -> io::Result<()> {
    if original == Some(edited) {
        return Ok(());
    }
    update(
        root,
        (original.map(Settings::page_size) != Some(edited.page_size()))
            .then_some(edited.page_size()),
        (original.map(Settings::correct) != Some(edited.correct())).then_some(edited.correct()),
    )?;
    Ok(())
}

fn read(path: &Path) -> io::Result<Settings> {
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let invalid = || io::Error::new(ErrorKind::InvalidData, "设置文件格式错误");
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !(1..=MAX_PAGE_SIZE).contains(&settings.page_size()) {
        return Err(invalid());
    }
    Ok(settings)
}

fn update(root: &Path, page_size: Option<usize>, correct: Option<bool>) -> io::Result<Settings> {
    if page_size.is_some_and(|n| !(1..=MAX_PAGE_SIZE).contains(&n)) {
        return Err(ErrorKind::InvalidInput.into());
    }
    fs::create_dir_all(root)?;
    // Serialize read-modify-write across the engine and the settings application.
    // Lock a separate name because atomic replacement changes the file identity.
    let _lock = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(root.join("settings.lock"))?;
    let settings = if let (Some(page), Some(correct)) = (page_size, correct) {
        Settings::new(page, correct)
    } else {
        let current = load_at(&root.join(FILE))?;
        Settings::new(
            page_size.unwrap_or(current.page_size()),
            correct.unwrap_or(current.correct()),
        )
    };
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer_pretty(&mut file, &settings)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(root.join(FILE)).map_err(|e| e.error)?;
    Ok(settings)
}

#[derive(Default)]
struct Cached {
    version: Option<(SystemTime, u64)>,
    settings: Settings,
    failed: bool,
}

pub(crate) struct Source {
    path: PathBuf,
    cache: Mutex<Cached>,
}

impl Source {
    pub fn new(root: &Path) -> Self {
        Self {
            path: root.join(FILE),
            cache: Mutex::default(),
        }
    }

    pub fn apply(&self, action: SettingAction) -> io::Result<Settings> {
        let root = self.path.parent().unwrap();
        let saved = match action {
            SettingAction::Read => return load_at(&self.path),
            SettingAction::PageSize(size) => update(root, Some(size), None)?,
            SettingAction::Correct(correct) => update(root, None, Some(correct))?,
        };
        // Do not hold the snapshot lock during a disk write.
        *self.cache.lock().unwrap() = Cached {
            settings: saved,
            ..Cached::default()
        };
        Ok(saved)
    }

    pub fn snapshot(&self) -> Settings {
        let mut cache = self.cache.lock().unwrap();
        let version = fs::metadata(&self.path).and_then(|m| Ok((m.modified()?, m.len())));
        let result = match version {
            Ok(stamp) if cache.version == Some(stamp) => return cache.settings,
            Ok(stamp) => {
                let result = read(&self.path);
                // Retry transient I/O errors, but parse a damaged file only once per version.
                if result.is_ok()
                    || result
                        .as_ref()
                        .is_err_and(|e| e.kind() == ErrorKind::InvalidData)
                {
                    cache.version = Some(stamp);
                }
                result
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                *cache = Cached::default();
                return cache.settings;
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(settings) => {
                cache.settings = settings;
                cache.failed = false;
            }
            Err(_) if !cache.failed => {
                cache.failed = true;
                diagnostics::record(
                    self.path.parent().unwrap(),
                    "读取设置",
                    Some("设置文件损坏或不可读"),
                );
            }
            Err(_) => {}
        }
        cache.settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_merges_only_changed_fields_and_explicit_reset_repairs_bad_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("xhim");
        let source = Source::new(&root);
        let original = source.apply(SettingAction::Read).unwrap();
        save_at(&root, Some(original), original).unwrap();
        assert!(!root.exists());

        source.apply(SettingAction::PageSize(9)).unwrap();
        save_at(&root, Some(original), Settings::new(5, false)).unwrap();
        assert_eq!(source.snapshot(), Settings::new(9, false));
        let before = source.snapshot();
        source.apply(SettingAction::Correct(true)).unwrap();
        save_at(&root, Some(before), Settings::new(3, false)).unwrap();
        assert_eq!(source.snapshot(), Settings::new(3, true));

        fs::write(root.join(FILE), "{").unwrap();
        for action in [
            SettingAction::Read,
            SettingAction::PageSize(4),
            SettingAction::Correct(true),
        ] {
            assert_eq!(
                source.apply(action).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
        assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "{");
        save_at(&root, None, Settings::default()).unwrap();
        assert_eq!(source.snapshot(), Settings::default());
        assert!(!root.join("settings.lock").exists());
    }

    #[test]
    fn failed_writes_do_not_touch_the_file_or_published_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let source = Source::new(dir.path());
        let lock = dir.path().join("settings.lock");
        fs::write(&lock, "reserved").unwrap();
        assert!(source.apply(SettingAction::PageSize(6)).is_err());
        assert_eq!(fs::read_to_string(&lock).unwrap(), "reserved");
        fs::remove_file(lock).unwrap();
        let previous = source.apply(SettingAction::PageSize(6)).unwrap();
        assert_eq!(source.snapshot(), previous);
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
            .open(dir.path().join(FILE))
            .unwrap();
        assert!(source.apply(SettingAction::Correct(false)).is_err());
        assert_eq!(source.snapshot(), previous);
        assert_eq!(source.apply(SettingAction::Read).unwrap(), previous);
        drop(file);
        assert_eq!(
            source.apply(SettingAction::Correct(false)).unwrap(),
            Settings::new(6, false)
        );
    }

    #[test]
    fn settings_are_local_and_invalid_files_do_not_replace_a_valid_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("xhim");
        let file = root.join(FILE);
        let source = Source::new(&root);
        assert_eq!(source.snapshot(), Settings::new(5, true));
        assert!(!file.exists());
        let changed = Settings::new(10, false);
        save_at(&root, None, changed).unwrap();
        assert_eq!(source.snapshot(), changed);
        assert_eq!(Source::new(&root).snapshot(), changed);
        for data in [
            r#"{"page_size":0}"#,
            r#"{"page_size":11}"#,
            r#"{"correct":1}"#,
            r#"{"misspelled":true}"#,
            "{",
        ] {
            fs::write(&file, data).unwrap();
            assert_eq!(read(&file).unwrap_err().kind(), ErrorKind::InvalidData);
            assert_eq!(source.snapshot(), changed);
        }
        fs::write(&file, r#"{"page_size":2}"#).unwrap();
        assert_eq!(source.snapshot(), Settings::new(2, true));
        save_at(&root, None, Settings::new(1, false)).unwrap();
        assert_eq!(source.snapshot(), Settings::new(1, false));
        fs::remove_file(&file).unwrap();
        assert_eq!(source.snapshot(), Settings::default());
    }
}
