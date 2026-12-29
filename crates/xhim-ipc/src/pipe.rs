use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    io::{self, Error, ErrorKind, Result},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{IO::*, Pipes::*, RemoteDesktop::ProcessIdToSessionId, Threading::*},
    UI::WindowsAndMessaging::*,
};

mod startup;

const LIMIT: u32 = 32 * 1024;
const TIMEOUT: u32 = 100;
// One budget for pending startup, composition shutdown and the final SQLite flush.
const SETUP_TIMEOUT: Duration = Duration::from_secs(10);

fn check(ok: i32) -> Result<()> {
    if ok != 0 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

fn owned(handle: HANDLE) -> Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn event() -> Result<OwnedHandle> {
    owned(unsafe { CreateEventW(null(), 1, 0, null()) })
}

fn user(process: HANDLE) -> Result<String> {
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = owned(token)?;
        let mut buf = [0usize; 32];
        let mut size = 0;
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &mut size,
        ))?;
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = null_mut();
        check(ConvertSidToStringSidW(sid, &mut text))?;
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(result)
    }
}

// Keep the descriptor alive for the whole kernel object creation call.
struct UserSecurity(SECURITY_ATTRIBUTES);

impl UserSecurity {
    fn new(sid: &str) -> Result<Self> {
        let acl = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect::<Vec<_>>();
        let mut security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut security.lpSecurityDescriptor,
                null_mut(),
            ))?;
        }
        Ok(Self(security))
    }
}

impl Drop for UserSecurity {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0.lpSecurityDescriptor);
        }
    }
}

#[derive(Clone)]
pub struct Endpoint {
    name: Vec<u16>,
    id: String,
    sid: String,
    session: u32,
    executable: Option<PathBuf>,
}

impl Endpoint {
    pub fn installed(executable: PathBuf) -> Result<Self> {
        // Setup also needs the endpoint before the files exist. Hash the absolute
        // Windows path with the same case folding used by verify(), without I/O.
        if !executable.is_absolute() || executable.file_name().is_none() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let executable: PathBuf = executable.components().collect();
        let bytes: Vec<_> = executable
            .as_os_str()
            .to_ascii_lowercase()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect();
        let id = format!("{:x}", Sha256::digest(bytes));
        Self::new(id, Some(executable))
    }

    pub fn local() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self::new(
            format!(
                "local-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ),
            None,
        )
    }

    fn new(id: String, executable: Option<PathBuf>) -> Result<Self> {
        let sid = user(unsafe { GetCurrentProcess() })?;
        let mut session = 0;
        check(unsafe { ProcessIdToSessionId(std::process::id(), &mut session) })?;
        let id = format!("xhim-{session}-{sid}-{id}");
        let name = format!(r"\\.\pipe\{id}")
            .encode_utf16()
            .chain([0])
            .collect();
        Ok(Self {
            name,
            id,
            sid,
            session,
            executable,
        })
    }

