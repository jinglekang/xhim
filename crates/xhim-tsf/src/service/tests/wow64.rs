//! Drive a 32-bit TSF client against the packaged 64-bit engine on a private desktop.
use super::*;
use std::{
    fs,
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};
use windows::{
    Win32::{Storage::FileSystem::GetBinaryTypeW, UI::Input::KeyboardAndMouse::*},
    core::HSTRING,
};
use xhim_ipc::SettingAction;

struct EngineProcess(Child);
impl Drop for EngineProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "requires XHIM_TEST_ENGINE_X64 from the Windows package build"]
fn wow64_input() -> Result<()> {
    on_desktop("wow64", exercise)
}

fn exercise() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("xhim-engine.exe");
    fs::copy(std::env::var_os("XHIM_TEST_ENGINE_X64").unwrap(), &exe).unwrap();
    let mut kind = 0;
    unsafe { GetBinaryTypeW(&HSTRING::from(exe.as_path()), &mut kind)? };
    assert_eq!(kind, 6); // SCS_64BIT_BINARY
    let model = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model");
    fs::create_dir(root.join("model")).unwrap();
    for name in ["lm.int8.safetensors", "lexicon.json", "rank.json"] {
        fs::copy(model.join(name), root.join("model").join(name)).unwrap();
    }
    let endpoint = Endpoint::installed(exe.clone()).unwrap();
    let mut child = EngineProcess(Command::new(exe).env("LOCALAPPDATA", root).spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(mut pipe) = endpoint.connect() {
            assert_eq!(
                pipe.settings(SettingAction::PageSize(10))
                    .unwrap()
                    .page_size(),
                10
            );
            break;
        }
        assert!(child.0.try_wait().unwrap().is_none());
        assert!(Instant::now() < deadline, "64-bit engine unavailable");
        std::thread::sleep(Duration::from_millis(10));
    }

    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let result = type_chinese(&endpoint);
    unsafe { CoUninitialize() };
    endpoint.stop_installed().unwrap();
    assert!(child.0.wait().unwrap().success());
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
