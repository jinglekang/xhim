use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

fn text(hwnd: HWND) -> String {
    let mut buffer = [0; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn exercise() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("user.tsv");
    let (tx, changes) = mpsc::channel();
    let service = LocalService::new(
        crate::tests::ENGINE.clone(),
        dir.path().to_owned(),
        move |saved| {
            tx.send(saved).unwrap();
        },
    );
    let profile = Profile::start(service)?;
    let frame = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            600,
            400,
            None,
            None,
            None,
            None,
        )?
    };
    let window = Editor::new(frame)?;
    let pump = profile.pump()?;
    let edit = window.hwnd;
    // Keep the frame hidden. No global hooks, SendInput or foreground activation.
    unsafe {
        let _ = SetFocus(Some(edit));
        SetKeyboardState(&[0; 256])?;
    }
    let drain = || -> Result<()> {
        unsafe {
            let mut msg = MSG::default();
            let mut ok = BOOL::default();
            loop {
                pump.PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut ok)?;
                if !ok.as_bool() {
                    return Ok(());
                }
                window.dispatch(&profile, &msg)?;
            }
        }
    };
    let tap = |key: VIRTUAL_KEY| -> Result<()> {
        unsafe {
            let wp = WPARAM(key.0 as usize);
            let scan = MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC) as isize;
            let lp = LPARAM(1 | (scan << 16));
            PostMessageW(Some(edit), WM_KEYDOWN, wp, lp)?;
            PostMessageW(Some(edit), WM_KEYUP, wp, LPARAM(lp.0 | 0xc000_0000))?;
        }
        drain()
    };
    let type_keys = |s: &str| -> Result<()> {
        for key in s.to_ascii_uppercase().bytes() {
            tap(VIRTUAL_KEY(key.into()))?;
        }
        Ok(())
    };
    drain()?;
    type_keys("ciku")?;
    tap(VK_SPACE)?;
    assert_eq!(text(edit), "词库");
    unsafe {
        SetWindowTextW(edit, w!(""))?;
    }
    type_keys("xkhe")?;
    tap(VK_3)?;
    assert_eq!(text(edit), "行he");
    tap(VK_BACK)?;
    assert_eq!(text(edit), "xk'he");
    tap(VK_3)?;
    tap(VK_ESCAPE)?;
    assert_eq!(text(edit), "");
    assert!(changes.try_recv().is_err());
    assert!(!file.exists());
    type_keys("xkhe")?;
    tap(VK_3)?;
    tap(VK_5)?;
    assert_eq!(text(edit), "行鹤");
    assert_eq!(changes.try_recv(), Ok(true));
    let saved = xhim_core::words::Dictionary::load(&file).unwrap();
    assert!(saved.is_learned("xkhe"));
    assert_eq!(saved.entries["xkhe"], "行鹤");
    type_keys("xkhe")?;
    assert!(text(edit).ends_with("xk'he"));
    tap(VK_SPACE)?;
    assert_eq!(text(edit), "行鹤行鹤");
    assert!(changes.try_recv().is_err());
    unsafe {
        SetWindowTextW(edit, w!(""))?;
    }
    type_keys("uurufa")?;
    assert_eq!(text(edit), "uu'ru'fa");
    tap(VK_SPACE)?;
    assert_eq!(text(edit), "输入法");
    tap(VK_OEM_COMMA)?;
    assert_eq!(text(edit), "输入法，");
    type_keys("ysgittijn")?;
    assert_eq!(text(edit), "输入法，ys'git'ti'jn");
    tap(VK_ESCAPE)?;
    assert_eq!(text(edit), "输入法，");
    type_keys("uurufa")?;
    tap(VK_RETURN)?;
    assert_eq!(text(edit), "输入法，uurufa");
    tap(VK_SHIFT)?;
    assert!(!profile.chinese());
    tap(VK_A)?;
    tap(VK_OEM_COMMA)?;
    assert_eq!(text(edit), "输入法，uurufaa,");
    tap(VK_SHIFT)?;
    assert!(profile.chinese());
    // SetKeyboardState affects only this test thread's message queue.
    let mut keys = [0; 256];
    keys[VK_CONTROL.0 as usize] = 0x80;
    unsafe {
        SetKeyboardState(&keys)?;
    }
    tap(VK_SPACE)?;
    assert!(!profile.chinese());
    tap(VK_SPACE)?;
    unsafe {
        SetKeyboardState(&[0; 256])?;
    }
    assert!(profile.chinese());
    assert_eq!(text(edit), "输入法，uurufaa,");
    unsafe {
        let _ = SetFocus(None);
        let _ = SetFocus(Some(edit));
    }
    drain()?;
    type_keys("uurufa")?;
    assert!(text(edit).ends_with("uu'ru'fa"));
    tap(VK_1)?;
    assert!(text(edit).ends_with("输入法"));
    // Dictionary changes take effect on the next composition only.
    std::fs::write(&file, "xkhe\t行鹤\n").unwrap();
    type_keys("xkhe")?;
    std::fs::write(&file, "xkhe\t行鹤输入法\n").unwrap();
    tap(VK_SPACE)?;
    assert!(text(edit).ends_with("行鹤"));
    type_keys("xkhe")?;
    tap(VK_SPACE)?;
    assert!(text(edit).ends_with("行鹤输入法"));
    std::fs::remove_file(&file).unwrap();
    type_keys("xkhe")?;
    tap(VK_SPACE)?;
    assert!(!text(edit).ends_with("行鹤输入法"));
    drop(window);
    unsafe {
        DestroyWindow(frame)?;
    }
    Ok(())
}

#[test]
fn local_profile_routes_rich_edit_keys() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = exercise();
        CoUninitialize();
        result
    }
}
