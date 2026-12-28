use super::execute;
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use time::{OffsetDateTime, format_description::well_known::Rfc2822};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Distribution {
    Ubuntu,
    Arch,
}

impl Distribution {
    pub(super) fn detect(os_release: &str) -> Result<Self> {
        let id = os_release
            .lines()
            .find_map(|line| line.strip_prefix("ID="))
            .context("/etc/os-release 缺少 ID")?
            .trim_matches(['"', '\'']);
        match id {
            "ubuntu" => Ok(Self::Ubuntu),
            "arch" => Ok(Self::Arch),
            _ => bail!("暂不支持在 {id} 上打包，请使用 Ubuntu 或 Arch Linux"),
        }
    }

    pub(super) fn image(self, build: &Path) -> PathBuf {
        build.join(match self {
            Self::Ubuntu => "debian/tmp",
            Self::Arch => "image",
        })
    }

    fn filename(self, version: &str) -> String {
        let (platform, extension) = match self {
            Self::Ubuntu => ("ubuntu", "deb"),
            Self::Arch => ("arch", "pkg.tar.zst"),
        };
        let arch = std::env::consts::ARCH;
        format!("xhim-{version}-fcitx5-{platform}-{arch}.{extension}")
    }

    pub(super) fn pack(self, build: &Path, version: &str, plugin: &Path) -> Result<PathBuf> {
        let output = build.join("packages");
        fs::create_dir(&output)?;
        let image = self.image(build);
        if self == Self::Ubuntu {
            fs::create_dir(image.join("DEBIAN"))?;
        }
        // Installed files must remain readable even with a private build umask.
        execute(
            Command::new("chmod")
                .args(["-R", "u=rwX,go=rX"])
                .arg(&image),
        )?;
        match self {
            Self::Ubuntu => {
                fs::write(build.join("debian/control"), include_str!("control"))?;
                let date = OffsetDateTime::now_utc().format(&Rfc2822)?;
                fs::write(
                    build.join("debian/changelog"),
                    format!(
                        "fcitx5-xhim ({version}) unstable; urgency=medium\n\n  * Build XHIM {version}.\n\n -- XHIM <jinglekang@users.noreply.github.com>  {date}\n"
                    ),
                )?;
                execute(
                    Command::new("dpkg-shlibdeps")
                        .current_dir(build)
                        .arg(plugin.strip_prefix(build)?),
                )?;
                execute(Command::new("dpkg-gencontrol").current_dir(build))?;
                execute(
                    Command::new("dpkg-deb")
                        .args(["--root-owner-group", "--build"])
                        .arg(&image)
                        .arg(&output),
                )?;
            }
            Self::Arch => {
                fs::write(build.join("PKGBUILD"), include_str!("PKGBUILD"))?;
                execute(
                    Command::new("makepkg")
                        .current_dir(build)
                        .env("XHIM_VERSION", version)
                        .env("PKGEXT", ".pkg.tar.zst")
                        .env("PACKAGER", "XHIM <jinglekang@users.noreply.github.com>")
                        .env("PKGDEST", &output)
                        .env("BUILDDIR", build)
                        .args(["--noconfirm", "--nosign"]),
                )
                .context("请以普通用户运行 makepkg 并确认已安装 base-devel")?;
            }
        }
        let mut files = fs::read_dir(output)?;
        let package = files.next().context("未生成安装包")??.path();
        ensure!(files.next().is_none(), "打包目录中存在额外产物");
        let artifact = build.join(self.filename(version));
        fs::rename(package, &artifact)?;
        Ok(artifact)
    }

    pub(super) fn extract(self, package: &Path, dest: &Path) -> Result<()> {
        fs::create_dir(dest)?;
        match self {
            Self::Ubuntu => execute(Command::new("dpkg-deb").arg("-x").arg(package).arg(dest)),
            Self::Arch => execute(
                Command::new("bsdtar")
                    .arg("-xf")
                    .arg(package)
                    .arg("-C")
                    .arg(dest),
            ),
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn release_names_identify_the_distribution() {
    assert_eq!(
        Distribution::Ubuntu.filename("1.2.3"),
        "xhim-1.2.3-fcitx5-ubuntu-x86_64.deb"
    );
    assert_eq!(
        Distribution::Arch.filename("1.2.3"),
        "xhim-1.2.3-fcitx5-arch-x86_64.pkg.tar.zst"
    );
}

#[test]
fn package_uses_distribution_id_not_ancestry() {
    use Distribution::*;
    assert_eq!(
        Distribution::detect("ID=ubuntu\nID_LIKE=debian").unwrap(),
        Ubuntu
    );
    assert_eq!(
        Distribution::detect("NAME=\"Arch Linux\"\nID=\"arch\"").unwrap(),
        Arch
    );
    assert!(Distribution::detect("ID=other\nID_LIKE=arch").is_err());
    assert!(Distribution::detect("ID_LIKE=ubuntu").is_err());
}
