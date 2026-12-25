#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod version;
#[cfg(windows)]
mod wix;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::{env, fs, io, path::PathBuf, process::Command};

#[cfg(windows)]
use std::path::Path;

#[cfg(windows)]
const TARGET: &str = "x86_64-pc-windows-msvc";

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
    file.persist(&output)?;
    println!("{}", output.display());
    Ok(())
}

#[cfg(windows)]
fn compile(target: &Path, bin: &Path, version: &str) -> Result<()> {
    const FLAGS: &str = "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS";
    let mut flags = env::var_os(FLAGS).unwrap_or_default();
    flags.push(" -C target-feature=+crt-static");
    let build = |action: &str| {
        let mut cmd = cargo();
        cmd.args([action, "--locked", "--release", "--target", TARGET])
            .arg("--target-dir")
            .arg(target)
            .args(["-p", "xhim-tsf"])
            .env(FLAGS, &flags);
        cmd
    };
    execute(build("build").args(["-p", "xhim-engine", "--lib", "--bin", "xhim-engine"]))?;
    version::check_engine(&bin.join("xhim-engine.exe"), version)?;

    // The installer owns the live DLL. Only the setup action carries its bytes.
    let dll = bin.join("xhim_tsf.dll");
    execute(build("rustc").env("XHIM_TSF_DLL", &dll).args([
        "--bin",
        "xhim-setup",
        "--",
        "--cfg",
        "xhim_bundle",
    ]))?;
    execute(
        Command::new(bin.join("xhim-setup.exe"))
            .arg("check-payload")
            .arg(dll),
    )
    .context("安装程序内嵌的 TSF DLL 内容或版本不匹配")
}

#[cfg(windows)]
fn msi(root: &Path, target: &Path, version: &str, build: &Path) -> Result<PathBuf> {
    version::validate(version)?;

    let bin = target.join(TARGET).join("release");
    compile(target, &bin, version)?;
    let name = format!("xhim-{version}-x64.msi");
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

    // Administrative extraction checks the packaged model without registering the IME.
    let image = build.join("image");
    execute(
        system("msiexec.exe")?
            .arg("/a")
            .arg(&msi)
            .arg("/qn")
            .arg(format!("TARGETDIR={}", image.display())),
    )?;
    execute(Command::new(image.join("PFiles64/XHIM/xhim-engine.exe")).arg("--check"))
        .context("安装包内的模型加载失败，请检查 docs/TRAINING.md")?;

    Ok(msi)
}