    // Never send keys or context to an arbitrary process that claimed the pipe name.
    fn verify(&self, pipe: HANDLE, access: PROCESS_ACCESS_RIGHTS) -> Result<Option<OwnedHandle>> {
        unsafe {
            let mut pid = 0;
            let mut session = 0;
            check(GetNamedPipeServerProcessId(pipe, &mut pid))?;
            check(GetNamedPipeServerSessionId(pipe, &mut session))?;
            if session != self.session {
                return Err(ErrorKind::PermissionDenied.into());
            }
            if let Some(path) = &self.executable {
                let process = owned(OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | access,
                    0,
                    pid,
                ))?;
                let mut buf = vec![0; 32768];
                let mut len = buf.len() as u32;
                check(QueryFullProcessImageNameW(
                    process.as_raw_handle(),
                    0,
                    buf.as_mut_ptr(),
                    &mut len,
                ))?;
                let image = OsString::from_wide(&buf[..len as usize]);
                if !image.eq_ignore_ascii_case(path.as_os_str())
                    || user(process.as_raw_handle())? != self.sid
                {
                    return Err(ErrorKind::PermissionDenied.into());
                }
                return Ok(Some(process));
            } else if pid != std::process::id() {
                return Err(ErrorKind::PermissionDenied.into());
            }
        }
        Ok(None)
    }

    pub fn is_installed(&self) -> bool {
        self.executable.is_some()
    }

    /// Only the installed engine that owns this user's verified pipe may be stopped.
    /// Never search for processes by executable name or target a local editor.
    pub fn stop_installed(&self) -> Result<()> {
        self.stop_until(Instant::now() + SETUP_TIMEOUT)
    }

    fn stop_until(&self, deadline: Instant) -> Result<()> {
        if self.executable.as_deref().and_then(|p| p.file_name())
            != Some("xhim-engine.exe".as_ref())
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        let pipe = match self.open_pipe() {
            Ok(pipe) => pipe,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let process = self
            .verify(pipe.as_raw_handle(), PROCESS_SYNCHRONIZE)?
            .ok_or(ErrorKind::PermissionDenied)?;
        // Keep the client open until the server has consumed the first message.
        let mut control = Connection::new(pipe)?;
        control.send(&crate::Request::Shutdown)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        match unsafe { WaitForSingleObject(process.as_raw_handle(), remaining.as_millis() as u32) }
        {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(ErrorKind::TimedOut.into()),
            _ => Err(Error::last_os_error()),
        }
    }

    fn open_pipe(&self) -> Result<OwnedHandle> {
        unsafe {
            let open = || {
                owned(CreateFileW(
                    self.name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                ))
            };
            match open() {
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    check(WaitNamedPipeW(self.name.as_ptr(), 20))?;
                    open()
                }
                result => result,
            }
        }
    }

    pub fn connect(&self) -> Result<Connection> {
        let pipe = self.open_pipe()?;
        self.verify(pipe.as_raw_handle(), 0)?;
        unsafe {
            check(SetNamedPipeHandleState(
                pipe.as_raw_handle(),
                &PIPE_READMODE_MESSAGE,
                null(),
                null(),
            ))?;
            Connection::new(pipe)
        }
    }

    fn bind(&self, first: bool) -> Result<Connection> {
        let security = UserSecurity::new(&self.sid)?;
        unsafe {
            let flags = PIPE_ACCESS_DUPLEX
                | FILE_FLAG_OVERLAPPED
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                };
            let handle = owned(CreateNamedPipeW(
                self.name.as_ptr(),
                flags,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                LIMIT,
                LIMIT,
                0,
                &security.0,
            ))?;
            Connection::new(handle)
        }
    }
}

#[derive(Clone)]
pub struct Stop(Arc<OwnedHandle>);

impl Stop {
    pub fn signal(&self) {
        unsafe {
            SetEvent(self.0.as_raw_handle());
        }
    }
}

pub struct Listener {
    endpoint: Endpoint,
    next: Connection,
    stop: Stop,
}

impl Listener {
    pub fn bind(endpoint: Endpoint) -> Result<(Self, Stop)> {
        let stop = Stop(Arc::new(event()?));
        let next = endpoint.bind(true)?;
        Ok((
            Self {
                endpoint,
                next,
                stop: stop.clone(),
            },
            stop,
        ))
    }

    pub fn accept(&mut self) -> Result<Connection> {
        loop {
            let pipe = &self.next;
            let raw = pipe.handle.as_raw_handle();
            let mut op = pipe.operation();
            unsafe {
                if ConnectNamedPipe(raw, &mut op) == 0 {
                    match GetLastError() {
                        ERROR_PIPE_CONNECTED => (),
                        ERROR_NO_DATA => {
                            let next = self.endpoint.bind(false)?;
                            self.next = next;
                            continue;
                        }
                        ERROR_IO_PENDING => {
                            pipe.wait(&op, Some(&self.stop), false)?;
                        }
                        _ => return Err(Error::last_os_error()),
                    }
                }
                let next = self.endpoint.bind(false)?;
                let connected = std::mem::replace(&mut self.next, next);
                let mut session = 0;
                let mut pid = 0;
                if GetNamedPipeClientSessionId(raw, &mut session) != 0
                    && session == self.endpoint.session
                    && (self.endpoint.executable.is_some()
                        || GetNamedPipeClientProcessId(raw, &mut pid) != 0
                            && pid == std::process::id())
                {
                    return Ok(connected);
                }
            }
        }
    }
}

pub struct Connection {
    handle: OwnedHandle,
    ready: OwnedHandle,
}

impl Connection {
    fn new(handle: OwnedHandle) -> Result<Self> {
        Ok(Self {
            handle,
            ready: event()?,
        })
    }

