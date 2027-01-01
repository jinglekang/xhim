//! Drive a 32-bit TSF client against the packaged 64-bit engine on a private desktop.
use super::*;
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::Win32::{
    Storage::FileSystem::GetBinaryTypeW, System::Threading::*, UI::Input::KeyboardAndMouse::*,
};
use xhim_ipc::SettingAction;

pub(super) struct Engine<'a> {
    root: tempfile::TempDir,
    desktop: &'a HSTRING,
    exe: HSTRING,
    pub(super) endpoint: Endpoint,
}

impl<'a> Engine<'a> {
    pub(super) fn new(desktop: &'a HSTRING) -> Result<Self> {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("xhim-engine.exe");
        let source = std::env::var_os("XHIM_TEST_ENGINE_X64")
            .expect("set XHIM_TEST_ENGINE_X64 to the built 64-bit xhim-engine.exe");
        fs::copy(source, &exe).unwrap();
        let endpoint = Endpoint::installed(exe.clone()).unwrap();
        let exe = HSTRING::from(exe.as_path());
        let mut kind = 0;
        unsafe { GetBinaryTypeW(&exe, &mut kind)? };
        assert_eq!(kind, 6); // SCS_64BIT_BINARY
        let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model");
        let dest = root.path().join("model");
        fs::create_dir(&dest).unwrap();
        for name in ["lm.int8.safetensors", "lexicon.bin", "rank.json"] {
            fs::copy(model.join(name), dest.join(name)).unwrap();
        }
        Ok(Self {
            root,
            desktop,
            exe,
            endpoint,
        })
    }

    pub(super) fn preferences(&self) -> PathBuf {
        self.root.path().join("xhim")
    }

    pub(super) fn start(&self) -> Result<EngineProcess<'_>> {
        // Explicitly put the popup on the client's private desktop, including
        // after a restart. The child gets a fresh settings and dictionary root.
        let mut name = self.desktop.to_vec();
        name.push(0);
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        let mut env = "LOCALAPPDATA=".encode_utf16().collect::<Vec<_>>();
        env.extend(self.root.path().as_os_str().encode_wide());
        env.extend("\0SystemRoot=".encode_utf16());
        env.extend(std::env::var_os("SystemRoot").unwrap().encode_wide());
        env.extend([0, 0]);
        let mut process = PROCESS_INFORMATION::default();
        unsafe {
            CreateProcessW(
                &self.exe,
                None,
                None,
                None,
                false,
                CREATE_UNICODE_ENVIRONMENT,
                Some(env.as_ptr().cast()),
                &HSTRING::from(self.root.path()),
                &info,
                &mut process,
            )?;
            let child = EngineProcess {
                handle: process.hProcess,
                endpoint: &self.endpoint,
            };
            CloseHandle(process.hThread)?;
            let deadline = Instant::now() + Duration::from_secs(15);
            while self.endpoint.connect().is_err() {
                assert_eq!(
                    WaitForSingleObject(child.handle, 10),
                    WAIT_TIMEOUT,
                    "64-bit engine exited"
                );
                assert!(Instant::now() < deadline, "64-bit engine unavailable");
            }
            Ok(child)
        }
    }
}

pub(super) struct EngineProcess<'a> {
    handle: HANDLE,
    endpoint: &'a Endpoint,
}

impl Drop for EngineProcess<'_> {
    fn drop(&mut self) {
        let stopped = self.endpoint.stop_installed();
        unsafe {
            let mut code = 1;
            if WaitForSingleObject(self.handle, 3000) == WAIT_OBJECT_0 {
                let _ = GetExitCodeProcess(self.handle, &mut code);
            } else {
                // Only our own child may be left behind by a failed test.
                let _ = TerminateProcess(self.handle, 1);
                let _ = WaitForSingleObject(self.handle, 3000);
            }
            let _ = CloseHandle(self.handle);
            if !std::thread::panicking() {
                stopped.unwrap();
                assert_eq!(code, 0);
            }
        }
    }
}

#[test]
#[ignore = "requires XHIM_TEST_ENGINE_X64 from the Windows package build"]
fn wow64_input() -> Result<()> {
    on_desktop("wow64", exercise)
}

fn exercise(desktop: &HSTRING) -> Result<()> {
    let engine = Engine::new(desktop)?;
    let _child = engine.start()?;
    assert_eq!(
        engine
            .endpoint
            .connect()
            .unwrap()
            .settings(SettingAction::PageSize(10))
            .unwrap()
            .page_size(),
        10
    );
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = type_chinese(&engine.endpoint);
    unsafe { CoUninitialize() };
    result
}

fn type_chinese(endpoint: &Endpoint) -> Result<()> {
    // Resolve both trusted installation directories from inside WOW64.
    let root = crate::install_dir()?;
    assert_ne!(root, crate::install_dir_x86()?);
    assert_eq!(
        root,
        Path::new(&std::env::var_os("ProgramW6432").unwrap()).join("XHIM")
    );
    unsafe {
        let mgr: ITfThreadMgr = CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)?;
        let mut tid = 0;
        mgr.cast::<ITfThreadMgrEx>()?.ActivateEx(
            &mut tid,
            TF_TMAE_NOACTIVATETIP | TF_TMAE_NOACTIVATEKEYBOARDLAYOUT,
        )?;
        let (data, doc, ctx) = test_document(&mgr, tid)?;
        let session = LocalService::new(endpoint.clone()).bind(&mgr, tid)?;
        let events = session.events();
        SetKeyboardState(&[0; 256])?;
        let press = |key: VIRTUAL_KEY| -> Result<()> {
            let wp = WPARAM(key.0.into());
            assert!(events.OnTestKeyDown(&ctx, wp, LPARAM(1))?.as_bool());
            assert!(events.OnKeyDown(&ctx, wp, LPARAM(1))?.as_bool());
            Ok(())
        };
        for key in [VK_N, VK_I, VK_H, VK_C] {
            press(key)?;
        }
        assert_eq!(data.text(), "ni'hc");
        press(VK_SPACE)?;
        assert_eq!(data.text(), "你好");
        press(VK_U)?;
        press(VK_I)?;
        let list = session.state.list.borrow().clone().ok_or(E_FAIL)?;
        let tenth = list
            .cast::<ITfCandidateListUIElement>()?
            .GetString(9)?
            .to_string();
        press(VK_0)?;
        assert_eq!(data.text(), format!("你好{tenth}"));
        drop(session);
        mgr.SetFocus(None)?;
        doc.Pop(TF_POPF_ALL)?;
        mgr.Deactivate()
    }
}
