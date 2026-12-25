//! Only the in-process DLL can stay mapped in other applications after uninstall.
//! Keep it out of MSI file costing. Never queue the live path for deletion.
use std::{fs, io, path::Path};
use windows::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
            ERROR_SHARING_VIOLATION,
        },
        Storage::FileSystem::DeleteFileW,
        System::Com::CoCreateGuid,
    },
    core::HSTRING,
};

const LIVE: &str = "xhim_tsf.dll";
const BACKUP: &str = "xhim_tsf.rollback";

#[cfg(xhim_bundle)]
const PAYLOAD: &[u8] = include_bytes!(env!("XHIM_TSF_DLL"));
#[cfg(xhim_bundle)]
const DLL_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), ".0");

#[cfg(xhim_bundle)]
pub fn check_payload(source: &Path) -> io::Result<()> {
    if fs::read(source)? != PAYLOAD || version(source).as_deref() != Some(DLL_VERSION) {
        return Err(io::Error::other("invalid TSF package payload or version"));
    }
    Ok(())
}

#[cfg(xhim_bundle)]
pub fn install(root: &Path, repair: bool) -> io::Result<()> {
    if !repair && version(&root.join(LIVE)).as_deref() == Some(DLL_VERSION) {
        return Ok(());
    }
    deploy(root, PAYLOAD)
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

pub fn restore(root: &Path) -> io::Result<()> {
    let backup = root.join(BACKUP);
    if backup.try_exists()? {
        remove(root)?;
        if backup.metadata()?.len() == 0 {
            fs::remove_file(backup)?;
        } else {
            fs::rename(backup, root.join(LIVE))?;
        }
    }
    Ok(())
}

pub fn finish(root: &Path) -> io::Result<()> {
    retire(&root.join(BACKUP), delete_on_restart)
}

pub fn remove(root: &Path) -> io::Result<()> {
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
    fn install_update_and_uninstall_are_reversible_before_commit() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let live = root.join(LIVE);
        deploy(root, b"first")?;
        restore(root)?;
        assert!(!live.exists());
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
