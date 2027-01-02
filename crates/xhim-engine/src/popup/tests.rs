use super::*;
use crate::input::DEFAULT_PAGE_SIZE;
use std::{cell::Cell, ptr};

fn sample(dpi: i32) -> Panel {
    Panel {
        highlighted: 0,
        preview: String::new(),
        full_preview: None,
        width: MIN_WIDTH,
        info: Vec::new(),
        rows: ["AI大模型", "爱大模型", "AI大漠行", "爱大漠行", "aidamoxk"]
            .map(|text| Row {
                text: text.into(),
                full_text: None,
                kind: xhim_core::ChoiceKind::Word,
                score: 100,
                removable: None,
            })
            .into(),
        dpi,
        digits: false,
    }
}

#[test]
fn edges_and_scaled_rows() {
    let work = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1040,
    };
    let caret = RECT {
        left: -80,
        top: 1000,
        right: -79,
        bottom: 1024,
    };
    let (width, height) = Panel {
        digits: true,
        ..sample(96)
    }
    .size();
    assert_eq!(position(caret, work, width, height, 5), (-282, 781));
    assert_eq!(
        position(
            RECT {
                left: -1930,
                bottom: 25,
                ..caret
            },
            work,
            width,
            height,
            5
        ),
        (-1920, 30)
    );
    for dpi in [96, 120, 144, 192] {
        for (digits, preview, start) in [
            (false, "", PAD),
            (false, "你好，世界", HEADER),
            (true, "", HEADER),
            (true, "我花了100元", HEADER),
        ] {
            let panel = Panel {
                digits,
                preview: preview.into(),
                ..sample(dpi)
            };
            assert_eq!(panel.hit(panel.px(start) - 1), None);
            let mut bottom = panel.px(start);
            for i in 0..DEFAULT_PAGE_SIZE {
                let row = panel.row_rect(i);
                let gap = if i == 0 { 0 } else { panel.px(ROW_GAP) };
                assert_eq!(row.top - bottom, gap);
                for y in bottom..row.top {
                    assert_eq!(panel.hit(y), None);
                }
                assert_eq!(row.bottom - row.top, panel.px(ROW));
                assert_eq!(panel.hit(row.top), Some(i));
                assert_eq!(panel.hit(row.bottom - 1), Some(i));
                bottom = row.bottom;
            }
            assert_eq!(panel.hit(bottom), None);
            assert_eq!(
                panel.size().1,
                panel.px(start
                    + DEFAULT_PAGE_SIZE as i32 * ROW
                    + (DEFAULT_PAGE_SIZE as i32 - 1) * ROW_GAP
                    + PAD)
            );
        }
    }
}

#[test]
fn rounded_window_tracks_page_height_and_dpi() -> Result<()> {
    let popup = Popup::new(|_| {}, |_| {})?;
    for dpi in [96, 120, 144, 192] {
        for rows in [DEFAULT_PAGE_SIZE, 1, DEFAULT_PAGE_SIZE] {
            let mut panel = sample(dpi);
            panel.rows.truncate(rows);
            let (w, h) = panel.size();
            if rows == 1 {
                assert_eq!(h, panel.px(2 * PAD + ROW));
            }
            let radius = panel.px(RADIUS);
            popup.set_panel(panel)?;
            unsafe {
                let region = CreateRectRgn(0, 0, 0, 0);
                assert_eq!(GetWindowRgn(popup.hwnd, region), COMPLEXREGION);
                let mut bounds = RECT::default();
                GetRgnBox(region, &mut bounds);
                assert_eq!(
                    (bounds.left, bounds.top, bounds.right, bounds.bottom),
                    (0, 0, w, h)
                );
                for x in [0, w - 1] {
                    for y in [0, h - 1] {
                        assert!(!PtInRegion(region, x, y).as_bool());
                    }
                    assert!(PtInRegion(region, x, radius).as_bool());
                }
                DeleteObject(region.into()).ok()?;
            }
        }
    }
    Ok(())
}

