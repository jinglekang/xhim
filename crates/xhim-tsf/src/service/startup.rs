//! Start only the installed engine or its settings, outside key and COM callbacks.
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
        Security::TOKEN_DUPLICATE,
        System::{Environment::*, LibraryLoader::*, Threading::*},
        UI::WindowsAndMessaging::GetShellWindow,
    },
    core::{HSTRING, PCWSTR, PWSTR, Result},
};
use xhim_ipc::{Connection, Endpoint, SettingsPage};

const FIRST_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(60);

enum Trigger {
    Warm,
    MissingPipe,
}

enum LaunchState {
    Queued,
    Occupied,
    Maintenance,
}

#[derive(Default)]
pub(super) struct Startup {
    retry: Cell<Option<(Instant, Duration)>>,
    wait_for_first_key: Cell<bool>,
}

impl Startup {
    fn attempt(
        &self,
        now: Instant,
        trigger: Trigger,
        launch: impl FnOnce() -> io::Result<LaunchState>,
    ) -> io::Result<()> {
        let previous = self.retry.get();
        if previous.is_some_and(|(due, _)| now < due) {
            return Ok(());
        }
        // Arm the retry before touching registry keys or mutexes. Either can
        // be inaccessible in a restricted host, even during activation.
        let delay = previous.map_or(FIRST_RETRY, |(_, delay)| (delay * 2).min(MAX_RETRY));
        self.retry.set(Some((now + delay, delay)));
        self.wait_for_first_key.set(false);
        match (trigger, launch()?) {
            // Seeing an existing marker during activation is not a failed launch.
            // Recheck on the first missing pipe in case that process has exited.
            (Trigger::Warm, LaunchState::Occupied) => self.retry.set(None),
            (_, LaunchState::Maintenance) => {}
            (_, LaunchState::Queued) | (Trigger::MissingPipe, LaunchState::Occupied) => {
                self.wait_for_first_key.set(previous.is_none());
            }
        }
        Ok(())
    }

    pub fn warm(&self, endpoint: &Endpoint) -> io::Result<()> {
        if !endpoint.is_installed() {
            return Ok(());
        }
        self.prepare(endpoint, Trigger::Warm)
    }

    fn prepare(&self, endpoint: &Endpoint, trigger: Trigger) -> io::Result<()> {
        self.attempt(Instant::now(), trigger, || {
            if endpoint.maintenance()? {
                return Ok(LaunchState::Maintenance);
            }
            let Some(guard) = endpoint.claim_launch()? else {
                return Ok(LaunchState::Occupied);
            };
            queue(endpoint.clone(), Target::Engine { _guard: guard }).map_err(io::Error::other)?;
            Ok(LaunchState::Queued)
        })
    }

    pub fn connect(&self, endpoint: &Endpoint) -> io::Result<Connection> {
        let unavailable = |pipe: &io::Result<Connection>| {
            pipe.as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        // A ready pipe always wins, even if another host started the engine.
        let mut result = endpoint.connect();
        if endpoint.is_installed() && unavailable(&result) {
            self.prepare(endpoint, Trigger::MissingPipe)?;
            // Activation may already have queued the launch. Spend the cold-key
            // wait once; subsequent retries must run entirely in the background.
            if self.wait_for_first_key.replace(false) {
                let deadline = Instant::now() + Duration::from_millis(200);
                while Instant::now() < deadline && endpoint.starting()? {
                    thread::sleep(Duration::from_millis(5));
                    result = endpoint.connect();
                    if !unavailable(&result) {
                        break;
                    }
                }
            }
        }
        if result.is_ok() {
            self.retry.set(None);
            self.wait_for_first_key.set(false);
        }
        result
    }
}

pub(super) fn settings(endpoint: &Endpoint, page: SettingsPage) -> Result<()> {
    if !endpoint.is_installed() {
        return Err(E_ACCESSDENIED.into());
    }
    queue(endpoint.clone(), Target::Settings(page))
}

enum Target {
    Engine { _guard: OwnedHandle },
    Settings(SettingsPage),
}

impl Target {
    fn executable(&self) -> &'static str {
        match self {
            Self::Engine { .. } => "xhim-engine.exe",
            Self::Settings(_) => "xhim-settings.exe",
        }
    }

    fn command_line(&self) -> Option<Vec<u16>> {
        let Self::Settings(page) = self else {
            return None;
        };
        let argument = page.argument()?;
        Some(
            format!("{} {argument}\0", self.executable())
                .encode_utf16()
                .collect(),
        )
    }
}

struct Launch {
    endpoint: Endpoint,
    module: HMODULE,
    target: Target,
}

fn queue(endpoint: Endpoint, target: Target) -> Result<()> {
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
            target,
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
    let _ = start(&task.endpoint, &task.target);
}

fn start(endpoint: &Endpoint, target: &Target) -> Result<()> {
    let engine = matches!(target, Target::Engine { .. });
    let root = install_dir()?;
    if !module_path()?
        .as_os_str()
        .eq_ignore_ascii_case(root.join("xhim_tsf.dll").as_os_str())
        || unsafe { GetShellWindow().is_invalid() }
        || endpoint.maintenance().unwrap_or(true)
        || (engine && endpoint.engine_running().unwrap_or(true))
    {
        return Ok(());
    }
    // Never inherit the foreground application's handles, local data directory,
    // working directory, or environment (which can include credentials).
    let exe = HSTRING::from(root.join(target.executable()).as_os_str());
    let cwd = HSTRING::from(root.as_os_str());
    let Some(token) = crate::unelevated_token(TOKEN_DUPLICATE)? else {
        return Ok(());
    };
    let mut command = target.command_line();
    let mut env = ptr::null_mut();
    let mut process = PROCESS_INFORMATION::default();
    let info = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_FORCEOFFFEEDBACK,
        ..Default::default()
    };
    unsafe {
        CreateEnvironmentBlock(&mut env, Some(*token), false)?;
        let spawned = CreateProcessW(
            &exe,
            command.as_mut().map(|s| PWSTR(s.as_mut_ptr())),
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
        if engine {
            // Hand off the launch guard once the decoder has claimed its own marker.
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline
                && !endpoint.engine_running().unwrap_or(true)
                && WaitForSingleObject(process.hProcess, 10) == WAIT_TIMEOUT
            {}
        }
        let _ = CloseHandle(process.hProcess);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
