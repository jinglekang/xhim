//! Only the in-process DLL can stay mapped in other applications after uninstall.
//! Keep it out of MSI file costing. Never queue the live path for deletion.
use std::{fs, io, os::windows::fs::MetadataExt, path::Path};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
            ERROR_SHARING_VIOLATION,
        },
        Storage::FileSystem::{DeleteFileW, FILE_ATTRIBUTE_REPARSE_POINT},
        System::Com::CoCreateGuid,
    },
    core::HSTRING,
};

const LIVE: &str = "xhim_tsf.dll";
const BACKUP: &str = "xhim_tsf.rollback";

#[cfg(xhim_bundle)]
const PAYLOADS: [&[u8]; 2] = [
    include_bytes!(env!("XHIM_TSF_DLL")),
    include_bytes!(env!("XHIM_TSF_DLL_X86")),
];
#[cfg(any(xhim_bundle, test))]
const DLL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), ".0");
#[cfg(any(xhim_bundle, test))]
const MACHINES: [u16; 2] = [0x8664, 0x014c]; // AMD64, I386

// Inspect the PE file header directly. A 64-bit installer cannot load an x86 DLL.
#[cfg(any(xhim_bundle, test))]
fn dll_machine(bytes: &[u8]) -> Option<u16> {
    let pe = u32::from_le_bytes(bytes.get(0x3c..0x40)?.try_into().ok()?);
    let header = bytes.get(pe as usize..)?.get(..24)?;
    let flags = u16::from_le_bytes([header[22], header[23]]);
    (bytes.starts_with(b"MZ") && header.starts_with(b"PE\0\0") && flags & 0x2000 != 0)
        .then(|| u16::from_le_bytes([header[4], header[5]]))
}

#[cfg(xhim_bundle)]
pub fn check_payload(sources: [&Path; 2]) -> io::Result<()> {
    for ((source, bytes), machine) in sources.into_iter().zip(PAYLOADS).zip(MACHINES) {
        if fs::read(source)? != bytes
            || dll_machine(bytes) != Some(machine)
            || version(source).as_deref() != Some(DLL_VERSION)
        {
            return Err(io::Error::other(
                "invalid TSF package payload, architecture or version",
            ));
        }
    }
    Ok(())
}

