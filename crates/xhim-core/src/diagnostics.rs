//! Local operational events only. Never pass input, paths or formatted errors.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const MAX_BYTES: u64 = 1024 * 1024;
const BACKUPS: usize = 3;

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
}

fn append(root: &Path, line: &str) -> io::Result<()> {
    let dir = root.join("logs");
    fs::create_dir_all(&dir)?;
    // The lock must stay on the same file while the engine or workbench
    // renames the active log. Never block startup waiting for another writer.
    let lock = open(&dir.join("xhim.lock"))?;
    lock.try_lock()?;
    let active = dir.join("xhim.log");
    let mut file = open(&active)?;
    if file.metadata()?.len() + line.len() as u64 > MAX_BYTES {
        drop(file);
        let backup = |n| dir.join(format!("xhim.{n}.log"));
        for n in (1..BACKUPS).rev() {
            let from = backup(n);
            if from.try_exists()? {
                fs::rename(from, backup(n + 1))?;
            }
        }
        fs::rename(&active, backup(1))?;
        file = open(&active)?;
    }
    file.write_all(line.as_bytes())
}

/// Only static, allowlisted descriptions may cross the diagnostic boundary.
pub fn record(root: &Path, event: &'static str, error: Option<&'static str>) {
    let time = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default();
    let level = if error.is_some() { "ERROR" } else { "INFO" };
    let line = format!(
        "{time} {level} v{} pid={} {event} {}\n",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        error.unwrap_or("OK")
    );
    if append(root, &line).is_err() {
        let _ = io::stderr().write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_writer_does_not_block_or_modify_another_log() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        append(root.path(), "first\n")?;
        let dir = root.path().join("logs");
        let lock = open(&dir.join("xhim.lock"))?;
        lock.try_lock()?;
        assert_eq!(
            append(root.path(), "skipped\n").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(lock);
        append(root.path(), "next\n")?;
        assert_eq!(fs::read_to_string(dir.join("xhim.log"))?, "first\nnext\n");
        Ok(())
    }

    #[test]
    fn rotation_keeps_the_latest_three_backups_and_unrelated_files() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("logs");
        fs::create_dir(&dir)?;
        fs::write(dir.join("other.log"), "keep")?;
        for n in 0..=5 {
            append(root.path(), &format!("{n}\n"))?;
            OpenOptions::new()
                .write(true)
                .open(dir.join("xhim.log"))?
                .set_len(MAX_BYTES)?;
        }
        for (name, n) in [
            ("xhim.log", 5),
            ("xhim.1.log", 4),
            ("xhim.2.log", 3),
            ("xhim.3.log", 2),
        ] {
            assert!(fs::read(dir.join(name))?.starts_with(format!("{n}\n").as_bytes()));
        }
        assert_eq!(fs::read_to_string(dir.join("other.log"))?, "keep");
        assert!(!dir.join("xhim.4.log").exists());
        Ok(())
    }
}
