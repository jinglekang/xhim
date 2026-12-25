use super::{execute, system};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Seek},
    path::{Path, PathBuf},
};

const VERSION: &str = "5.0.2";

struct Tool {
    id: &'static str,
    sha256: &'static str,
    entry: &'static str,
}

const SDK: Tool = Tool {
    id: "wixtoolset.sdk",
    sha256: "E0F1F6003BABB38772E5791B0F41705DD324C74DCED9DA5F6E67D20A411867D8",
    entry: "tools/net472/x64/wix.exe",
};
const UI: Tool = Tool {
    id: "wixtoolset.ui.wixext",
    sha256: "5EF2C707614B9F70B6BBADD2D4ABCB4124EFEE215E9B16BFBC80113079A604C7",
    entry: "wixext5/WixToolset.UI.wixext.dll",
};

pub(super) fn prepare(target: &Path, build: &Path) -> Result<(PathBuf, PathBuf)> {
    let cache = target.join("wix").join(VERSION);
    fs::create_dir_all(&cache)?;
    Ok((SDK.extract(&cache, build)?, UI.extract(&cache, build)?))
}

impl Tool {
    fn verify(&self, path: &Path) -> Result<File> {
        let mut file = File::open(path)?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        ensure!(
            format!("{:X}", hash.finalize()) == self.sha256,
            "{} 的 SHA-256 校验失败",
            self.id
        );
        file.rewind()?;
        Ok(file)
    }

    fn extract(&self, cache: &Path, build: &Path) -> Result<PathBuf> {
        let id = self.id;
        let archive = cache.join(format!("{id}.nupkg"));
        let dir = build.join(id);
        fs::create_dir(&dir)?;
        let file = if archive.try_exists()? {
            self.verify(&archive)
                .with_context(|| format!("请删除损坏的缓存后重试 {}", archive.display()))?
        } else {
            let download = build.join(format!("{id}.nupkg"));
            let url = format!(
                "https://api.nuget.org/v3-flatcontainer/{id}/{VERSION}/{id}.{VERSION}.nupkg"
            );
            execute(
                system("curl.exe")?
                    .args(["-q", "-fsSL", "--proto", "=https"])
                    .args(["--connect-timeout", "15", "--max-time", "180", "-o"])
                    .arg(&download)
                    .arg(url),
            )?;
            let file = self.verify(&download)?;
            fs::rename(download, archive)?;
            file
        };
        // Feed tar the verified handle, without reopening the archive by name.
        execute(
            system("tar.exe")?
                .args(["-xf", "-", "-C"])
                .arg(&dir)
                .stdin(file),
        )?;
        let entry = dir.join(self.entry);
        ensure!(entry.is_file(), "{id} 中缺少 {}", self.entry);
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_tampered_archive_before_extraction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let archive = dir.path().join("tool.nupkg");
        let tool = Tool {
            id: "tool",
            sha256: "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
            entry: "tool.exe",
        };
        fs::write(&archive, b"abc")?;
        let mut file = tool.verify(&archive)?;
        assert_eq!(file.stream_position()?, 0);
        drop(file);
        fs::write(&archive, b"abcd")?;
        let error = tool.extract(dir.path(), dir.path()).unwrap_err();
        assert!(error.root_cause().to_string().contains("SHA-256"));
        Ok(())
    }
}