// These actions run as SYSTEM. Do not follow a junction in either Program Files tree.
fn directory(root: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(root) {
        Ok(meta)
            if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 =>
        {
            Ok(true)
        }
        Ok(_) => Err(io::ErrorKind::InvalidInput.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub fn apply([x64, x86]: [&Path; 2], action: &str) -> io::Result<()> {
    let operation = match action {
        #[cfg(xhim_bundle)]
        "deploy" | "repair" => return install([x64, x86], PAYLOADS, action == "repair"),
        "restore" => restore,
        "finish" => finish,
        "retire" => remove,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let run = |root: &Path| {
        if directory(root)? {
            operation(root)?;
        }
        Ok(())
    };
    // Unwind in reverse order and always attempt both directories.
    run(x86).and(run(x64))
}

#[cfg(any(xhim_bundle, test))]
fn install(roots: [&Path; 2], payloads: [&[u8]; 2], repair: bool) -> io::Result<()> {
    for ((root, bytes), machine) in roots.into_iter().zip(payloads).zip(MACHINES) {
        if !directory(root)? {
            fs::create_dir(root)?;
        }
        let live = root.join(LIVE);
        if !repair
            && version(&live).as_deref() == Some(DLL_VERSION)
            && dll_machine(&fs::read(&live)?) == Some(machine)
        {
            continue;
        }
        deploy(root, bytes)?;
    }
    Ok(())
}

#[cfg(any(xhim_bundle, test))]
fn version(path: &Path) -> Option<String> {
    use windows::{
        Win32::System::ApplicationInstallationAndServicing::MsiGetFileVersionW, core::PWSTR,
    };
    let mut version = [0u16; 32];
    let mut len = version.len() as u32;
    let status = unsafe {
        MsiGetFileVersionW(
            &HSTRING::from(path),
            Some(PWSTR(version.as_mut_ptr())),
            Some(&mut len),
            None,
            None,
        )
    };
    (status == 0).then(|| String::from_utf16_lossy(&version[..len as usize]))
}

#[cfg(any(test, xhim_bundle))]
fn deploy(root: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let live = root.join(LIVE);
    let backup = root.join(BACKUP);
    if live.try_exists()? && fs::read(&live)? == bytes {
        return Ok(());
    }
    if backup.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    let staged = root.join("xhim_tsf.new");
    let mut file = fs::File::create_new(&staged)?;
    let result = (|| {
        file.write_all(bytes)?;
        drop(file);
        if live.try_exists()? {
            fs::rename(&live, &backup)?;
        } else {
            // An empty backup records that rollback should remove a first install.
            fs::File::create_new(&backup)?;
        }
        fs::rename(&staged, &live)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staged);
    }
    result
}

fn restore(root: &Path) -> io::Result<()> {
    let backup = root.join(BACKUP);
    if backup.try_exists()? {
        retire(&root.join(LIVE), delete_on_restart)?;
        if backup.metadata()?.len() == 0 {
            fs::remove_file(backup)?;
            let _ = fs::remove_dir(root);
        } else {
            fs::rename(backup, root.join(LIVE))?;
        }
    }
    Ok(())
}

fn finish(root: &Path) -> io::Result<()> {
    retire(&root.join(BACKUP), delete_on_restart)
}

fn remove(root: &Path) -> io::Result<()> {
    retire(&root.join(LIVE), delete_on_restart)?;
    // MSI already tried to remove the install directory before this commit.
    let _ = fs::remove_dir(root);
    Ok(())
}

#[cfg(test)]
fn delete_on_restart(_: &Path) -> io::Result<()> {
    panic!("tests cannot schedule system file deletion")
}

#[cfg(not(test))]
fn delete_on_restart(path: &Path) -> io::Result<()> {
    use windows::{
        Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW},
        core::PCWSTR,
    };
    unsafe {
        MoveFileExW(
            &HSTRING::from(path),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        )?;
    }
    Ok(())
}

fn retire(path: &Path, defer: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    match unsafe { DeleteFileW(&HSTRING::from(path)) } {
        Ok(()) => return Ok(()),
        Err(e)
            if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() =>
        {
            return Ok(());
        }
        Err(e)
            if e.code() == ERROR_ACCESS_DENIED.to_hresult()
                || e.code() == ERROR_SHARING_VIOLATION.to_hresult() => {}
        Err(e) => return Err(e.into()),
    }
    let retired = path.with_file_name(format!("xhim-{:?}.tmp", unsafe { CoCreateGuid()? }));
    fs::rename(path, &retired)?;
    if let Err(e) = defer(&retired) {
        fs::rename(retired, path)?;
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{Foundation::FreeLibrary, System::LibraryLoader::LoadLibraryW};

    #[test]
    fn payload_architecture_requires_a_valid_dll_header() -> io::Result<()> {
        let system = std::env::var_os("SystemRoot").unwrap();
        let bytes = fs::read(Path::new(&system).join("System32/version.dll"))?;
        assert_eq!(
            dll_machine(&bytes),
            Some(if cfg!(target_arch = "x86") {
                MACHINES[1]
            } else {
                MACHINES[0]
            })
        );
        assert_eq!(dll_machine(&bytes[..63]), None);
        let mut bad = bytes;
        bad[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(dll_machine(&bad), None);
        Ok(())
    }

    #[test]
    fn both_modules_share_install_repair_rollback_and_removal() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let x64 = temp.path().join("native");
        let x86 = temp.path().join("wow");
        let roots = [x64.as_path(), x86.as_path()];
        fs::create_dir(&x64)?;
        fs::write(x64.join(LIVE), b"previous")?;
        install(roots, [b"x64", b"x86"], false)?;
        apply(roots, "restore")?;
        assert_eq!(fs::read(x64.join(LIVE))?, b"previous");
        assert!(!x86.exists());

        install(roots, [b"x64", b"x86"], false)?;
        apply(roots, "finish")?;
        assert_eq!(fs::read(x64.join(LIVE))?, b"x64");
        assert_eq!(fs::read(x86.join(LIVE))?, b"x86");
        fs::write(x86.join(LIVE), b"corrupt")?;
        install(roots, [b"x64", b"x86"], true)?;
        assert!(!x64.join(BACKUP).exists());
        assert_eq!(fs::read(x86.join(BACKUP))?, b"corrupt");
        assert_eq!(fs::read(x86.join(LIVE))?, b"x86");
        apply(roots, "finish")?;
        fs::write(x86.join("other"), b"keep")?;
        apply(roots, "retire")?;
        apply(roots, "retire")?;
        assert!(!x64.exists());
        assert!(!x86.join(LIVE).exists());
        assert_eq!(fs::read(x86.join("other"))?, b"keep");
        Ok(())
    }

    #[test]
    fn failed_x86_deploy_does_not_block_x64_rollback() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let x64 = temp.path().join("native");
        let x86 = temp.path().join("wow");
        let roots = [x64.as_path(), x86.as_path()];
        fs::create_dir(&x64)?;
        fs::write(x64.join(LIVE), b"previous")?;
        fs::write(&x86, b"not a directory")?;
        assert!(install(roots, [b"x64", b"x86"], false).is_err());
        assert_eq!(fs::read(x64.join(LIVE))?, b"x64");
        assert!(apply(roots, "restore").is_err());
        assert_eq!(fs::read(x64.join(LIVE))?, b"previous");
        assert_eq!(fs::read(x86)?, b"not a directory");
        Ok(())
    }

    #[test]
    fn install_update_and_uninstall_are_reversible_before_commit() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let live = root.join(LIVE);
        deploy(root, b"first")?;
        restore(root)?;
        assert!(!live.exists());
        fs::create_dir(root)?;
        deploy(root, b"first")?;
        finish(root)?;
        deploy(root, b"first")?;
        assert!(!root.join(BACKUP).exists());
        restore(root)?;
        assert_eq!(fs::read(&live)?, b"first");
        deploy(root, b"second")?;
        assert_eq!(fs::read(&live)?, b"second");
        restore(root)?;
        assert_eq!(fs::read(&live)?, b"first");
        deploy(root, b"second")?;
        finish(root)?;
        assert_eq!(fs::read(&live)?, b"second");
        let keep = root.join("unrelated");
        fs::write(&keep, b"keep")?;
        remove(root)?;
        remove(root)?;
        assert!(keep.exists());
        assert!(!live.exists());
        Ok(())
    }

    #[test]
    fn mapped_dll_is_retired_without_risk_to_a_reinstall() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let live = root.join(LIVE);
        let src = std::env::var_os("SystemRoot").unwrap();
        fs::copy(Path::new(&src).join("System32/version.dll"), &live)?;
        assert!(version(&live).is_some());
        let module = unsafe { LoadLibraryW(&HSTRING::from(live.as_path()))? };
        // A failed update while another app holds this module restores the old image.
        deploy(root, b"replacement")?;
        assert_eq!(fs::read(&live)?, b"replacement");
        restore(root)?;
        assert!(version(&live).is_some());
        // Simulate the privileged scheduling call. Never enqueue a real reboot operation.
        let failed = retire(&live, |_| Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(live.is_file());
        let mut queued = None;
        retire(&live, |p| {
            queued = Some(p.to_owned());
            Ok(())
        })?;
        let queued = queued.unwrap();
        assert!(queued.is_file());
        assert_ne!(queued, live);
        assert_eq!(queued.parent(), Some(root));
        assert!(!live.exists());
        deploy(root, b"new")?;
        finish(root)?;
        unsafe { FreeLibrary(module)? };
        fs::remove_file(queued)?;
        assert_eq!(fs::read(live)?, b"new");
        Ok(())
    }
}
