use crate::MODEL_FILES;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

#[derive(Deserialize, Serialize, PartialEq)]
struct Manifest {
    tag: String,
    sha256: BTreeMap<String, String>,
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Manifest {
    fn local(dir: &Path, fingerprint: &str) -> Result<Self> {
        let mut sha256 = BTreeMap::new();
        for name in MODEL_FILES {
            sha256.insert(name.to_owned(), digest(&dir.join(name))?);
        }
        Ok(Self {
            tag: format!("model-{fingerprint}"),
            sha256,
        })
    }

    fn fetch(&self, dir: &Path, download: impl Fn(&str, &Path) -> Result<()>) -> Result<()> {
        ensure!(
            MODEL_FILES
                .iter()
                .all(|name| self.sha256.contains_key(*name)),
            "{} 的文件清单与当前程序不匹配，请使用配套版本或按 docs/TRAINING.md 在本地导出模型",
            self.tag
        );
        let mut missing = Vec::new();
        for name in MODEL_FILES {
            let hash = &self.sha256[name];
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

pub fn write_manifest() -> Result<()> {
    let dir = Path::new("model");
    let fingerprint = xhim_core::Engine::load(dir)?.fingerprint;
    let manifest = Manifest::local(dir, &fingerprint)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, &manifest)?;
    writeln!(file)?;
    file.persist(dir.join("manifest.json"))?;
    println!("已生成 {} 的本地清单", manifest.tag);
    Ok(())
}

pub fn verify_manifest(dir: &Path, fingerprint: &str) -> Result<()> {
    let expected: Manifest = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    ensure!(
        expected == Manifest::local(dir, fingerprint)?,
        "模型清单与部署文件不一致，请核对配套权重。重新导出模型后运行 cargo xhim model-manifest"
    );
    Ok(())
}

pub fn fetch_model() -> Result<()> {
    let manifest: Manifest = serde_json::from_slice(&fs::read("model/manifest.json")?)?;
    manifest.fetch(Path::new("model"), super::download)?;
    crate::check_model(Path::new("."))?;
    println!("{} 已校验", manifest.tag);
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
    fn manifest_tracks_fingerprint_names_and_contents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        for name in MODEL_FILES {
            fs::write(path.join(name), name)?;
        }
        fs::write(path.join("manifest.json"), serde_json::to_vec(&manifest())?)?;
        verify_manifest(path, "test")?;
        assert!(verify_manifest(path, "other").is_err());
        fs::write(path.join("lexicon.bin"), b"new dictionary")?;
        assert!(verify_manifest(path, "test").is_err());
        Ok(())
    }

    #[test]
    fn incomplete_manifest_is_rejected_before_touching_local_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut model = manifest();
        model.sha256.remove(MODEL_FILES[1]);
        let error = model
            .fetch(dir.path(), |_, _| panic!("incomplete manifest"))
            .unwrap_err();
        assert!(error.to_string().contains(&model.tag));
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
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