    /// Send a single menu request on a fresh control connection.
    pub fn settings(&mut self, action: crate::SettingAction) -> Result<crate::Settings> {
        self.send(&crate::Request::Settings(action))?;
        let result: std::result::Result<crate::Settings, ()> = self.receive(None)?;
        let settings = result.map_err(|_| Error::other("行鹤设置不可用"))?;
        if !(1..=crate::MAX_PAGE_SIZE).contains(&settings.page_size()) {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(settings)
    }

    pub fn client_pid(&self) -> Result<u32> {
        let mut pid = 0;
        check(unsafe { GetNamedPipeClientProcessId(self.handle.as_raw_handle(), &mut pid) })?;
        Ok(pid)
    }

    fn operation(&self) -> OVERLAPPED {
        OVERLAPPED {
            hEvent: self.ready.as_raw_handle(),
            ..Default::default()
        }
    }

    // The engine worker owns its popup and pumps messages between requests.
    // The client never pumps host messages or waits indefinitely for a reply.
    fn wait(&self, op: &OVERLAPPED, stop: Option<&Stop>, pump: bool) -> Result<u32> {
        let pipe = self.handle.as_raw_handle();
        let mut transferred = 0;
        unsafe {
            let failure = if let Some(stop) = stop {
                let events = [op.hEvent, stop.0.as_raw_handle()];
                loop {
                    let result = if pump {
                        MsgWaitForMultipleObjectsEx(
                            2,
                            events.as_ptr(),
                            INFINITE,
                            QS_ALLINPUT,
                            MWMO_INPUTAVAILABLE,
                        )
                    } else {
                        WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE)
                    };
                    if result == WAIT_OBJECT_0 {
                        check(GetOverlappedResult(pipe, op, &mut transferred, 0))?;
                        return Ok(transferred);
                    }
                    if result == WAIT_OBJECT_0 + 1 {
                        break Error::from(ErrorKind::Interrupted);
                    }
                    if result != WAIT_OBJECT_0 + 2 {
                        break Error::last_os_error();
                    }
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            } else if GetOverlappedResultEx(pipe, op, &mut transferred, TIMEOUT, 0) != 0 {
                return Ok(transferred);
            } else {
                Error::last_os_error()
            };
            // Keep the buffers and OVERLAPPED alive until cancellation completes.
            CancelIoEx(pipe, op);
            GetOverlappedResult(pipe, op, &mut transferred, 1);
            Err(failure)
        }
    }

    pub fn send(&mut self, message: &impl Serialize) -> Result<()> {
        let bytes = serde_json::to_vec(message)?;
        if bytes.len() > LIMIT as usize {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut op = self.operation();
        let mut n = 0;
        unsafe {
            if WriteFile(
                self.handle.as_raw_handle(),
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut n,
                &mut op,
            ) == 0
            {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(Error::last_os_error());
                }
                n = self.wait(&op, None, false)?;
            }
        }
        if n as usize == bytes.len() {
            Ok(())
        } else {
            Err(ErrorKind::WriteZero.into())
        }
    }

    pub fn receive<T: DeserializeOwned>(&mut self, stop: Option<&Stop>) -> Result<T> {
        let mut buf = vec![0; LIMIT as usize];
        let mut op = self.operation();
        let mut n = 0;
        unsafe {
            if ReadFile(
                self.handle.as_raw_handle(),
                buf.as_mut_ptr(),
                LIMIT,
                &mut n,
                &mut op,
            ) == 0
            {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(Error::last_os_error());
                }
                n = self.wait(&op, stop, stop.is_some())?;
            }
        }
        serde_json::from_slice(&buf[..n as usize]).map_err(io::Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unresponsive_peer_times_out_and_the_next_connection_works() {
        let endpoint = Endpoint::local().unwrap();
        let (mut listener, _stop) = Listener::bind(endpoint.clone()).unwrap();
        let mut client = endpoint.connect().unwrap();
        let _stalled = listener.accept().unwrap();
        let error = client.receive::<String>(None).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(WAIT_TIMEOUT as i32));
        drop(client);
        let mut client = endpoint.connect().unwrap();
        let mut server = listener.accept().unwrap();
        server.send(&42).unwrap();
        assert_eq!(client.receive::<usize>(None).unwrap(), 42);
        assert_eq!(
            client.send(&"x".repeat(LIMIT as usize)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn a_different_executable_cannot_receive_the_composition() {
        let exe = std::env::current_exe()
            .unwrap()
            .with_file_name("xhim-engine.exe");
        let endpoint = Endpoint::installed(exe).unwrap();
        {
            let _listener = Listener::bind(endpoint.clone()).unwrap();
            assert!(
                matches!(endpoint.connect(), Err(e) if e.kind() == ErrorKind::PermissionDenied)
            );
        }
        let _listener = Listener::bind(endpoint.clone()).unwrap();
        assert_eq!(
            endpoint.stop_installed().unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn setup_cannot_stop_the_local_editor_and_tolerates_an_absent_engine() {
        let local = Endpoint::local().unwrap();
        let _listener = Listener::bind(local.clone()).unwrap();
        assert_eq!(
            local.stop_installed().unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
        let isolated = std::env::temp_dir()
            .join(format!("xhim-absent-{}", std::process::id()))
            .join("xhim-engine.exe");
        Endpoint::installed(isolated)
            .unwrap()
            .stop_installed()
            .unwrap();
    }
}
