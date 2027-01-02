//! Play the role of a game using the real Windows TSF element manager.
use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Default)]
struct Events {
    allow_popup: Cell<bool>,
    active: Cell<Option<u32>>,
    starts: Cell<u32>,
    ends: Cell<u32>,
    updates: Cell<u32>,
}

#[implement(ITfUIElementSink)]
struct Host(Rc<Events>);

impl ITfUIElementSink_Impl for Host_Impl {
    fn BeginUIElement(&self, id: u32, show: *mut BOOL) -> Result<()> {
        self.0.starts.set(self.0.starts.get() + 1);
        self.0.active.set(Some(id));
        unsafe { *show = self.0.allow_popup.get().into() };
        Ok(())
    }

    fn UpdateUIElement(&self, id: u32) -> Result<()> {
        if self.0.active.get() == Some(id) {
            self.0.updates.set(self.0.updates.get() + 1);
        }
        Ok(())
    }

    fn EndUIElement(&self, id: u32) -> Result<()> {
        if self.0.active.get() == Some(id) {
            self.0.active.set(None);
            self.0.ends.set(self.0.ends.get() + 1);
        }
        Ok(())
    }
}

pub(super) fn exercise(
    mgr: &ITfThreadMgr,
    tid: u32,
    events: &ITfKeyEventSink,
    preferences: &std::path::Path,
) -> Result<()> {
    let (data, doc, _) = test_document(mgr, tid)?;
    let host = Rc::new(Events::default());
    let sink: ITfUIElementSink = Host(host.clone()).into();
    let source: ITfSource = mgr.cast()?;
    let ui: ITfUIElementMgr = mgr.cast()?;
    unsafe {
        let press = |key: VIRTUAL_KEY| -> Result<()> {
            let ctx = mgr.GetFocus()?.GetTop()?;
            let wp = WPARAM(key.0 as usize);
            assert!(events.OnTestKeyDown(&ctx, wp, LPARAM(1))?.as_bool());
            assert!(events.OnKeyDown(&ctx, wp, LPARAM(1))?.as_bool());
            Ok(())
        };
        let cookie = source.AdviseSink(&ITfUIElementSink::IID, &sink)?;
        let active = || -> Result<ITfCandidateListUIElementBehavior> {
            let element = ui.GetUIElement(host.active.get().expect("missing BeginUIElement"))?;
            element.cast::<ITfCandidateListUIElement>()?.cast()
        };
        press(VK_N)?;
        let list = active()?;
        assert_eq!(host.starts.get(), 1);
        assert!(
            host.updates.get() > 0,
            "first snapshot must be published immediately"
        );
        assert_eq!(
            list.GetUpdatedFlags()?,
            TF_CLUIE_DOCUMENTMGR
                | TF_CLUIE_COUNT
                | TF_CLUIE_SELECTION
                | TF_CLUIE_STRING
                | TF_CLUIE_PAGEINDEX
                | TF_CLUIE_CURRENTPAGE
        );
        assert_eq!(list.GetDocumentMgr()?, doc);
        assert!(!list.IsShown()?.as_bool());
        for vk in [VK_I, VK_H, VK_C] {
            press(vk)?;
        }
        assert_eq!(data.text(), "ni'hc");
        assert_eq!(active()?, list);
        assert_eq!(list.GetString(0)?.to_string(), "你好");
        assert_eq!(list.GetSelection()?, 0);
        let count = list.GetCount()?;
        assert!(count > 5);
        assert!(list.GetString(count).is_err());
        assert!(list.SetSelection(count).is_err());
        let mut n = 0;
        list.GetPageIndex(&mut [], &mut n)?;
        assert_eq!(n, count.div_ceil(5));
        let mut pages = vec![0; n as usize];
        list.GetPageIndex(&mut pages, &mut n)?;
        assert_eq!(pages, (0..count).step_by(5).collect::<Vec<_>>());
        let mut short = [u32::MAX];
        assert!(list.GetPageIndex(&mut short, &mut n).is_err());
        assert_eq!(short, [u32::MAX]);
        assert!(list.SetPageIndex(&[1]).is_err());
        assert!(list.SetPageIndex(&[0, 2, 2]).is_err());
        assert!(list.SetPageIndex(&[0, count]).is_err());
        press(VK_DOWN)?;
        assert_eq!(list.GetUpdatedFlags()?, TF_CLUIE_SELECTION);
        assert_eq!(list.GetSelection()?, 1);
        press(VK_NEXT)?;
        assert_eq!(list.GetSelection()?, 5);
        assert_eq!(list.GetCurrentPage()?, 1);
        assert_eq!(
            list.GetUpdatedFlags()?,
            TF_CLUIE_SELECTION | TF_CLUIE_CURRENTPAGE
        );
        list.SetSelection(0)?;
        assert_eq!(list.GetCurrentPage()?, 0);
        list.Finalize()?;
        assert_eq!(data.text(), "你好");
        assert!(host.active.get().is_none());
        assert_eq!(host.ends.get(), 1);

        // Accepting a contextual default with Space must not pin it, while
        // a host explicitly selecting and finalizing row zero must pin it.
        for explicit in [false, true] {
            context::set_text(&data, "生成式");
            press(VK_A)?;
            press(VK_I)?;
            let ai = active()?;
            assert_eq!(ai.GetString(0)?.to_string(), "AI");
            if explicit {
                ai.SetSelection(0)?;
                ai.Finalize()?;
            } else {
                press(VK_SPACE)?;
            }
            assert_eq!(data.text(), "生成式AI");
            context::set_text(&data, "");
            press(VK_A)?;
            press(VK_I)?;
            assert_eq!(active()?.GetString(0)? == "AI", explicit);
            press(VK_ESCAPE)?;
        }
        context::set_text(&data, "你好");

        // Honor pages supplied by the host, including number-key selection.
        press(VK_A)?;
        press(VK_I)?;
        assert!(list.Abort().is_err());
        let next = active()?;
        assert!(next.GetCount()? > 6);
        next.SetPageIndex(&[0, 3, 6])?;
        press(VK_NEXT)?;
        assert_eq!(next.GetSelection()?, 3);
        assert_eq!(next.GetCurrentPage()?, 1);
        let chosen = next.GetString(4)?.to_string();
        press(VK_2)?;
        assert_eq!(data.text(), format!("你好{chosen}"));
        assert!(host.active.get().is_none());

        press(VK_A)?;
        press(VK_I)?;
        let wide = active()?;
        wide.SetPageIndex(&[0, 6])?;
        let sixth = wide.GetString(5)?.to_string();
        press(VK_6)?;
        assert_eq!(data.text(), format!("你好{chosen}{sixth}"));

        // Allow the desktop popup first, then take it over during input.
        data.field.set(Some(RECT {
            left: 10,
            top: 25,
            right: 380,
            bottom: 61,
        }));
        host.allow_popup.set(true);
        press(VK_N)?;
        let desktop = active()?;
        assert!(desktop.IsShown()?.as_bool());
        let updates = host.updates.get();
        desktop.Show(false)?;
        assert!(!desktop.IsShown()?.as_bool());
        assert!(host.updates.get() > updates);
        press(VK_I)?;
        assert!(!desktop.IsShown()?.as_bool());
        desktop.Show(true)?;
        assert!(desktop.IsShown()?.as_bool());
        desktop.Abort()?;
        assert!(!desktop.IsShown()?.as_bool());
        assert_eq!(data.text(), format!("你好{chosen}{sixth}"));

        host.allow_popup.set(false);
        // A narrow first page must leave 4 free for literal input.
        press(VK_U)?;
        press(VK_I)?;
        active()?.SetPageIndex(&[0, 3])?;
        press(VK_4)?;
        press(VK_RETURN)?;
        assert_eq!(data.text(), format!("你好{chosen}{sixth}ui4"));

        // The tenth slot on a later host page is 0. The native popup
        // would have reserved only 1–5 on this same composition.
        press(VK_U)?;
        press(VK_I)?;
        let ten = active()?;
        assert!(ten.GetCount()? >= 13);
        ten.SetPageIndex(&[0, 3])?;
        press(VK_NEXT)?;
        let tenth = ten.GetString(12)?.to_string();
        press(VK_0)?;
        assert_eq!(data.text(), format!("你好{chosen}{sixth}ui4{tenth}"));

        // Change the real desktop page size without reloading TSF. The current
        // composition keeps its five slots, the next one must accept 6–9 and 0.
        host.allow_popup.set(true);
        let prefix = data.text();
        press(VK_U)?;
        press(VK_I)?;
        std::fs::create_dir_all(preferences).unwrap();
        std::fs::write(
            preferences.join("settings.json"),
            r#"{"page_size":10,"correct":true}"#,
        )
        .unwrap();
        press(VK_6)?;
        press(VK_RETURN)?;
        assert_eq!(data.text(), format!("{prefix}ui6"));
        for (offset, key) in [VK_6, VK_7, VK_8, VK_9, VK_0].into_iter().enumerate() {
            let prefix = data.text();
            press(VK_U)?;
            press(VK_I)?;
            let native = active()?;
            assert!(native.IsShown()?.as_bool());
            let expected = native.GetString(5 + offset as u32)?.to_string();
            press(key)?;
            assert_eq!(data.text(), format!("{prefix}{expected}"));
        }
        host.allow_popup.set(false);
        let before = data.text();
        for vk in b"XHIMVER" {
            press(VIRTUAL_KEY((*vk).into()))?;
        }
        let info = active()?;
        assert_eq!(info.GetCount()?, 3);
        assert!(info.GetString(0)?.to_string().starts_with("行鹤 "));
        assert_eq!(
            info.GetString(1)?.to_string(),
            concat!("TSF ", env!("CARGO_PKG_VERSION"))
        );
        assert!(info.GetString(2)?.to_string().starts_with("模型 "));
        press(VK_ESCAPE)?;
        assert_eq!(data.text(), before);
        press(VK_A)?;
        press(VK_ESCAPE)?;
        assert!(host.active.get().is_none());
        press(VK_N)?;
        // Drive focus loss just as we drive key events on this isolated desktop.
        events.OnSetFocus(false)?;
        mgr.SetFocus(None)?;
        // Flush the asynchronous edit that restores raw keys on focus loss.
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        assert_eq!(host.ends.get(), host.starts.get());
        assert!(host.active.get().is_none());
        source.UnadviseSink(cookie)?;
        doc.Pop(TF_POPF_ALL)?;
    }
    Ok(())
}
