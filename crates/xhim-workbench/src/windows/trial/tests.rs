use super::*;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::TextServices::{ITfCandidateListUIElement, ITfUIElementMgr};
use windows::core::{HSTRING, Interface};
use xhim_engine::input::Settings;

fn text(hwnd: HWND) -> String {
    let mut buffer = [0; 256];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

// Both selections may move to another page as the model changes.
fn spelling_positions(code: &str, first: &str, last: &str) -> (usize, usize) {
    use xhim_core::{Choice, Preedit, Session};
    let engine = &crate::tests::ENGINE;
    let mut edit = Preedit::default();
    let mut session = Session::default();
    assert!(edit.replace(0..0, code));
    let result = session.compose_edit(engine, &edit, "", Settings::default().correct());
    let (i, prefix) = engine
        .choices(&edit, &result)
        .into_iter()
        .enumerate()
        .find_map(|(i, row)| match row.target {
            Choice::Prefix(p) if p.text == first => Some((i, p)),
            _ => None,
        })
        .expect("missing prefix");
    assert!(edit.lock_prefix(&result, &prefix));
    let rest = session.compose_edit(engine, &edit, "", Settings::default().correct());
    let j = engine
        .choices(&edit, &rest)
        .iter()
        .position(|row| matches!(row.target, Choice::Whole(k) if rest.items[k].text == last))
        .expect("missing suffix");
    (i, j)
}

fn exercise(frame: HWND) -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let personal = xhim_core::words::Personal::open(dir.path()).unwrap();
    let (tx, changes) = mpsc::channel();
    let server = Server::local(
        crate::tests::ENGINE.clone(),
        Some(personal.clone()),
        Some(dir.path()),
        move |saved| {
            tx.send(saved).unwrap();
        },
    )
    .unwrap();
    let session = Session::start(LocalService::new(server.endpoint()))?;
    let window = Editor::new(frame)?;
    let pump = session.pump()?;
    let edit = window.hwnd;
    unsafe {
        SetWindowPos(
            edit,
            None,
            0,
            0,
            600,
            400,
            SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER,
        )?;
        PostMessageW(Some(edit), FOCUS, WPARAM(0), LPARAM(0))?;
    }
    let ctrl = std::cell::Cell::new(false);
    let drain = || -> Result<()> {
        unsafe {
            let mut msg = MSG::default();
            let mut ok = BOOL::default();
            loop {
                pump.PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut ok)?;
                if !ok.as_bool() {
                    return Ok(());
                }
                // Windows refreshes modifier state on focus changes. Apply
                // the simulated state when the test key is actually delivered.
                if matches!(msg.message, WM_KEYDOWN | WM_KEYUP) {
                    let mut keys = [0; 256];
                    if ctrl.get() {
                        keys[VK_CONTROL.0 as usize] = 0x80;
                    }
                    SetKeyboardState(&keys)?;
                }
                window.dispatch(&session, &msg)?;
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
    // The first TSF activation may still terminate a composition after
    // RichEdit reports focus. Let pending activation messages settle first.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        drain()?;
        match unsafe { MsgWaitForMultipleObjectsEx(None, 20, QS_ALLINPUT, MWMO_INPUTAVAILABLE) } {
            WAIT_TIMEOUT => break,
            WAIT_FAILED => return Err(Error::from_thread()),
            _ => assert!(std::time::Instant::now() < deadline, "editor not idle"),
        }
    }
    assert_eq!(unsafe { GetFocus() }, edit);
    let candidate_popup = |keys: &str, preedit: &str| -> Result<(HWND, RECT)> {
        type_keys(keys)?;
        // An earlier keystroke may already have shown the panel. Wait for it to
        // reach the final caret before clicking, or the revision guard rejects it.
        assert_eq!(text(edit), preedit);
        let mut caret = POINT::default();
        unsafe {
            GetCaretPos(&mut caret)?;
            ClientToScreen(edit, &mut caret).ok()?;
        }
        let mut bounds = RECT::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let popup = loop {
            if let Ok(hwnd) = unsafe { FindWindowW(None, w!("行鹤候选")) }
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
                && unsafe { GetWindowRect(hwnd, &mut bounds) }.is_ok()
                && bounds.left.abs_diff(caret.x) <= 2
            {
                break hwnd;
            }
            assert!(
                std::time::Instant::now() < until,
                "popup {bounds:?} did not reach {caret:?}"
            );
            drain()?;
            thread::sleep(std::time::Duration::from_millis(1));
        };
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(popup, Some(&mut pid));
            assert_eq!(pid, std::process::id());
        }
        Ok((popup, bounds))
    };
    let click = |popup: HWND, x: i32, y: i32, down: u32, up: u32| -> Result<()> {
        let point = LPARAM(((y as isize) << 16) | x as isize);
        unsafe {
            PostMessageW(Some(popup), down, WPARAM(0), point)?;
            PostMessageW(Some(popup), up, WPARAM(0), point)
        }
    };
    let ui: ITfUIElementMgr = pump.cast()?;
    let candidates = || -> Result<ITfCandidateListUIElement> {
        unsafe {
            let mut active = [None];
            let mut count = 0;
            ui.EnumUIElements()?.Next(&mut active, &mut count)?;
            let list: ITfCandidateListUIElement = active[0].as_ref().ok_or(E_FAIL)?.cast()?;
            Ok(list)
        }
    };
    let first_candidate =
        || -> Result<String> { unsafe { Ok(candidates()?.GetString(0)?.to_string()) } };
    let position = |word: &str| -> Result<usize> {
        let list = candidates()?;
        unsafe {
            for i in 0..list.GetCount()? {
                if list.GetString(i)? == word {
                    return Ok(i as usize);
                }
            }
        }
        panic!("missing {word} in the TSF candidate list");
    };
    let click_candidate = |keys: &str, preedit: &str, first: bool, expected: &str| -> Result<()> {
        let (popup, bounds) = candidate_popup(keys, preedit)?;
        let row = position(expected)?;
        assert_eq!(row == 0, first);
        let size = Settings::default().page_size();
        assert!(row < size);
        let y = (bounds.bottom - bounds.top) * (row as i32 * 2 + 1) / (2 * size as i32);
        click(popup, 40, y, WM_LBUTTONDOWN, WM_LBUTTONUP)?;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while text(edit) != expected && std::time::Instant::now() < until {
            drain()?;
            thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(unsafe { GetFocus() }, edit);
        assert_eq!(text(edit), expected);
        unsafe {
            SetWindowTextW(edit, w!(""))?;
        }
        Ok(())
    };
    // Removing a pin refreshes both the TSF list and the current composition.
    // Only a subsequent explicit selection should reach the document.
    personal
        .save(&personal.words(), None, "ciku", "词酷")
        .unwrap();
    let (popup, bounds) = candidate_popup("ciku", "ci'ku")?;
    assert_eq!(first_candidate()?, "词酷");
    let y = (bounds.bottom - bounds.top) / 10;
    let width = bounds.right - bounds.left;
    click(popup, 40, y, WM_RBUTTONDOWN, WM_RBUTTONUP)?;
    click(popup, width * 4 / 5, y, WM_LBUTTONDOWN, WM_LBUTTONUP)?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while first_candidate()? != "词库" {
        assert!(std::time::Instant::now() < until, "stale TSF candidates");
        drain()?;
        thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(changes.try_recv(), Ok(true));
    assert!(personal.words().get("ciku").is_empty());
    assert!(unsafe { IsWindowVisible(popup) }.as_bool());
    assert_eq!(unsafe { GetFocus() }, edit);
    assert_eq!(text(edit), "ci'ku");
    tap(VK_SPACE)?;
    assert_eq!(text(edit), "词库");
    unsafe {
        SetWindowTextW(edit, w!(""))?;
    }
    click_candidate("ciku", "ci'ku", true, "词库")?;
    click_candidate("jijm", "ji'jm", false, "纪检")?;
    for attempt in 0..8 {
        type_keys("jijm")?;
        let index = position("纪检")?;
        assert!(index < Settings::default().page_size());
        tap(if index == 0 {
            VK_SPACE
        } else {
            VIRTUAL_KEY(VK_1.0 + index as u16)
        })?;
        assert_eq!(text(edit), "纪检");
        unsafe {
            SetWindowTextW(edit, w!(""))?;
        }
        if index == 0 {
            break;
        }
        assert!(attempt < 7, "纪检 never promoted");
    }
    assert!(changes.try_recv().is_err());
    assert!(personal.words().is_empty());
    type_keys("ciku")?;
    tap(VK_DOWN)?;
    assert_eq!(text(edit), "ci'ku");
    tap(VK_SPACE)?;
    assert_eq!(text(edit), "词ku");
    tap(VK_ESCAPE)?;
    assert_eq!(text(edit), "");
    let page_to = |index: usize| -> Result<VIRTUAL_KEY> {
        let size = Settings::default().page_size();
        for _ in 0..index / size {
            tap(VK_NEXT)?;
        }
        Ok(VIRTUAL_KEY(VK_0.0 + ((index % size + 1) % 10) as u16))
    };
    let (first, last) = spelling_positions("xkhe", "行", "鹤");
    type_keys("xkhe")?;
    tap(page_to(first)?)?;
    assert_eq!(text(edit), "行he");
    page_to(last)?;
    assert_eq!(text(edit), "行he");
    tap(VK_BACK)?;
    assert_eq!(text(edit), "xk'he");
    tap(page_to(first)?)?;
    assert_eq!(text(edit), "行he");
    page_to(last)?;
    tap(VK_ESCAPE)?;
    assert_eq!(text(edit), "");
    assert!(changes.try_recv().is_err());
    assert!(personal.words().is_empty());
    type_keys("xkhe")?;
    for choice in [first, last] {
        let key = page_to(choice)?;
        for _ in VK_1.0..key.0 {
            tap(VK_DOWN)?;
        }
        tap(VK_SPACE)?;
    }
    assert_eq!(text(edit), "行鹤");
    assert_eq!(changes.try_recv(), Ok(true));
    let saved = personal.words();
    assert!(saved.get("xkhe")[0].learned);
    assert_eq!(saved.get("xkhe")[0].text, "行鹤");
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
    assert!(!session.chinese());
    tap(VK_A)?;
    tap(VK_OEM_COMMA)?;
    assert_eq!(text(edit), "输入法，uurufaa,");
    tap(VK_SHIFT)?;
    assert!(session.chinese());
    ctrl.set(true);
    tap(VK_SPACE)?;
    assert!(!session.chinese());
    tap(VK_SPACE)?;
    ctrl.set(false);
    assert!(session.chinese());
    assert_eq!(text(edit), "输入法，uurufaa,");
    // A key queued while the tab was visible must not close the editor or
    // reach a different document after the parent takes focus.
    unsafe {
        let _ = SetFocus(Some(frame));
    }
    tap(VK_A)?;
    assert_eq!(text(edit), "输入法，uurufaa,");
    unsafe {
        PostMessageW(Some(edit), FOCUS, WPARAM(0), LPARAM(0))?;
    }
    drain()?;
    type_keys("uurufa")?;
    assert!(text(edit).ends_with("uu'ru'fa"));
    tap(VK_1)?;
    assert!(text(edit).ends_with("输入法"));
    // Dictionary changes take effect on the next composition only.
    assert_eq!(personal.words().get("xkhe")[0].text, "行鹤");
    type_keys("xkhe")?;
    personal
        .save(
            &personal.words(),
            Some(("xkhe", "行鹤")),
            "xkhe",
            "行鹤输入法",
        )
        .unwrap();
    tap(VK_SPACE)?;
    assert!(text(edit).ends_with("行鹤"));
    type_keys("xkhe")?;
    tap(VK_SPACE)?;
    assert!(text(edit).ends_with("行鹤输入法"));
    personal
        .remove(&personal.words(), "xkhe", "行鹤输入法")
        .unwrap();
    type_keys("xkhe")?;
    tap(VK_SPACE)?;
    assert!(!text(edit).ends_with("行鹤输入法"));

    // Seed the document outside the IME. Only RichEdit knows the text preceding
    // the selection, which may differ from both the last commit and the suffix.
    let particles: &[&str] = &["吗", "嘛"];
    for (before, selected, after, expected) in [
        ("好", "", "", particles),
        ("能配置shift上屏", "", "", &["吗"]),
        ("验证", "", "", &["码"]),
        ("验证", "", "好", &["码"]),
        ("好", "📝验证", "！", particles),
    ] {
        let document = HSTRING::from(format!("{before}{selected}{after}"));
        let start = before.encode_utf16().count();
        let end = start + selected.encode_utf16().count();
        unsafe {
            SetWindowTextW(edit, &document)?;
            SendMessageW(
                edit,
                EM_SETSEL,
                Some(WPARAM(start)),
                Some(LPARAM(end as isize)),
            );
        }
        drain()?;
        type_keys("ma")?;
        assert_eq!(text(edit), format!("{before}ma{after}"));
        let top = first_candidate()?;
        assert!(expected.contains(&top.as_str()), "{before} + ma: {top}");
        for word in expected {
            assert!(
                position(word)? < 5,
                "{before} + ma: {word} missing from the top five"
            );
        }
        tap(VK_SPACE)?;
        assert_eq!(text(edit), format!("{before}{top}{after}"));
    }
    Ok(())
}

#[test]
fn local_session_routes_keys_across_threads_and_focus_changes() -> Result<()> {
    // Even a hidden cross-thread child can take keyboard focus. Never switch
    // the interactive desktop. Both window threads use a private one.
    let name = HSTRING::from(format!("XHIM.Test.{}", std::process::id()));
    let access = DESKTOP_CREATEWINDOW.0
        | DESKTOP_CREATEMENU.0
        | DESKTOP_READOBJECTS.0
        | DESKTOP_WRITEOBJECTS.0;
    let desktop = unsafe { CreateDesktopW(&name, None, None, Default::default(), access, None)? };
    let handle = desktop.0 as isize;
    let result = thread::spawn(move || host_editor(handle)).join();
    unsafe {
        CloseDesktop(desktop)?;
    }
    result.unwrap()
}

fn host_editor(desktop: isize) -> Result<()> {
    // Match the workbench: the frame and its RichEdit child have separate
    // message loops. Pump the parent while Windows creates/destroys the child.
    unsafe {
        SetThreadDesktop(HDESK(desktop as _))?;
        let frame = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            0,
            0,
            600,
            400,
            None,
            None,
            None,
            None,
        )?;
        let parent = frame.0 as isize;
        let worker = thread::spawn(move || {
            SetThreadDesktop(HDESK(desktop as _))?;
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = exercise(HWND(parent as _));
            CoUninitialize();
            result
        });
        let mut msg = MSG::default();
        while !worker.is_finished() {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        DestroyWindow(frame)?;
        worker.join().unwrap()
    }
}
