//! The login entry, TSF hosts and MSI share the same user/session as the pipe.
use super::*;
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
        let security = UserSecurity::new(&self.sid)?;
        unsafe {
            // A concurrent creator may already hold this marker. We never need
            // to modify it or ask for full access to an existing mutex.
            let raw = CreateMutexExW(&security.0, name.as_ptr(), 0, SYNCHRONIZATION_SYNCHRONIZE);
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            let handle = owned(raw)?;
            Ok((!existed).then_some(handle))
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
        // Only the engine executable waits here. The winner may still be loading
        // its model. An occupied name alone cannot establish a healthy duplicate.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let guard = self.claim("engine")?;
            if self.maintenance()? {
                return Ok(None);
            }
            if guard.is_some() {
                return Ok(guard);
            }
            match self.connect() {
                Ok(_) => return Ok(None),
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::TimedOut) => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= deadline {
                return Err(Error::new(
                    ErrorKind::AlreadyExists,
                    "行鹤后台启动标记已被占用，未能连接到行鹤后台",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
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
        let until = Instant::now() + SETUP_TIMEOUT;
        loop {
            self.stop_until(until)?;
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

    fn check_user_acl(ep: &Endpoint, handle: &OwnedHandle, access: u32) -> Result<()> {
        unsafe {
            let mut descriptor = [0usize; 64];
            let sd = descriptor.as_mut_ptr().cast();
            let mut size = 0;
            check(GetKernelObjectSecurity(
                handle.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                sd,
                size_of_val(&descriptor) as u32,
                &mut size,
            ))?;
            let (mut control, mut revision) = (0, 0);
            check(GetSecurityDescriptorControl(
                sd,
                &mut control,
                &mut revision,
            ))?;
            assert_ne!(control & SE_DACL_PROTECTED, 0);
            let (mut present, mut acl, mut defaulted) = (0, null_mut(), 0);
            check(GetSecurityDescriptorDacl(
                sd,
                &mut present,
                &mut acl,
                &mut defaulted,
            ))?;
            assert!(present != 0 && !acl.is_null());
            assert_eq!((*acl).AceCount, 1);
            let mut entry = null_mut();
            check(GetAce(acl, 0, &mut entry))?;
            let ace = entry.cast::<ACCESS_ALLOWED_ACE>();
            assert_eq!((*ace).Header.AceType, 0); // ACCESS_ALLOWED_ACE_TYPE
            assert_eq!((*ace).Mask, access);
            let mut sid = null_mut();
            check(ConvertStringSidToSidW(
                wide(ep.sid.clone()).as_ptr(),
                &mut sid,
            ))?;
            let matches = EqualSid(sid, (&raw mut (*ace).SidStart).cast());
            LocalFree(sid);
            assert_ne!(matches, 0);
        }
        Ok(())
    }

    #[test]
    fn only_the_endpoint_user_is_granted_access_to_pipe_and_markers() -> Result<()> {
        let ep = Endpoint::local()?;
        let pipe = ep.bind(true)?;
        check_user_acl(&ep, &pipe.handle, FILE_ALL_ACCESS)?;
        for role in ["launch", "engine"] {
            let _marker = ep.claim(role)?.unwrap();
            let reader = owned(unsafe { OpenMutexW(READ_CONTROL, 0, ep.marker(role).as_ptr()) })?;
            check_user_acl(&ep, &reader, MUTEX_ALL_ACCESS)?;
        }
        Ok(())
    }

    #[test]
    fn identical_folder_names_do_not_share_a_pipe_marker_or_setup_key() -> Result<()> {
        let root = std::env::temp_dir().join(format!("xhim-path-{}", std::process::id()));
        let first = Endpoint::installed(root.join(r"first\XHIM\xhim-engine.exe"))?;
        let same = Endpoint::installed(root.join(r"FIRST/xhim/XHIM-engine.exe"))?;
        let second = Endpoint::installed(root.join(r"second\XHIM\xhim-engine.exe"))?;
        assert_eq!(first.name, same.name);
        assert_ne!(first.name, second.name);
        assert_ne!(first.setup_key(), second.setup_key());
        let _a = Listener::bind(first.clone())?;
        let _b = Listener::bind(second.clone())?;
        for role in ["engine", "launch"] {
            let _guard = first.claim(role)?.unwrap();
            assert!(same.claim(role)?.is_none());
            assert!(second.claim(role)?.is_some());
        }
        Ok(())
    }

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
        // This process is not the expected engine executable.
        let _listener = Listener::bind(ep.clone()).unwrap();
        assert_eq!(
            ep.claim_engine().unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        drop(instance);
        assert!(ep.claim_launch().unwrap().is_some());
    }
}
