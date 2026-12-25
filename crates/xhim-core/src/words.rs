//! Local dictionary shared by the native clients for shortcuts and learned words.
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub fn user_dir() -> Result<PathBuf> {
    let root = PathBuf::from(
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("HOME"))
            .context("无法定位本地数据目录")?,
    );
    ensure!(root.is_absolute(), "本地数据目录需要绝对路径");
    Ok(root.join("xhim"))
}

pub fn validate(code: &str, text: &str) -> Result<()> {
    ensure!(super::is_code(code), "请输入 1–64 个字母或数字");
    ensure!(!text.trim().is_empty(), "请输入首选词");
    ensure!(
        !text.contains(['\r', '\n', '\t', '\0']) && text.chars().count() <= 128,
        "首选词应为单行，最多 128 个字"
    );
    Ok(())
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Dictionary {
    pub entries: BTreeMap<String, String>,
    learned: BTreeSet<String>,
}

impl Dictionary {
    pub fn load(path: &Path) -> Result<Self> {
        let data = match fs::read_to_string(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let mut words = Self::default();
        for line in data
            .trim_start_matches('\u{feff}')
            .lines()
            .filter(|x| !x.is_empty())
        {
            let (key, value) = line
                .split_once('\t')
                .context("自定义词格式错误，原文件未修改")?;
            let key = key.to_ascii_lowercase();
            let text = if let Some(text) = value.strip_suffix("\tauto") {
                words.learned.insert(key.clone());
                text
            } else {
                value
            };
            validate(&key, text)?;
            ensure!(
                words.entries.insert(key, text.to_owned()).is_none(),
                "自定义词按键重复，原文件未修改"
            );
        }
        Ok(words)
    }

    pub fn is_learned(&self, key: &str) -> bool {
        self.learned.contains(key)
    }

    pub fn learn(path: &Path, key: &str, text: &str) -> Result<bool> {
        validate(key, text)?;
        let mut changed = false;
        Self::update(path, |words| {
            if let Some(saved) = words.entries.get(key)
                && (!words.is_learned(key) || saved == text)
            {
                return Ok(false);
            }
            words.entries.insert(key.into(), text.into());
            words.learned.insert(key.into());
            changed = true;
            Ok(true)
        })?;
        Ok(changed)
    }

    pub fn save(
        &mut self,
        path: &Path,
        original: Option<&str>,
        code: &str,
        text: &str,
    ) -> Result<()> {
        validate(code, text)?;
        let key = code.to_ascii_lowercase();
        *self = Self::update(path, |words| {
            ensure!(
                original == Some(key.as_str()) || !words.entries.contains_key(&key),
                "按键 {key} 已有首选词，请在自定义词列表中编辑"
            );
            if let Some(old) = original {
                self.remove_checked(words, old)?;
            }
            words.entries.insert(key, text.into());
            Ok(true)
        })?;
        Ok(())
    }

    pub fn remove(&mut self, path: &Path, key: &str) -> Result<()> {
        *self = Self::update(path, |words| {
            self.remove_checked(words, key)?;
            Ok(true)
        })?;
        Ok(())
    }

    fn remove_checked(&self, current: &mut Self, key: &str) -> Result<()> {
        let expected = self.entries.get(key).context("原词条不存在")?;
        ensure!(
            current.entries.get(key) == Some(expected)
                && current.is_learned(key) == self.is_learned(key),
            "词条已更新，请重新打开自定义词后操作"
        );
        current.entries.remove(key);
        current.learned.remove(key);
        Ok(())
    }

    // A TSF service can run in many applications. Lock a stable sidecar, then
    // read the current file under the lock before atomically replacing it.
    fn update(path: &Path, change: impl FnOnce(&mut Self) -> Result<bool>) -> Result<Self> {
        fs::create_dir_all(path.parent().context("缺少数据目录")?)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        let start = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(8) => {
                    std::thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut words = Self::load(path)?;
        if change(&mut words)? {
            let mut data = String::new();
            for (key, text) in &words.entries {
                data.push_str(key);
                data.push('\t');
                data.push_str(text);
                if words.is_learned(key) {
                    data.push_str("\tauto");
                }
                data.push('\n');
            }
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            let mut file = fs::File::create(&tmp)?;
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(tmp, path)?;
        }
        Ok(words)
    }
}
