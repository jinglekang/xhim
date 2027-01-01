#[cfg(target_os = "linux")]
mod linux;
mod model;
#[cfg(windows)]
mod version;
#[cfg(windows)]
mod wix;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub use model::{fetch_model, verify_manifest, write_manifest};

#[cfg(windows)]
const TARGET: &str = "x86_64-pc-windows-msvc";
#[cfg(windows)]
const X86: &str = "i686-pc-windows-msvc";

#[derive(Deserialize)]
struct Workspace {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

#[cfg(windows)]
fn system(name: &str) -> Result<Command> {
    let root = env::var_os("SystemRoot").context("找不到 Windows 系统目录")?;
    Ok(Command::new(Path::new(&root).join("System32").join(name)))
}

fn execute(command: &mut Command) -> Result<()> {
    let status = command.status();
    let name = command.get_program().to_string_lossy();
    let status = status.with_context(|| format!("无法启动 {name}"))?;
    ensure!(status.success(), "{name} 执行失败（{status}）");
    Ok(())
}

fn download(url: &str, path: &Path) -> Result<()> {
    #[cfg(windows)]
    let mut curl = system("curl.exe")?;
    #[cfg(target_os = "linux")]
    let mut curl = Command::new("curl");
    execute(
        curl.args(["-q", "-fsSL", "--proto", "=https", "--retry", "3"])
            .args(["--connect-timeout", "15", "--max-time", "180", "-o"])
            .arg(path)
            .arg(url),
    )
}

pub fn run() -> Result<()> {
    let metadata = cargo()
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .output()?;
    ensure!(
        metadata.status.success(),
        "Cargo 元数据读取失败\n{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let Workspace {
        workspace_root: root,
        target_directory: target,
        packages,
    } = serde_json::from_slice(&metadata.stdout)?;
    // Cargo preserves forward slashes from CARGO_TARGET_DIR. Windows Installer
    // requires native separators in both the MSI path and TARGETDIR.
    #[cfg(windows)]
    let target = std::path::absolute(target)?;
    super::check_model(&root)?;
    let version = packages
        .iter()
        .find(|p| p.name == "xhim-engine")
        .context("工作区中缺少 xhim-engine")?
        .version
        .as_str();
    let scratch = tempfile::tempdir_in(&target)?;
    #[cfg(windows)]
    let artifact = msi(&root, &target, version, scratch.path())?;
    #[cfg(target_os = "linux")]
    let artifact = linux::package(&root, &target, version, scratch.path())?;

    // The release directory and the Cargo target directory may be on different drives.
    let release = root.join("release");
    fs::create_dir_all(&release)?;
    let output = release.join(artifact.file_name().unwrap());
    let mut file = tempfile::NamedTempFile::new_in(&release)?;
    io::copy(&mut fs::File::open(artifact)?, &mut file)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    file.persist(&output)?;
    println!("{}", output.display());
    Ok(())
}

#[test]
fn deployment_size_includes_all_files_even_above_target() {
    let root = tempfile::tempdir().unwrap();
    let model = root.path().join("model");
    fs::create_dir(&model).unwrap();
    fs::File::create(model.join("lm.int8.safetensors"))
        .unwrap()
        .set_len(49_999_989)
        .unwrap();
    fs::write(model.join("lexicon.bin"), [1; 8]).unwrap();
    assert!(super::check_model_size(root.path()).is_err());
    let rank = model.join("rank.json");
    fs::write(&rank, []).unwrap();
    assert!(super::check_model_size(root.path()).is_err());
    fs::write(&rank, b"{}").unwrap();
    assert_eq!(super::check_model_size(root.path()).unwrap(), 49_999_999);
    fs::write(&rank, b"{}\n").unwrap();
    assert_eq!(super::check_model_size(root.path()).unwrap(), 50_000_000);
    fs::write(&rank, b"{}\n\n").unwrap();
    assert_eq!(super::check_model_size(root.path()).unwrap(), 50_000_001);
}

#[test]
fn deployment_rejects_compressed_data_under_raw_file_names() {
    let root = tempfile::tempdir().unwrap();
    let model = root.path().join("model");
    fs::create_dir(&model).unwrap();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../model");
    for name in super::MODEL_FILES {
        fs::copy(source.join(name), model.join(name)).unwrap();
    }
    fs::copy(source.join("manifest.json"), model.join("manifest.json")).unwrap();
    super::check_model(root.path()).unwrap();
    // A zlib stream encoding a valid ranker with empty lookup tables.
    let compressed = b"\x78\x9c\xab\x56\x2a\x4f\xcd\x4c\xcf\x28\x29\x56\xb2\x8a\x36\xd0\
                      \xc1\x80\xb1\x3a\x4a\xa9\x79\x29\x99\x79\xe9\x40\xf9\xea\x5a\x1d\
                      \xa5\x94\xcc\xc4\x9c\xfc\xf4\xd2\x54\x10\xaf\x16\x00\x06\x0c\x12\
                      \x0c";
    for name in super::MODEL_FILES {
        let file = model.join(name);
        fs::write(&file, compressed).unwrap();
        assert!(super::check_model(root.path()).is_err(), "{name}");
        fs::copy(source.join(name), file).unwrap();
    }
}

#[cfg(windows)]
fn compile(target: &Path, bin: &Path, version: &str) -> Result<()> {
    let build = |action: &str, package: &str, arch: &str| {
        let key = format!(
            "CARGO_TARGET_{}_RUSTFLAGS",
            arch.replace('-', "_").to_ascii_uppercase()
        );
        let mut flags = env::var_os(&key).unwrap_or_default();
        flags.push(" -C target-feature=+crt-static");
        let mut cmd = cargo();
        cmd.args([action, "--locked", "--release", "--target", arch])
            .arg("--target-dir")
            .arg(target)
            .args(["-p", package])
            .env(key, flags);
        cmd
    };
    execute(build("build", "xhim-tsf", X86).arg("--lib"))
        .context("编译 32 位 TSF 失败，请确认已运行 rustup target add i686-pc-windows-msvc")?;
    // Keep the DLL and its bundler on the same Windows API features. Build the
    // engine and settings together so they share one set of UI dependencies.
    execute(build("build", "xhim-tsf", TARGET).arg("--lib"))?;
    execute(build("build", "xhim-engine", TARGET).args([
        "-p",
        "xhim-settings",
        "--bin",
        "xhim-engine",
        "--bin",
        "xhim-settings",
    ]))?;
    version::check_engine(&bin.join("xhim-engine.exe"), version)?;

    // MSI file costing must not try to close applications hosting either DLL.
    let dll = bin.join("xhim_tsf.dll");
    let dll_x86 = target.join(X86).join("release/xhim_tsf.dll");
    execute(
        build("rustc", "xhim-tsf", TARGET)
            .env("XHIM_TSF_DLL", &dll)
            .env("XHIM_TSF_DLL_X86", &dll_x86)
            .args(["--bin", "xhim-setup", "--", "--cfg", "xhim_bundle"]),
    )?;
    execute(
        Command::new(bin.join("xhim-setup.exe"))
            .arg("check-payload")
            .arg(dll)
            .arg(dll_x86),
    )
    .context("安装程序内嵌的 TSF DLL 内容或版本不匹配")
}

#[cfg(windows)]
fn msi(root: &Path, target: &Path, version: &str, build: &Path) -> Result<PathBuf> {
    version::validate(version)?;

    let bin = target.join(TARGET).join("release");
    compile(target, &bin, version)?;
    let name = format!("xhim-{version}-windows-x64.msi");
    let msi = build.join(&name);
    let (wix, ui) = wix::prepare(target, build)?;
    let icon = root.join("resources/xhim.ico");
    execute(
        Command::new(&wix)
            .arg("build")
            .arg(root.join("crates/xhim-tsf/installer.wxs"))
            .args(["-arch", "x64", "-culture", "zh-CN", "-ext"])
            .arg(ui)
            .args(["-wx", "-pdbtype", "none"])
            .arg("-d")
            .arg(format!("Version={version}"))
            .arg("-d")
            .arg(format!("Bin={}", bin.display()))
            .arg("-d")
            .arg(format!("Model={}", root.join("model").display()))
            .arg("-d")
            .arg(format!("Icon={}", icon.display()))
            .arg("-intermediateFolder")
            .arg(build.join("obj"))
            .arg("-o")
            .arg(&msi),
    )?;
    execute(
        Command::new(wix)
            .args(["msi", "validate"])
            .arg(&msi)
            .arg("-wx"),
    )?;

    // Check both programs without registering the IME or opening personal settings.
    let image = build.join("image");
    execute(
        system("msiexec.exe")?
            .arg("/a")
            .arg(&msi)
            .arg("/qn")
            .arg(format!("TARGETDIR={}", image.display())),
    )?;
    let installed = image.join("PFiles64/XHIM");
    ensure!(
        fs::read(installed.join("xhim-settings.exe"))? == fs::read(bin.join("xhim-settings.exe"))?,
        "安装包内的设置程序与构建结果不一致"
    );
    execute(Command::new(installed.join("xhim-engine.exe")).arg("--check"))
        .context("安装包内的模型加载失败，请检查 docs/TRAINING.md")?;

    Ok(msi)
}