#[test]
fn hover_follows_rows_without_selecting_or_surviving_a_new_panel() -> Result<()> {
    let received = Rc::new(Cell::new(None));
    let target = received.clone();
    let popup = Popup::new(move |action| target.set(Some(action)), |_| {})?;
    let move_to = |y: i32| unsafe {
        SendMessageW(
            popup.hwnd,
            WM_MOUSEMOVE,
            None,
            Some(LPARAM(((y as isize) << 16) | 60)),
        );
    };
    for dpi in [96, 120, 144, 192] {
        let mut panel = sample(dpi);
        panel.preview = "整句预览".into();
        let first = panel.row_rect(0).top;
        let gap = panel.row_rect(0).bottom;
        let third = panel.row_rect(2).top;
        let bottom = panel.row_rect(DEFAULT_PAGE_SIZE - 1).bottom;
        popup.set_panel(panel)?;
        move_to(first - 1);
        assert_eq!(popup.view.hovered.get(), None);
        move_to(first);
        assert_eq!(popup.view.hovered.get(), Some(0));
        move_to(gap);
        assert_eq!(popup.view.hovered.get(), None);
        unsafe {
            SendMessageW(
                popup.hwnd,
                WM_LBUTTONUP,
                None,
                Some(LPARAM((gap as isize) << 16 | 60)),
            );
        }
        assert_eq!(received.take(), None);
        move_to(third);
        move_to(third + 1);
        assert_eq!(popup.view.hovered.get(), Some(2));
        move_to(bottom);
        assert_eq!(popup.view.hovered.get(), None);
        move_to(third);
        unsafe {
            SendMessageW(popup.hwnd, WM_MOUSELEAVE, None, None);
        }
        assert_eq!(popup.view.hovered.get(), None);
        move_to(third);
        popup.set_panel(sample(dpi))?;
        assert_eq!(popup.view.hovered.get(), None);
        move_to(first);
        assert!(popup.view.hovered.get().is_some());
        popup.hide();
        assert_eq!(popup.view.hovered.get(), None);
        assert_eq!(received.take(), None);
    }
    Ok(())
}

#[test]
fn symbols_follow_the_ranked_candidate_and_personal_dictionary() -> Result<()> {
    let engine = crate::shared_model();
    for (keys, expected, symbol) in [
        ("ci", "此", "●"),
        ("git", "Git", "A"),
        ("ysgittijn", "用Git提交", "A+"),
        ("xkhe", "行鹤", "★"),
    ] {
        let mut session = xhim_core::Session::default();
        session.set_dictionary([("xkhe".into(), "行鹤".into())]);
        let mut input = Input::new(session, String::new());
        for ch in keys.chars() {
            input.apply(Key::Type(ch), &engine);
        }
        let panel = Panel::from_input(&input);
        let first = &panel.rows[0];
        assert_eq!(first.text, expected);
        assert_eq!(tooltip::legend(first.kind).0, symbol);
        assert_eq!(first.score, 100);
        assert_eq!(
            first.removable.as_ref().map(|w| w.code.as_str()),
            (keys == "xkhe").then_some(keys)
        );
    }
    Ok(())
}

#[test]
fn metadata_hover_explains_the_current_target_and_preserves_focus() -> Result<()> {
    let popup = Popup::new(|_| panic!("tooltip must not select a candidate"), |_| {})?;
    let mut panel = sample(144);
    panel.rows[1].kind = xhim_core::ChoiceKind::Prefix;
    panel.rows[0].text = "我测试下来比GitHub上面的更好用".into();
    panel.fit_width(popup.hwnd, 1920);
    assert!(panel.width > MIN_WIDTH);
    let at = |x, y| LPARAM(((panel.px(y) as isize) << 16) | panel.px(x) as isize);
    let y = panel.row_top(1) + ROW / 2;
    let text = at(MIN_WIDTH - 52, y);
    let icon = at(panel.width - 52, y);
    let score = at(panel.width - 26, y);
    popup.set_panel(panel)?;
    unsafe {
        let focus = windows::Win32::UI::Input::KeyboardAndMouse::GetFocus();
        let send = |msg, lp| {
            SendMessageW(popup.hwnd, msg, None, Some(lp));
        };
        send(WM_MOUSEMOVE, text);
        send(WM_MOUSEHOVER, text);
        assert!(popup.view.tip.hwnd.get().is_invalid());
        for (lp, description) in [(icon, "分步选字"), (score, "相对排序分")] {
            send(WM_MOUSEMOVE, lp);
            assert!(popup.view.tip.hwnd.get().is_invalid());
            send(WM_MOUSEHOVER, lp);
            let tip = popup.view.tip.hwnd.get();
            assert!(!tip.is_invalid());
            let mut buf = [0; 100];
            let n = GetWindowTextW(tip, &mut buf);
            assert!(String::from_utf16_lossy(&buf[..n as usize]).contains(description));
            assert_eq!(
                windows::Win32::UI::Input::KeyboardAndMouse::GetFocus(),
                focus
            );
        }
        send(WM_MOUSELEAVE, LPARAM(0));
        assert!(popup.view.tip.hwnd.get().is_invalid());
        send(WM_MOUSEMOVE, icon);
        popup.set_panel(sample(144))?;
        send(WM_MOUSEHOVER, icon);
        assert!(popup.view.tip.hwnd.get().is_invalid());
    }
    Ok(())
}

