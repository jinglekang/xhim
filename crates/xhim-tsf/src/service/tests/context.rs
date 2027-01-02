use super::*;
use windows::{
    Win32::{
        System::{LibraryLoader::LoadLibraryW, Variant::VARIANT},
        UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, w},
};

pub(super) fn set_text(data: &Document, text: &str) {
    let text: Vec<u16> = text.encode_utf16().collect();
    let end = text.len() as i32;
    let old = data.text.replace(text).len() as i32;
    data.selection.set(TS_SELECTION_ACP {
        acpStart: end,
        acpEnd: end,
        ..Default::default()
    });
    // Notify TSF of application edits, including same-length replacements.
    let sink = data.sink.borrow().clone().unwrap();
    unsafe {
        sink.OnTextChange(
            Default::default(),
            &TS_TEXTCHANGE {
                acpStart: 0,
                acpOldEnd: old,
                acpNewEnd: end,
            },
        )
        .unwrap();
        sink.OnSelectionChange().unwrap();
    }
}

fn focused_window(class: PCWSTR) -> Result<HWND> {
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            class,
            None,
            WS_POPUP | WS_VISIBLE,
            5,
            5,
            500,
            80,
            None,
            None,
            None,
            None,
        )?;
        let _ = SetFocus(Some(hwnd));
        assert_eq!(GetFocus(), hwnd);
        Ok(hwnd)
    }
}

// The desktop and TSF registration are private to the test. RichEdit supplies
// real WM_IME_REQUEST responses even when its TSF text store is disabled.
pub(super) fn exercise(
    mgr: &ITfThreadMgr,
    tid: u32,
    press: impl Fn(VIRTUAL_KEY) -> Result<()>,
) -> Result<()> {
    unsafe {
        mgr.SetFocus(None)?;
        let dll = LoadLibraryW(w!("msftedit.dll"))?;
        let edit = focused_window(w!("RICHEDIT50W"))?;
        let set_editor = |text: &str, from: usize, to: usize| -> Result<()> {
            SetWindowTextW(edit, &HSTRING::from(text))?;
            SendMessageW(
                edit,
                EM_SETSEL,
                Some(WPARAM(from)),
                Some(LPARAM(to as isize)),
            );
            Ok(())
        };
        let (parent, parent_doc, parent_ctx) = test_document(mgr, tid)?;
        parent.hwnd.set(edit);
        let (temporary, doc, ctx) = create_document(mgr, tid, true)?;
        temporary.hwnd.set(edit);
        assert_ne!(ctx.GetStatus()?.dwStaticFlags & TF_SS_TRANSITORY, 0);
        for prefix in ["好", "能配置shift上屏", "验证", "前🙂文"] {
            let n = prefix.encode_utf16().count();
            set_editor(&format!("{prefix}后文"), n, n)?;
            assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some(prefix));
        }
        set_editor("验证数字", 2, 4)?;
        let actual = edit::context(&ctx, tid)?;
        assert_eq!(actual.as_deref(), Some("验证"));
        set_editor("验证", 2, 2)?;
        assert_eq!(edit::context(&parent_ctx, tid)?.as_deref(), Some(""));
        let style = GetWindowLongW(edit, GWL_STYLE);
        SetWindowLongW(edit, GWL_STYLE, style | ES_PASSWORD);
        assert!(edit::disabled(&ctx));
        assert_eq!(edit::context(&ctx, tid).unwrap_err().code(), E_ACCESSDENIED);
        assert_eq!(
            edit::context(&parent_ctx, tid).unwrap_err().code(),
            E_ACCESSDENIED
        );
        SetWindowLongW(edit, GWL_STYLE, style);
        temporary.hwnd.set(HWND::default());
        assert_eq!(edit::context(&ctx, tid)?, None);
        temporary.hwnd.set(edit);
        // These keys go to the real sink and engine. The TSF store owns the
        // composition only; the prefix is available exclusively via RichEdit.
        for vk in [VK_M, VK_A, VK_SPACE] {
            press(vk)?;
        }
        assert_eq!(temporary.text(), "码");
        set_text(&temporary, "当前");
        assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some("当前"));
        let compartments: ITfCompartmentMgr = doc.cast()?;
        let link = compartments.GetCompartment(&GUID_COMPARTMENT_TRANSITORYEXTENSION_PARENT)?;
        let value = VARIANT::from(parent_doc.cast::<IUnknown>()?);
        link.SetValue(tid, &value)?;
        assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some(""));
        // The empty parent overrides both the previous commit and the IMM text.
        for key in [VK_M, VK_A, VK_SPACE] {
            press(key)?;
        }
        assert_eq!(temporary.text(), "当前马");
        assert_eq!(parent.text(), "");
        set_text(&parent, "完整前文");
        assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some("完整前文"));
        assert_eq!(temporary.text(), "当前马");
        parent.readonly.set(true);
        parent
            .sink
            .borrow()
            .clone()
            .unwrap()
            .OnStatusChange(TS_SD_READONLY)?;
        assert_eq!(edit::context(&ctx, tid).unwrap_err().code(), E_ACCESSDENIED);
        compartments.ClearCompartment(tid, &GUID_COMPARTMENT_TRANSITORYEXTENSION_PARENT)?;
        mgr.SetFocus(None)?;
        doc.Pop(TF_POPF_ALL)?;
        parent_doc.Pop(TF_POPF_ALL)?;
        DestroyWindow(edit)?;
        FreeLibrary(dll)?;
    }
    Ok(())
}

