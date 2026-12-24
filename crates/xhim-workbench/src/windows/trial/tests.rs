use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

fn text(hwnd: HWND) -> String {
    let mut buffer = [0; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn exercise() -> Result<()> {
    let profile = Profile::start(LocalService::new(crate::tests::ENGINE.clone()))?;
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