#[test]
fn candidate_click_does_not_activate_the_window() -> Result<()> {
    let received = Rc::new(Cell::new(None));
    let target = received.clone();
    let popup = Popup::new(move |action| target.set(Some(action)), |_| {})?;
    popup.set_panel(sample(96))?;
    unsafe {
        let hwnd = popup.hwnd;
        assert_eq!(
            SendMessageW(hwnd, WM_MOUSEACTIVATE, None, None),
            LRESULT(MA_NOACTIVATE as isize)
        );
        SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(LPARAM(10 << 16)));
        SendMessageW(hwnd, WM_LBUTTONUP, None, Some(LPARAM(10 << 16)));
        assert_eq!(received.take(), Some(Key::Pick(0)));
        SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(LPARAM(45 << 16)));
        SendMessageW(hwnd, WM_LBUTTONUP, None, Some(LPARAM(45 << 16)));
        assert_eq!(received.take(), Some(Key::Pick(1)));
        SendMessageW(hwnd, WM_MOUSEWHEEL, Some(WPARAM(120 << 16)), None);
        assert_eq!(received.take(), Some(Key::Page(false)));
        assert!(!IsWindowVisible(hwnd).as_bool());
    }
    Ok(())
}

#[test]
fn right_click_exposes_a_separate_removal_button_without_taking_focus() -> Result<()> {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    let removed = Rc::new(Cell::new(None));
    let picked = Rc::new(Cell::new(None));
    let (key, word) = (picked.clone(), removed.clone());
    let popup = Popup::new(move |k| key.set(Some(k)), move |w| word.set(Some(w)))?;
    let saved = CustomWord {
        code: "abc".into(),
        text: "示例".into(),
        snapshot: Default::default(),
    };
    for dpi in [96, 120, 144, 192] {
        let mut panel = sample(dpi);
        panel.rows[1].text = "这是一条很长的自定义词条".into();
        panel.fit_width(popup.hwnd, 1920);
        let normal_width = panel.width;
        panel.rows[1].removable = Some(saved.clone());
        panel.fit_width(popup.hwnd, 1920);
        assert_eq!(panel.width, normal_width + REMOVE_WIDTH - META_WIDTH);
        let area = panel.remove_rect(1);
        let y = (area.top + area.bottom) / 2;
        let x = (area.left + area.right) / 2;
        let text = panel.px(panel.text_left() + 5);
        let first = panel.row_rect(0).top;
        let send = |msg, x: i32, y: i32| unsafe {
            SendMessageW(
                popup.hwnd,
                msg,
                None,
                Some(LPARAM((y as isize) << 16 | x as isize)),
            );
        };
        popup.set_panel(panel)?;
        let focus = unsafe { GetFocus() };
        send(WM_RBUTTONUP, text, first);
        assert!(popup.view.button.get().is_none());
        send(WM_RBUTTONUP, text, y);
        assert_eq!(popup.view.button.get().unwrap().row, 1);
        assert_eq!(removed.take(), None);
        // A normal click on the word only dismisses the action.
        send(WM_LBUTTONDOWN, text, y);
        send(WM_LBUTTONUP, text, y);
        assert!(popup.view.button.get().is_none());
        assert_eq!(removed.take(), None);
        send(WM_RBUTTONUP, text, y);
        send(WM_LBUTTONDOWN, text, y);
        send(WM_LBUTTONUP, x, y);
        assert_eq!(removed.take(), None);

        send(WM_RBUTTONUP, text, y);
        send(WM_MOUSEMOVE, x, y);
        send(WM_MOUSEHOVER, x, y);
        assert!(popup.view.tip.hwnd.get().is_invalid());
        let button = popup.view.button.get().unwrap();
        assert!(button.hovered);
        {
            let panel = popup.view.panel.borrow();
            render(&panel, |dc| {
                panel.paint(dc, Some(1), Some(button));
                assert_eq!(
                    unsafe { GetPixel(dc, area.left + panel.px(3), y) },
                    color(RED)
                );
            })?;
        }
        send(WM_LBUTTONDOWN, x, y);
        assert_eq!(removed.take(), None);
        send(WM_LBUTTONUP, x, y);
        assert_eq!(removed.take(), Some(saved.clone()));
        assert!(popup.view.button.get().is_none());
        assert_eq!(picked.take(), None);
        assert_eq!(unsafe { GetFocus() }, focus);
    }
    Ok(())
}

