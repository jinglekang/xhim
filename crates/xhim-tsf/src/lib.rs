//! In-process Windows Text Services Framework keyboard service.
#![cfg(windows)]

mod input;
mod service;

pub use service::TextSession;

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{
            CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HANDLE, HMODULE,
            S_FALSE, S_OK,
        },
        Security::{
            GetTokenInformation, TOKEN_ACCESS_MASK, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
        },
        System::{
            Com::{IClassFactory, IClassFactory_Impl},
            LibraryLoader::*,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::TextServices::ITfTextInputProcessor,
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, Owned, PCWSTR, Ref, Result, implement},
};
use xhim_ipc::Endpoint;

pub const CLASS: GUID = GUID::from_u128(0x78dcc8e0_dd29_44ea_b07d_26b711d00079);
pub const PROFILE: GUID = GUID::from_u128(0xd2946c64_5025_4233_b5a0_aaa5aae4002c);
pub const LANG: u16 = 0x0804;

/// CreateProcessW uses the process token even if the calling thread impersonates a user.
pub fn unelevated_token(access: TOKEN_ACCESS_MASK) -> Result<Option<Owned<HANDLE>>> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | access, &mut token)?;
        let token = Owned::new(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0;
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )?;
        Ok((elevation.TokenIsElevated == 0).then_some(token))
    }
}

fn under_program_files(id: &GUID) -> Result<PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
    unsafe {
        let folder = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let root = OsString::from_wide(folder.as_wide());
        CoTaskMemFree(Some(folder.0.cast()));
        Ok(PathBuf::from(root).join("XHIM"))
    }
}

pub fn install_dir_x86() -> Result<PathBuf> {
    under_program_files(&windows::Win32::UI::Shell::FOLDERID_ProgramFilesX86)
}

#[cfg(target_pointer_width = "64")]
pub fn install_dir() -> Result<PathBuf> {
    under_program_files(&windows::Win32::UI::Shell::FOLDERID_ProgramFilesX64)
}

// WOW64 cannot resolve FOLDERID_ProgramFilesX64. Read the native machine
// value rather than trusting the application's environment or working directory.
#[cfg(target_pointer_width = "32")]
pub fn install_dir() -> Result<PathBuf> {
    use windows::{Win32::System::Registry::*, core::w};
    let mut buf = vec![0u16; 32768];
    let mut size = size_of_val(buf.as_slice()) as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion"),
            w!("ProgramFilesDir"),
            RRF_SUBKEY_WOW6464KEY | RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()?;
    }
    let end = buf.iter().position(|&c| c == 0).ok_or(E_FAIL)?;
    let root = PathBuf::from(OsString::from_wide(&buf[..end]));
    if !root.is_absolute() {
        return Err(E_FAIL.into());
    }
    Ok(root.join("XHIM"))
}

// Only an installed service may connect to or launch the shared x64 programs.
fn installed_root() -> Result<PathBuf> {
    let root = install_dir()?;
    #[cfg(target_pointer_width = "32")]
    let service = install_dir_x86()?.join("xhim_tsf.dll");
    #[cfg(target_pointer_width = "64")]
    let service = root.join("xhim_tsf.dll");
    if !module_path()?
        .as_os_str()
        .eq_ignore_ascii_case(service.as_os_str())
    {
        return Err(windows::Win32::Foundation::E_ACCESSDENIED.into());
    }
    Ok(root)
}

// Resolve the service, never the host executable or its current directory.
fn module() -> Result<HMODULE> {
    let mut handle = HMODULE::default();
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(DllGetClassObject as *const () as *const u16),
            &mut handle,
        )?;
    }
    Ok(handle)
}

fn module_path() -> Result<PathBuf> {
    let mut buf = vec![0; 32768];
    let n = unsafe { GetModuleFileNameW(Some(module()?), &mut buf) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(E_FAIL.into());
    }
    Ok(OsString::from_wide(&buf[..n]).into())
}

static OBJECTS: AtomicUsize = AtomicUsize::new(0);
static LOCKS: AtomicUsize = AtomicUsize::new(0);

/// Covers the factory, service and any TSF callbacks retained after deactivation.
struct Lifetime;

impl Lifetime {
    fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::Release);
    }
}

#[implement(IClassFactory)]
struct Factory {
    _lifetime: Lifetime,
}

/// Bind a specific local engine to the trial editor independently of the active keyboard.
#[derive(Clone)]
pub struct LocalService {
    endpoint: Endpoint,
    enabled: Arc<AtomicBool>,
}

impl LocalService {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            enabled: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn chinese(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        iid: *const GUID,
        result: *mut *mut c_void,
    ) -> Result<()> {
        if result.is_null() || iid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *result = ptr::null_mut() };
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let service: ITfTextInputProcessor = service::Processor::new().into();
        unsafe { service.query(iid, result).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, Ordering::Relaxed);
        } else {
            LOCKS
                .try_update(Ordering::Release, Ordering::Relaxed, |n| n.checked_sub(1))
                .map_err(|_| E_FAIL)?;
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    iid: *const GUID,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() || iid.is_null() || class.is_null() {
        return E_POINTER;
    }
    unsafe {
        *result = ptr::null_mut();
        if *class != CLASS {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory {
            _lifetime: Lifetime::new(),
        }
        .into();
        factory.query(iid, result)
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::Acquire) == 0 && LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}
