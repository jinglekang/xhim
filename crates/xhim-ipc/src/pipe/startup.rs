//! The login entry, TSF hosts and MSI share the same user/session as the pipe.
use super::*;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Registry::*;

fn wide(name: String) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

impl Endpoint {
    fn marker(&self, role: &str) -> Vec<u16> {
        wide(format!(r"Local\{}-{role}", self.id))
    }

    // Only the lifetime of the handle matters. No host thread waits on a mutex.
    fn claim(&self, role: &str) -> Result<Option<OwnedHandle>> {
        let name = self.marker(role);
        unsafe {
            let handle = owned(CreateMutexW(null(), 0, name.as_ptr()))?;
            Ok((GetLastError() != ERROR_ALREADY_EXISTS).then_some(handle))
        }
    }

    fn present(&self, role: &str) -> Result<bool> {
        let name = self.marker(role);
        match owned(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) }) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn engine_running(&self) -> Result<bool> {
        self.present("engine")
    }

    pub fn starting(&self) -> Result<bool> {
        Ok(self.present("launch")? || self.engine_running()?)
    }

    /// Held by the winning process from before loading the model until exit.
    pub fn claim_engine(&self) -> Result<Option<OwnedHandle>> {
        let guard = self.claim("engine")?;
        if self.maintenance()? {
            return Ok(None);
        }
        Ok(guard)
    }

    /// Keep other applications from spawning another process during startup.
    pub fn claim_launch(&self) -> Result<Option<OwnedHandle>> {
        if !self.is_installed() || self.engine_running()? {
            return Ok(None);
        }
        let guard = self.claim("launch")?;
        if guard.is_none() || self.maintenance()? || self.engine_running()? {
            return Ok(None);
        }
        Ok(guard)
    }

    // MSI actions run in different processes. A volatile key spans the actions
    // without disabling future logins if setup is terminated unexpectedly.
    fn setup_key(&self) -> Vec<u16> {
        wide(format!(r"Software\{}-setup", self.id))
    }

    pub fn maintenance(&self) -> Result<bool> {
        let mut key = null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                self.setup_key().as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            )
        };
        match status {
            ERROR_SUCCESS => {
                unsafe {
                    RegCloseKey(key);
                }
                Ok(true)
            }
            ERROR_FILE_NOT_FOUND => Ok(false),
            code => Err(Error::from_raw_os_error(code as i32)),
        }
    }

    pub fn set_maintenance(&self, enabled: bool) -> Result<()> {
        let name = self.setup_key();
        let status = unsafe {
            if enabled {
                let mut key = null_mut();
                let code = RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    name.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_VOLATILE,
                    KEY_QUERY_VALUE,
                    null(),
                    &mut key,
                    null_mut(),
                );
                if code == ERROR_SUCCESS {
                    RegCloseKey(key);
                }
                code
            } else {
                RegDeleteKeyW(HKEY_CURRENT_USER, name.as_ptr())
            }
        };
        if status == ERROR_SUCCESS || (!enabled && status == ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(Error::from_raw_os_error(status as i32))
        }
    }

    /// A cold start can own its marker before it is ready to receive Shutdown.
    pub fn pause_for_setup(&self) -> Result<()> {
        self.set_maintenance(true)?;
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            self.stop_installed()?;
            if !self.starting()? {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_hosts_choose_one_launcher_and_handoff_to_the_engine() {
        assert!(Endpoint::local().unwrap().claim_launch().unwrap().is_none());
        let exe = std::env::temp_dir()
            .join(format!("xhim-concurrent-{}", std::process::id()))
            .join("xhim-engine.exe");
        let ep = Endpoint::installed(exe).unwrap();
        let barrier = std::sync::Barrier::new(12);
        let claims = std::thread::scope(|s| {
            let workers: Vec<_> = (0..12)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        ep.claim_launch().unwrap()
                    })
                })
                .collect();
            workers
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(claims.len(), 1);
        let instance = ep.claim_engine().unwrap().unwrap();
        drop(claims);
        assert!(ep.claim_launch().unwrap().is_none());
        assert!(ep.claim_engine().unwrap().is_none());
        drop(instance);
        assert!(ep.claim_launch().unwrap().is_some());
    }
}