#[test]
fn cancelling_a_removal_never_picks_or_deletes_a_replacement_candidate() -> Result<()> {
    let removed = Rc::new(Cell::new(None));
    let picked = Rc::new(Cell::new(None));
    let (key, word) = (picked.clone(), removed.clone());
    let popup = Popup::new(move |k| key.set(Some(k)), move |w| word.set(Some(w)))?;
    let panel = || {
        let mut panel = sample(96);
        panel.rows[0].removable = Some(CustomWord {
            code: "abc".into(),
            text: "示例".into(),
            snapshot: Default::default(),
        });
        panel
    };
    let buttons = panel();
    let point = |row: usize| {
        LPARAM(
            ((buttons.row_top(row) + ROW / 2) as isize) << 16
                | (buttons.remove_rect(row).right - 10) as isize,
        )
    };
    let send = |msg, row| unsafe {
        SendMessageW(popup.hwnd, msg, None, Some(point(row)));
    };
    popup.set_panel(panel())?;
    send(WM_RBUTTONUP, 0);
    send(WM_LBUTTONUP, 0);
    assert!(removed.take().is_none());
    let press = || {
        send(WM_RBUTTONUP, 0);
        send(WM_LBUTTONDOWN, 0);
        assert!(popup.view.button.get().is_some());
    };
    let release = || {
        assert!(popup.view.button.get().is_none());
        send(WM_LBUTTONUP, 0);
        assert_eq!(removed.take(), None);
        assert_eq!(picked.take(), None);
    };
    for message in [
        WM_MOUSEMOVE,
        WM_MOUSELEAVE,
        WM_CLOSE,
        WM_CANCELMODE,
        WM_RBUTTONUP,
    ] {
        press();
        send(message, 1);
        release();
    }
    press();
    send(WM_MOUSEWHEEL, 0);
    assert_eq!(picked.take(), Some(Key::Page(false)));
    release();
    press();
    let mut replacement = panel();
    replacement.rows[0].removable.as_mut().unwrap().code = "other".into();
    popup.set_panel(replacement)?;
    release();
    press();
    popup.hide();
    release();
    Ok(())
}

#[test]
fn arrow_highlight_follows_the_ranked_rows_across_pages() {
    let engine = crate::shared_model();
    let mut input = Input::default();
    for ch in "nihcya".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert!(input.choices.len() > DEFAULT_PAGE_SIZE);
    for i in 0..=DEFAULT_PAGE_SIZE {
        let panel = Panel::from_input(&input);
        assert_eq!(panel.highlighted, i % DEFAULT_PAGE_SIZE);
        assert_eq!(
            panel.rows[panel.highlighted].text,
            input.choice_text(i).unwrap()
        );
        input.apply(Key::Step(true), &engine);
    }
}

#[test]
fn header_only_adds_information_missing_from_the_edit_field() {
    let engine = crate::shared_model();
    let mut input = Input::default();
    for ch in "uurufa".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.display.text, "uu'ru'fa");
    let panel = Panel::from_input(&input);
    assert!(!panel.has_header());
    assert_eq!(panel.size(), (282, 186));
    assert_eq!(panel.rows[0].score, 100);
    assert_eq!(tooltip::legend(panel.rows[0].kind).0, "◆");
    let last = panel.rows.last().unwrap().score;
    input.apply(Key::Page(true), &engine);
    let panel = Panel::from_input(&input);
    assert!(!panel.has_header());
    assert!(panel.rows[0].score <= last);
    assert!(panel.rows[0].score < 100);
    input.apply(Key::Digits, &engine);
    let panel = Panel::from_input(&input);
    assert!(panel.has_header() && panel.preview.is_empty());
    input.apply(Key::Digits, &engine);
    for ch in ",nihc".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let panel = Panel::from_input(&input);
    assert_eq!(panel.preview, "输入法，你好");
    let mut literal = Input::default();
    for ch in "user_name".chars() {
        literal.apply(Key::Type(ch), &engine);
    }
    let panel = Panel::from_input(&literal);
    assert!(!panel.has_header());
}