// A custom editor keeps committed text outside the temporary TSF document.
// STATIC supplies no IMR_DOCUMENTFEED response. Only the IME saw the commits.
pub(super) fn without_document_text(
    mgr: &ITfThreadMgr,
    tid: u32,
    press: impl Fn(VIRTUAL_KEY) -> Result<()>,
    accepts: impl Fn(&ITfContext, VIRTUAL_KEY) -> Result<bool>,
) -> Result<()> {
    unsafe {
        let hwnd = focused_window(w!("STATIC"))?;
        let (data, doc, ctx) = create_document(mgr, tid, true)?;
        data.hwnd.set(hwnd);
        let pass = |key| -> Result<()> {
            assert!(!accepts(&ctx, key)?, "{key:?} must reach the application");
            Ok(())
        };
        let type_keys = |keys: &str| -> Result<()> {
            for ch in keys.bytes() {
                press(VIRTUAL_KEY(ch.to_ascii_uppercase().into()))?;
            }
            Ok(())
        };
        let commit = |keys: &str, expected: &str| -> Result<()> {
            type_keys(keys)?;
            press(VK_SPACE)?;
            assert_eq!(data.text(), expected, "{keys}");
            set_text(&data, "");
            assert_eq!(edit::context(&ctx, tid)?, None);
            Ok(())
        };

        let after_hao = |prefix: &str| -> Result<()> {
            type_keys("ma")?;
            let top = first_page(mgr)?;
            let first = top.first().ok_or(E_FAIL)?;
            assert!(matches!(first.as_str(), "吗" | "嘛"), "{top:?}");
            for word in ["吗", "嘛"] {
                assert!(top.iter().any(|s| s == word), "{top:?}");
            }
            press(VK_SPACE)?;
            assert_eq!(data.text(), format!("{prefix}{first}"));
            set_text(&data, "");
            assert_eq!(edit::context(&ctx, tid)?, None);
            Ok(())
        };

        assert_eq!(edit::context(&ctx, tid)?, None);
        commit("tauiwodetsui", "他是我的同事")?;
        press(VK_OEM_PERIOD)?;
        assert_eq!(data.text(), "。");
        set_text(&data, "");
        type_keys("tsui")?;
        assert_eq!(active_candidates(mgr)?.GetString(0)?.to_string(), "同时");
        press(VK_ESCAPE)?;
        pass(VK_BACK)?;
        press(VK_OEM_COMMA)?;
        assert_eq!(data.text(), "，");
        set_text(&data, "");
        commit("tsui", "同事")?;
        pass(VK_RETURN)?;
        commit("hc", "好")?;
        let (other, next, _) = create_document(mgr, tid, true)?;
        other.hwnd.set(hwnd);
        for key in [VK_M, VK_A, VK_SPACE] {
            press(key)?;
        }
        assert_eq!(other.text(), "马", "same HWND, different document");
        // Returning to the same live document retains its own context.
        mgr.SetFocus(&doc)?;
        type_keys("xhimver")?;
        let info = active_candidates(mgr)?;
        assert_eq!(info.GetCount()?, 3);
        assert!(info.GetString(0)?.to_string().starts_with("行鹤 "));
        assert_eq!(
            info.GetString(1)?.to_string(),
            concat!("TSF ", env!("CARGO_PKG_VERSION"))
        );
        assert!(info.GetString(2)?.to_string().starts_with("模型 "));
        press(VK_ESCAPE)?;
        assert_eq!(data.text(), "");
        for key in [VK_Y, VK_J, VK_V, VK_G, VK_ESCAPE] {
            press(key)?;
        }
        assert_eq!(data.text(), "");
        after_hao("")?;

        // Deleting just the last character must still leave 好 as context.
        pass(VK_BACK)?;
        after_hao("")?;
        pass(VK_BACK)?;
        pass(VK_BACK)?;
        commit("yjvg", "验证")?;
        commit("ma", "码")?;
        pass(VK_LEFT)?;
        commit("ma", "码")?;
        pass(VK_RETURN)?;
        commit("ma", "马")?;
        pass(VK_RETURN)?;
        commit("ngpwvi", "能配置")?;
        type_keys("shift")?;
        press(VK_RETURN)?;
        assert_eq!(data.text(), "shift");
        set_text(&data, "");
        type_keys("uhpk")?;
        let choices = active_candidates(mgr)?;
        let row = (0..choices.GetCount()?)
            .find(|i| choices.GetString(*i).unwrap() == "上屏")
            .expect("上屏 should be selectable");
        choices.SetSelection(row)?;
        choices.Finalize()?;
        assert_eq!(data.text(), "上屏");
        set_text(&data, "");
        commit("ma", "吗")?;

        // This editor can intermittently supply the real text again.
        set_text(&data, "好");
        assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some("好"));
        after_hao("好")?;
        set_text(&data, "验证");
        assert_eq!(edit::context(&ctx, tid)?.as_deref(), Some("验证"));
        commit("ma", "验证码")?;
        mgr.SetFocus(None)?;
        next.Pop(TF_POPF_ALL)?;
        doc.Pop(TF_POPF_ALL)?;
        DestroyWindow(hwnd)?;
    }
    Ok(())
}
