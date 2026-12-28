use crate::MODEL_FILES;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, io, path::Path};

#[derive(Deserialize)]
struct Manifest {
    tag: String,
    sha256: HashMap<String, String>,
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Manifest {
    fn fetch(&self, dir: &Path, download: impl Fn(&str, &Path) -> Result<()>) -> Result<()> {
        let mut missing = Vec::new();
        for name in MODEL_FILES {
            let hash = self
                .sha256
                .get(name)
                .with_context(|| format!("清单缺少 {name}"))?;
            let target = dir.join(name);
            if target.try_exists()? {
                ensure!(
                    digest(&target)? == *hash,
                    "{} 与 {} 不一致，请先移走本地模型后再下载",
                    target.display(),
                    self.tag
                );
            } else {
                missing.push((name, hash));
            }
        }

        // Verify the whole set before installing any file. Never overwrite local training output.
        let mut staged = Vec::new();
        for (name, hash) in missing {
            let url = format!(
                "https://github.com/jinglekang/xhim/releases/download/{}/{name}",
                self.tag
            );
            let temp = tempfile::NamedTempFile::new_in(dir)?;
            println!("下载 {} / {name}", self.tag);
            download(&url, temp.path()).with_context(|| format!("下载 {name} 失败"))?;
            ensure!(digest(temp.path())? == *hash, "{name} 的 SHA-256 校验失败");
            staged.push((name, temp));
        }
        for (name, file) in staged {
            file.persist_noclobber(dir.join(name))?;
        }
        Ok(())
    }
}

pub fn fetch_model() -> Result<()> {
    let manifest: Manifest = serde_json::from_slice(&fs::read("model/manifest.json")?)?;
    manifest.fetch(Path::new("model"), super::download)?;
    let bytes = crate::check_model(Path::new("."))?;
    println!("{} 已校验，共 {bytes} 字节", manifest.tag);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            tag: "model-test".into(),
            sha256: MODEL_FILES
                .into_iter()
                .map(|name| (name.into(), format!("{:x}", Sha256::digest(name))))
                .collect(),
        }
    }

    #[test]
    fn verifies_local_files_and_only_fetches_missing_ones() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let dir = dir.path();
        let first = MODEL_FILES[0];
        fs::write(dir.join(first), first)?;
        let model = manifest();
        model.fetch(dir, |url, temp| {
            let name = url.rsplit('/').next().unwrap();
            assert_ne!(name, first);
            fs::write(temp, name)?;
            Ok(())
        })?;
        model.fetch(dir, |_, _| panic!("cache hit"))?;
        fs::write(dir.join(first), "trained")?;
        assert!(model.fetch(dir, |_, _| panic!("local model")).is_err());
        assert_eq!(fs::read(dir.join(first))?, b"trained");
        Ok(())
    }

    #[test]
    fn bad_last_download_leaves_no_partial_model() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let result = manifest().fetch(dir.path(), |url, temp| {
            let name = url.rsplit('/').next().unwrap();
            fs::write(temp, if name == MODEL_FILES[2] { "bad" } else { name })?;
            Ok(())
        });
        assert!(result.unwrap_err().to_string().contains("SHA-256"));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }
}