#[test]
fn page_width_follows_longest_row_preview_and_work_area() -> Result<()> {
    let popup = Popup::new(|_| {}, |_| {})?;
    for dpi in [96, 120, 144, 192] {
        let mut panel = sample(dpi);
        panel.fit_width(popup.hwnd, 1920);
        assert_eq!(panel.width, MIN_WIDTH);
        panel.rows[4].text = "W".repeat(24);
        panel.fit_width(popup.hwnd, 1920);
        let wide = panel.width;
        assert!(wide > MIN_WIDTH);
        assert_eq!(panel.row_rect(4).right, panel.px(wide - PAD));
        panel.rows[4].text = "i".repeat(24);
        panel.fit_width(popup.hwnd, 1920);
        assert!(panel.width < wide);
        panel.preview = "这是一段很长的整句预览，包含数字100和英文GitHub".into();
        panel.fit_width(popup.hwnd, 1920);
        let preview_width = panel.width;
        assert!(preview_width > MIN_WIDTH);
        panel.digits = true;
        panel.fit_width(popup.hwnd, 1920);
        assert!(panel.width > preview_width);
        let work_px = panel.px(260);
        panel.fit_width(popup.hwnd, work_px);
        assert!(panel.size().0 <= work_px);
        assert!(panel.full_preview.is_some());
        assert!(panel.rows[0].full_text.is_none());
    }
    Ok(())
}

#[test]
fn clipped_text_has_a_tooltip_only_when_it_cannot_expand() -> Result<()> {
    let popup = Popup::new(|_| {}, |_| {})?;
    let mut panel = sample(96);
    let text = "我测试下来比GitHub上面的更好用";
    panel.rows[0].text = text.into();
    panel.fit_width(popup.hwnd, MIN_WIDTH);
    popup.set_panel(panel)?;
    let hover = |y: isize| unsafe {
        let pos = LPARAM((y << 16) | 70);
        SendMessageW(popup.hwnd, WM_MOUSEMOVE, None, Some(pos));
        SendMessageW(popup.hwnd, WM_MOUSEHOVER, None, Some(pos));
        popup.view.tip.hwnd.get()
    };
    assert!(hover(50).is_invalid());
    let tip = hover(18);
    assert!(!tip.is_invalid());
    let mut buffer = [0; 128];
    let len = unsafe { GetWindowTextW(tip, &mut buffer) };
    assert_eq!(String::from_utf16_lossy(&buffer[..len as usize]), text);
    popup.set_panel(sample(96))?;
    assert!(popup.view.tip.hwnd.get().is_invalid());
    Ok(())
}

#[test]
fn version_panel_has_read_only_details_without_candidate_actions() -> Result<()> {
    let engine = crate::shared_model();
    let mut input = Input::default().with_tsf("1.2.3".to_owned());
    for ch in "xhimver".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let received = Rc::new(Cell::new(None));
    let target = received.clone();
    let popup = Popup::new(move |action| target.set(Some(action)), |_| {})?;
    for dpi in [96, 120, 144, 192] {
        let mut panel = Panel::from_input(&input);
        panel.dpi = dpi;
        panel.fit_width(popup.hwnd, 1920);
        assert!(!panel.has_header() && panel.rows.is_empty());
        assert_eq!(panel.info.len(), 3);
        assert_eq!(panel.info[0].1, env!("CARGO_PKG_VERSION"));
        assert_eq!(panel.info[1].1, "1.2.3");
        assert_eq!(panel.info[2].1, engine.fingerprint);
        assert!(panel.width < MIN_WIDTH);
        let (w, h) = panel.size();
        assert_eq!(h, panel.px(2 * PAD + 3 * INFO_ROW));
        let bytes = render(&panel, |dc| panel.paint(dc, Some(0), None))?;
        let (pixels, _) = bytes.as_chunks::<4>();
        for i in 0..3 {
            let y = panel.px(PAD + i * INFO_ROW);
            assert_eq!(panel.hit(y), None);
            for (left, right) in [
                (RIGHT_INSET, INFO_VALUE_LEFT),
                (INFO_VALUE_LEFT, panel.width - RIGHT_INSET),
            ] {
                assert!((y..y + panel.px(INFO_ROW)).any(|row| {
                    (panel.px(left)..panel.px(right))
                        .any(|x| pixels[(row * w + x) as usize][..3] != [255; 3])
                }));
            }
        }
        let point =
            LPARAM((panel.px(PAD + INFO_ROW / 2) as isize) << 16 | (w - panel.px(24)) as isize);
        popup.set_panel(panel)?;
        for message in [WM_MOUSEMOVE, WM_MOUSEHOVER, WM_LBUTTONUP, WM_MOUSEWHEEL] {
            unsafe {
                SendMessageW(popup.hwnd, message, None, Some(point));
            }
        }
        assert_eq!(received.take(), None);
        assert!(popup.view.hovered.get().is_none());
        assert!(popup.view.tip.hwnd.get().is_invalid());
    }
    Ok(())
}

