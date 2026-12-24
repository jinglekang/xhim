//! In-process Windows Text Services Framework keyboard service.
#![cfg(windows)]

mod input;
mod popup;
mod registration;
mod service;

use std::{
    cell::RefCell,
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{
            CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_POINTER, HMODULE, S_FALSE,
            S_OK,
        },
        System::{
            Com::{IClassFactory, IClassFactory_Impl},
            LibraryLoader::*,
        },
        UI::TextServices::{ITfKeyEventSink, ITfTextInputProcessor},
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, Ref, Result, implement},
};
use xhim_core::Engine;

const CLASS: GUID = GUID::from_u128(0x78dcc8e0_dd29_44ea_b07d_26b711d00079);
const PROFILE: GUID = GUID::from_u128(0xd2946c64_5025_4233_b5a0_aaa5aae4002c);
const LANG: u16 = 0x0804;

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
    local: Option<LocalProfile>,
    _lifetime: Lifetime,
}

/// A process-local TSF host supplies its model and displays mode changes itself.
/// The system language bar may belong to a different installed keyboard.
#[derive(Clone)]
pub struct LocalService {
    model: Arc<Mutex<Arc<Engine>>>,
    root: PathBuf,
    word_update: Arc<dyn Fn(bool) + Send + Sync>,
    enabled: Arc<AtomicBool>,
}

impl LocalService {
    pub fn new(
        model: Arc<Engine>,
        root: PathBuf,
        word_update: impl Fn(bool) + Send + Sync + 'static,
    ) -> Self {
        Self {
            model: Arc::new(Mutex::new(model)),
            root,
            word_update: Arc::new(word_update),
            enabled: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn bind(&self) -> LocalProfile {
        LocalProfile {
            service: self.clone(),
            events: Rc::default(),
        }
    }

    pub fn chinese(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// A composition already in progress keeps its model until the next input.
    pub fn reload(&self, model: Arc<Engine>) {
        *self.model.lock().unwrap_or_else(|e| e.into_inner()) = model;
    }
}

/// Created on the editor's STA. The COM sink never crosses threads.
#[derive(Clone)]
pub struct LocalProfile {
    service: LocalService,
    events: Rc<RefCell<Option<ITfKeyEventSink>>>,
}

impl LocalProfile {
    pub fn factory(&self) -> IClassFactory {
        Factory {
            local: Some(self.clone()),
            _lifetime: Lifetime::new(),
        }
        .into()
    }

    pub fn events(&self) -> Option<ITfKeyEventSink> {
        self.events.borrow().clone()
    }

    pub fn chinese(&self) -> bool {
        self.service.chinese()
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
        let service: ITfTextInputProcessor = service::Processor::new(self.local.clone()).into();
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
            local: None,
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
