//! Start only the installed decoder, outside the host's key and COM callbacks.
use crate::{install_dir, module_path};
use std::{
    cell::Cell,
    ffi::c_void,
    io,
    os::windows::io::OwnedHandle,
    ptr, thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{TOKEN_DUPLICATE, TOKEN_QUERY},
        System::{Environment::*, LibraryLoader::*, Threading::*},
        UI::{Shell::IsUserAnAdmin, WindowsAndMessaging::GetShellWindow},
    },
    core::{HSTRING, PCWSTR, Result},
};
use xhim_ipc::{Connection, Endpoint};

#[derive(Default)]
pub(super) struct Startup {
    retry_after: Cell<Option<Instant>>,
}

impl Startup {
    pub fn warm(&self, endpoint: &Endpoint) {
        if let Ok(Some(guard)) = endpoint.claim_launch() {
            let _ = queue(endpoint.clone(), guard);
        }
    }

    pub fn connect(&self, endpoint: &Endpoint) -> io::Result<Connection> {
        let unavailable = |pipe: &io::Result<Connection>| {
            pipe.as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        let mut result = endpoint.connect();
        if endpoint.is_installed()
            && unavailable(&result)
            && self.retry_after.get().is_none_or(|t| Instant::now() >= t)
            && !endpoint.maintenance()?
        {
            self.warm(endpoint);
            // Wait only on the first cold key, never under a TSF edit lock.
            // A blocked launch must not stall every subsequent keystroke.
            let deadline = Instant::now() + Duration::from_millis(200);
            self.retry_after
                .set(Some(Instant::now() + Duration::from_secs(2)));
            while endpoint.starting()? && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
                result = endpoint.connect();
                if !unavailable(&result) {
                    break;
                }
            }
        }
        if result.is_ok() {
            self.retry_after.set(None);
        }
        result
    }
}

struct Launch {
    endpoint: Endpoint,
    module: HMODULE,
    _guard: OwnedHandle,
}

fn queue(endpoint: Endpoint, guard: OwnedHandle) -> Result<()> {
    unsafe {
        // The host may release the last COM object immediately after activation.
        let mut module = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            PCWSTR(run as *const () as _),
            &mut module,
        )?;
        let task = Box::into_raw(Box::new(Launch {
            endpoint,
            module,
            _guard: guard,
        }));
        TrySubmitThreadpoolCallback(Some(run), Some(task.cast()), None).inspect_err(|_| {
            drop(Box::from_raw(task));
            let _ = FreeLibrary(module);
        })
    }
}

unsafe extern "system" fn run(instance: PTP_CALLBACK_INSTANCE, context: *mut c_void) {
    let task = unsafe { Box::from_raw(context.cast::<Launch>()) };
    unsafe {
        FreeLibraryWhenCallbackReturns(instance, task.module);
    }
    let _ = start(&task.endpoint);
}

fn start(endpoint: &Endpoint) -> Result<()> {
    let root = install_dir()?;
    if !module_path()?
        .as_os_str()
        .eq_ignore_ascii_case(root.join("xhim_tsf.dll").as_os_str())
        || unsafe { IsUserAnAdmin().as_bool() || GetShellWindow().is_invalid() }
        || endpoint.maintenance().unwrap_or(true)
        || endpoint.engine_running().unwrap_or(true)
    {
        return Ok(());
    }
    // Never inherit the foreground application's handles, local data directory,
    // working directory, or environment (which can include credentials).
    let exe = HSTRING::from(root.join("xhim-engine.exe").as_os_str());
    let cwd = HSTRING::from(root.as_os_str());
    let mut token = HANDLE::default();
    let mut env = ptr::null_mut();
    let mut process = PROCESS_INFORMATION::default();
    let info = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut token,
        )?;
        let created = CreateEnvironmentBlock(&mut env, Some(token), false);
        let _ = CloseHandle(token);
        created?;
        let spawned = CreateProcessW(
            &exe,
            None,
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            Some(env),
            &cwd,
            &info,
            &mut process,
        );
        let _ = DestroyEnvironmentBlock(env);
        spawned?;
        let _ = CloseHandle(process.hThread);
        // Hand off the launch guard once the decoder has claimed its own marker.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline
            && !endpoint.engine_running().unwrap_or(true)
            && WaitForSingleObject(process.hProcess, 10) == WAIT_TIMEOUT
        {}
        let _ = CloseHandle(process.hProcess);
    }
    Ok(())
}

#[test]
fn stalled_startup_does_not_repeat_the_wait_or_delay_a_ready_connection() {
    use xhim_ipc::Listener;
    let dir = tempfile::tempdir().unwrap();
    let endpoint = Endpoint::installed(dir.path().join("xhim-engine.exe")).unwrap();
    let _pending = endpoint.claim_engine().unwrap().unwrap();
    let startup = Startup::default();
    assert!(startup.connect(&endpoint).is_err());
    let retry = startup.retry_after.get().unwrap();
    assert!(startup.connect(&endpoint).is_err());
    assert_eq!(startup.retry_after.get(), Some(retry));

    let editor = Endpoint::local().unwrap();
    let (_listener, _stop) = Listener::bind(editor.clone()).unwrap();
    assert!(startup.connect(&editor).is_ok());
    assert_eq!(startup.retry_after.get(), None);
}