#[test]
fn native_candidate_rendering() -> Result<()> {
    let engine = crate::shared_model();
    let mut input = Input::default();
    for ch in "ciku".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let panel = Panel::from_input(&input);
    assert!(panel.preview.is_empty());
    assert_eq!(panel.rows[0].text, "词库");
    assert_eq!(tooltip::legend(panel.rows[0].kind).0, "◆");
    assert_eq!(tooltip::legend(panel.rows[1].kind).0, "→");
    check_rendering(&panel)?;

    let popup = Popup::new(|_| {}, |_| {})?;
    let mut input = Input::default();
    for ch in "woceuixxldbigithubuhmmdegghcys".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let mut panel = Panel::from_input(&input);
    panel.fit_width(popup.hwnd, 1920);
    assert_eq!(panel.rows[0].text, "我测试下来比GitHub上面的更好用");
    assert!(panel.width > MIN_WIDTH);
    assert!(panel.rows.iter().all(|row| row.full_text.is_none()));
    check_rendering(&panel)
}

fn render(panel: &Panel, draw: impl FnOnce(HDC)) -> Result<Vec<u8>> {
    let (w, h) = panel.size();
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut raw = ptr::null_mut();
    let pixels = unsafe {
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut raw, None, 0)?;
        raw.write_bytes(0, (w * h * 4) as usize);
        let dc = CreateCompatibleDC(None);
        let prev = SelectObject(dc, bitmap.into());
        // A memory DC has no window. Apply the same clip as SetWindowRgn.
        let clip = panel.outline();
        assert_eq!(SelectClipRgn(dc, Some(clip)), COMPLEXREGION);
        DeleteObject(clip.into()).ok()?;
        draw(dc);
        GdiFlush().ok()?;
        let bytes = std::slice::from_raw_parts(raw.cast::<u8>(), (w * h * 4) as usize).to_owned();
        SelectObject(dc, prev);
        DeleteObject(bitmap.into()).ok()?;
        DeleteDC(dc).ok()?;
        bytes
    };
    Ok(pixels)
}

fn check_rendering(panel: &Panel) -> Result<()> {
    let (w, h) = panel.size();
    let mut pixels = render(panel, |dc| unsafe {
        let background = |i| {
            let row = panel.row_rect(i);
            GetPixel(dc, row.right - panel.px(4), (row.top + row.bottom) / 2)
        };
        panel.paint(dc, Some(0), None);
        assert_eq!(background(0), color(PRIMARY_HOVER));
        panel.paint(dc, Some(1), None);
        assert_eq!(background(0), color(PRIMARY));
        assert_eq!(background(1), color(HOVER));
        let gap = panel.row_rect(0).bottom..panel.row_rect(1).top;
        assert_eq!(gap.len(), panel.px(4) as usize);
        for y in gap {
            assert_eq!(GetPixel(dc, w / 2, y), color(0xffffff));
        }
        assert_eq!(background(2), color(0xffffff));
        panel.paint(dc, None, None);
        assert_eq!(background(1), color(0xffffff));
    })?;
    let (pixels, _) = pixels.as_chunks_mut::<4>();
    assert_eq!(pixels[0], [0; 4]);
    assert_eq!(&pixels[(PAD * w + PAD) as usize][..3], &[255; 3]);
    assert_eq!(
        &pixels[(PAD * w + w / 2) as usize][..3],
        &[0xe8, 0xec, 0xfb]
    );
    assert!(pixels.iter().any(|p| p[..3] == [0xe8, 0xec, 0xfb]));
    assert!(pixels.iter().any(|p| p[..3] == [0x2d, 0x37, 0xab]));
    if let Some(dir) = std::env::var_os("XHIM_SNAPSHOTS") {
        for p in pixels.iter_mut() {
            if p[..3] != [0; 3] {
                p[3] = 255;
            }
        }
        std::fs::write(
            std::path::PathBuf::from(dir).join(format!("ime-{w}-{h}.bgra")),
            pixels.as_flattened(),
        )
        .unwrap();
    }
    Ok(())
}
