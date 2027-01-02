#[path = "../../../../resources/icon.rs"]
mod icon;
mod native;

use super::{cargo, execute};
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Command,
};

fn pkg_config(args: &[&str]) -> Result<String> {
    let out = Command::new("pkg-config")
        .args(args)
        .arg("Fcitx5Core")
        .output()?;
    ensure!(out.status.success(), "找不到 Fcitx 5 Core 开发包");
    Ok(String::from_utf8(out.stdout)?.trim().to_owned())
}

fn install(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::copy(source, dest).with_context(|| format!("读取 {} 失败", source.display()))?;
    fs::set_permissions(dest, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

pub(super) fn package(root: &Path, target: &Path, version: &str, build: &Path) -> Result<PathBuf> {
    let distro = native::Distribution::detect(&fs::read_to_string("/etc/os-release")?)?;
    execute(
        cargo()
            .args([
                "build",
                "--locked",
                "--release",
                "-p",
                "xhim-fcitx",
                "--target-dir",
            ])
            .arg(target),
    )?;
    let prefix = PathBuf::from(pkg_config(&["--variable=prefix"])?);
    ensure!(
        prefix == Path::new("/usr"),
        "请使用发行版提供的 Fcitx 5 开发包"
    );
    let lib = PathBuf::from(pkg_config(&["--variable=libdir"])?);
    let lib = lib
        .strip_prefix(&prefix)
        .context("Fcitx 库目录位于安装前缀之外")?;
    ensure!(
        !lib.as_os_str().is_empty() && lib.components().all(|c| matches!(c, Component::Normal(_))),
        "无效的 Fcitx 库目录"
    );

    let image = distro.image(build);
    let usr = image.join("usr");
    let addons = lib.join("fcitx5");
    let plugin = usr.join(&addons).join("libxhim_fcitx.so");
    let data = usr.join("share/fcitx5");
    let src = root.join("crates/xhim-fcitx");
    install(&target.join("release/libxhim_fcitx.so"), &plugin)?;
    install(&src.join("xhim-addon.conf"), &data.join("addon/xhim.conf"))?;
    install(&src.join("xhim.conf"), &data.join("inputmethod/xhim.conf"))?;
    for file in crate::MODEL_FILES.into_iter().chain([
        "jieba-LICENSE.txt",
        "lccc-LICENSE.txt",
        "pypinyin-LICENSE.txt",
        "wanxiang-LICENSE.txt",
    ]) {
        install(
            &root.join("model").join(file),
            &data.join("xhim").join(file),
        )?;
    }
    let icons = usr.join("share/icons/hicolor/128x128/apps");
    fs::create_dir_all(&icons)?;
    fs::write(
        icons.join("fcitx-xhim.png"),
        icon::png(&fs::read(root.join("resources/xhim.ico"))?),
    )?;

    let package = distro.pack(build, version, &plugin)?;
    let extracted = build.join("extracted");
    distro.extract(&package, &extracted)?;
    let installed = extracted.join("usr");
    verify(
        build,
        &src,
        &installed.join(addons),
        &installed.join("share/fcitx5"),
        &prefix,
    )?;
    Ok(package)
}

// Load the packaged plugin with an instrumented test InputContext on an isolated
// Fcitx event loop. Real toolkit/protocol validation is documented separately.
// The test module, profile and personal database all stay outside the archive.
fn verify(build: &Path, src: &Path, addons: &Path, data: &Path, prefix: &Path) -> Result<()> {
    let home = build.join("home");
    fs::create_dir_all(home.join("addon"))?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    fs::write(
        home.join("addon/xhimtest.conf"),
        "[Addon]\nName=XHIM checks\nType=SharedLibrary\nLibrary=libxhimtest\nCategory=Module\nOnDemand=False\n",
    )?;
    execute(
        Command::new(env::var_os("CXX").unwrap_or_else(|| "c++".into()))
            .args(["-std=c++20", "-shared", "-fPIC", "-Wall", "-Wextra"])
            .arg(src.join("tests.cpp"))
            .args(pkg_config(&["--cflags", "--libs"])?.split_whitespace())
            .arg("-o")
            .arg(home.join("libxhimtest.so")),
    )?;
    let result = Command::new("timeout")
        .args([
            "-k",
            "2",
            "20",
            "fcitx5",
            "--disable=all",
            "--enable=keyboard,xhim,xhimtest",
        ])
        .current_dir(&home)
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap_or_default())
        .env(
            "LD_LIBRARY_PATH",
            env::var_os("LD_LIBRARY_PATH").unwrap_or_default(),
        )
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &home)
        .env("FCITX_ADDON_DIRS", env::join_paths([addons, &home])?)
        .env(
            "FCITX_DATA_DIRS",
            env::join_paths([data, &home, &prefix.join("share/fcitx5")])?,
        )
        .output()
        .context("无法启动隔离的 Fcitx 5 验证进程")?;
    ensure!(
        result.status.success()
            && String::from_utf8_lossy(&result.stdout)
                .lines()
                .any(|s| s == "XHIM_FCITX_OK"),
        "Fcitx 5 插件验证失败\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let personal = xhim_core::words::Personal::open(&home.join(".local/share/fcitx5/xhim"))?;
    let words = personal.words();
    let expected = [
        ("xkhe", "行鹤"),
        ("ai", "AI"),
        ("gemini", "Gemini"),
        ("lina", "丽娜"),
        ("lina", "Lina"),
        ("lina", "莉娜"),
        ("hello", "Hello"),
        ("shift", "shift"),
    ];
    ensure!(
        words.iter().count() == expected.len()
            && expected.iter().all(|&(code, word)| words
                .find(code, word)
                .is_some_and(|(_, entry)| entry.learned)),
        "Fcitx 5 分步造词、英文记忆持久化或敏感输入隔离检查失败"
    );
    println!("Fcitx 5 插件加载、逐键输入和个人词库验证通过");
    Ok(())
}
