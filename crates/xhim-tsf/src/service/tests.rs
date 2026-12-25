use super::*;
use crate::{CLASS, DllGetClassObject};
use std::{ptr, sync::atomic::Ordering};
use windows::{
    Win32::System::Com::*,
    core::{HRESULT, IUnknown, PCWSTR, PWSTR},
};

#[derive(Default)]
struct Document {
    text: RefCell<Vec<u16>>,
    selection: Cell<TS_SELECTION_ACP>,
    sink: RefCell<Option<ITextStoreACPSink>>,
    readonly: Cell<bool>,
}

impl Document {
    fn text(&self) -> String {
        String::from_utf16_lossy(&self.text.borrow())
    }
}

// Only the document belongs to the test. COM, the TSF manager, edit cookies,
// range arithmetic, notifications and compositions come from Windows.
#[implement(ITextStoreACP)]
struct Store(Rc<Document>);

impl ITextStoreACP_Impl for Store_Impl {
    fn AdviseSink(&self, _: *const GUID, sink: Ref<IUnknown>, _: u32) -> Result<()> {
        self.0.sink.replace(Some(sink.ok()?.cast()?));
        Ok(())
    }
    fn UnadviseSink(&self, _: Ref<IUnknown>) -> Result<()> {
        self.0.sink.take();
        Ok(())
    }
    fn RequestLock(&self, flags: u32) -> Result<HRESULT> {
        let sink = self.0.sink.borrow().clone().ok_or(E_FAIL)?;
        Ok(unsafe { sink.OnLockGranted(TEXT_STORE_LOCK_FLAGS(flags)).into() })
    }
    fn GetStatus(&self) -> Result<TS_STATUS> {
        Ok(TS_STATUS {
            dwDynamicFlags: if self.0.readonly.get() {
                TS_SD_READONLY
            } else {
                0
            },
            ..Default::default()
        })
    }
    fn QueryInsert(&self, start: i32, end: i32, _: u32, a: *mut i32, b: *mut i32) -> Result<()> {
        unsafe {
            *a = start;
            *b = end;
        }
        Ok(())
    }
    fn GetSelection(
        &self,
        _: u32,
        count: u32,
        out: *mut TS_SELECTION_ACP,
        fetched: *mut u32,
    ) -> Result<()> {
        if count == 0 {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *out = self.0.selection.get();
            *fetched = 1;
        }
        Ok(())
    }
    fn SetSelection(&self, n: u32, s: *const TS_SELECTION_ACP) -> Result<()> {
        if n != 1 {
            return Err(E_INVALIDARG.into());
        }
        self.0.selection.set(unsafe { *s });
        Ok(())
    }
    fn GetText(
        &self,
        start: i32,
        end: i32,
        buf: PWSTR,
        cap: u32,
        n: *mut u32,
        run: *mut TS_RUNINFO,
        rc: u32,
        rn: *mut u32,
        next: *mut i32,
    ) -> Result<()> {
        let text = self.0.text.borrow();
        let end = if end == -1 { text.len() } else { end as usize };
        let slice = text.get(start as usize..end).ok_or(TS_E_INVALIDPOS)?;
        let size = if cap == 0 {
            slice.len()
        } else {
            slice.len().min(cap as usize)
        };
        unsafe {
            if cap > 0 {
                ptr::copy_nonoverlapping(slice.as_ptr(), buf.0, size);
            }
            if !n.is_null() {
                *n = size as u32
            }
            if rc > 0 && size > 0 {
                *run = TS_RUNINFO {
                    uCount: size as u32,
                    r#type: TS_RT_PLAIN,
                };
            }
            if !rn.is_null() {
                *rn = u32::from(rc > 0 && size > 0)
            }
            if !next.is_null() {
                *next = start + size as i32
            }
        }
        Ok(())
    }
    fn SetText(&self, _: u32, start: i32, end: i32, buf: &PCWSTR, n: u32) -> Result<TS_TEXTCHANGE> {
        let mut text = self.0.text.borrow_mut();
        let range = start as usize..end as usize;
        if text.get(range.clone()).is_none() {
            return Err(TS_E_INVALIDPOS.into());
        }
        let insert = if n == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(buf.0, n as usize) }
        };
        text.splice(range, insert.iter().copied());
        Ok(TS_TEXTCHANGE {
            acpStart: start,
            acpOldEnd: end,
            acpNewEnd: start + n as i32,
        })
    }
    fn InsertTextAtSelection(
        &self,
        flags: u32,
        txt: &PCWSTR,
        n: u32,
        a: *mut i32,
        b: *mut i32,
        change: *mut TS_TEXTCHANGE,
    ) -> Result<()> {
        let s = self.0.selection.get();
        let query = flags & TS_IAS_QUERYONLY != 0;
        unsafe {
            if !a.is_null() {
                *a = s.acpStart
            }
            if !b.is_null() {
                *b = if query {
                    s.acpEnd
                } else {
                    s.acpStart + n as i32
                }
            }
            if !query {
                let delta = self.SetText(0, s.acpStart, s.acpEnd, txt, n)?;
                if !change.is_null() {
                    *change = delta
                }
            }
        }
        Ok(())
    }
    fn GetEndACP(&self) -> Result<i32> {
        Ok(self.0.text.borrow().len() as i32)
    }
    fn GetActiveView(&self) -> Result<u32> {
        Ok(1)
    }
    fn GetWnd(&self, _: u32) -> Result<HWND> {
        Ok(HWND::default())
    }
    fn GetTextExt(&self, _: u32, _: i32, _: i32, _: *mut RECT, _: *mut BOOL) -> Result<()> {
        Err(TS_E_NOLAYOUT.into())
    }
    fn GetScreenExt(&self, _: u32) -> Result<RECT> {
        Err(TS_E_NOLAYOUT.into())
    }
    fn GetACPFromPoint(&self, _: u32, _: *const POINT, _: u32) -> Result<i32> {
        Err(E_NOTIMPL.into())
    }
    fn GetFormattedText(&self, _: i32, _: i32) -> Result<IDataObject> {
        Err(E_NOTIMPL.into())
    }
    fn GetEmbedded(&self, _: i32, _: *const GUID, _: *const GUID) -> Result<IUnknown> {
        Err(TS_E_NOOBJECT.into())
    }
    fn QueryInsertEmbedded(&self, _: *const GUID, _: *const FORMATETC) -> Result<BOOL> {
        Ok(false.into())
    }
    fn InsertEmbedded(&self, _: u32, _: i32, _: i32, _: Ref<IDataObject>) -> Result<TS_TEXTCHANGE> {
        Err(E_NOTIMPL.into())
    }
    fn InsertEmbeddedAtSelection(
        &self,
        _: u32,
        _: Ref<IDataObject>,
        _: *mut i32,
        _: *mut i32,
        _: *mut TS_TEXTCHANGE,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn RequestSupportedAttrs(&self, _: u32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn RequestAttrsAtPosition(&self, _: i32, _: u32, _: *const GUID, _: u32) -> Result<()> {
        Ok(())
    }
    fn RequestAttrsTransitioningAtPosition(
        &self,
        _: i32,
        _: u32,
        _: *const GUID,
        _: u32,
    ) -> Result<()> {
        Ok(())
    }
    fn FindNextAttrTransition(
        &self,
        _: i32,
        _: i32,
        _: u32,
        _: *const GUID,
        _: u32,
        _: *mut i32,
        _: *mut BOOL,
        _: *mut i32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn RetrieveRequestedAttrs(&self, _: u32, _: *mut TS_ATTRVAL, n: *mut u32) -> Result<()> {
        unsafe { *n = 0 };
        Ok(())
    }
}

fn test_document(
    manager: &ITfThreadMgr,
    client: u32,
) -> Result<(Rc<Document>, ITfDocumentMgr, ITfContext)> {
    let data = Rc::new(Document::default());
    let store: ITextStoreACP = Store(data.clone()).into();
    let mut cookie = 0;
    let mut ctx = None;
    unsafe {
        let doc = manager.CreateDocumentMgr()?;
        doc.CreateContext(client, 0, &store, &mut ctx, &mut cookie)?;
        let ctx = ctx.ok_or(E_FAIL)?;
        doc.Push(&ctx)?;
        manager.SetFocus(&doc)?;
        Ok((data, doc, ctx))
    }
}

// Deliver synthetic keys to the registered sink without focusing a desktop
// window or injecting events into the user's current application.
thread_local! {
    pub(super) static ENDPOINT: RefCell<Option<Endpoint>> = const { RefCell::new(None) };
    pub(super) static EVENTS: Cell<Option<ITfKeyEventSink>> = const { Cell::new(None) };
}

#[test]
fn windows_tsf_composition_and_focus() -> Result<()> {
    let engine = Arc::new(
        xhim_core::Engine::load(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"),
        )
        .unwrap(),
    );
    let server = xhim_engine::Server::local(engine.clone(), None, |_| {}).unwrap();
    ENDPOINT.set(Some(server.endpoint()));
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        {
            let mgr: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)?;
            let mut tid = 0;
            let mut out = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            DllGetClassObject(&CLASS, &IClassFactory::IID, &mut out).ok()?;
            let factory = IClassFactory::from_raw(out);
            factory.LockServer(true)?;
            assert_eq!(crate::DllCanUnloadNow(), S_FALSE);
            factory.LockServer(false)?;
            let service: ITfTextInputProcessor = factory.CreateInstance(None)?;
            service.cast::<ITfTextInputProcessorEx>()?;
            let profiles: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            let name: Vec<_> = "XHIM Test".encode_utf16().collect();
            let token =
                CoRegisterClassObject(&CLASS, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE)?;
            // Windows allocates the foreground keyboard client when activating the
            // manager. A client ID obtained by the application cannot stand in for it.
            profiles.RegisterProfile(
                &CLASS,
                crate::LANG,
                &crate::PROFILE,
                &name,
                &[],
                0,
                Default::default(),
                0,
                true,
                TF_RP_LOCALPROCESS,
            )?;
            profiles.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                crate::LANG,
                &CLASS,
                &crate::PROFILE,
                Default::default(),
                TF_IPPMF_FORPROCESS | TF_IPPMF_DONTCARECURRENTINPUTLANGUAGE,
            )?;
            mgr.cast::<ITfThreadMgrEx>()?
                .ActivateEx(&mut tid, TF_TMAE_NOACTIVATEKEYBOARDLAYOUT)?;
            let (data, doc, ctx) = test_document(&mgr, tid)?;
            let keys: ITfKeystrokeMgr = mgr.cast()?;
            assert_eq!(keys.GetForeground()?, CLASS);
            let events = EVENTS.take().ok_or(E_FAIL)?;
            let bar: ITfLangBarItemMgr = mgr.cast()?;
            let item = bar.GetItem(&GUID_LBI_INPUTMODE).expect("input mode button");
            let mut info = TF_LANGBARITEMINFO::default();
            item.GetInfo(&mut info)?;
            assert_eq!(info.clsidService, CLASS);
            assert_eq!(info.guidItem, GUID_LBI_INPUTMODE);
            let button: ITfLangBarItemButton = item.cast()?;
            let check_mode = |label: &str| -> Result<()> {
                assert_eq!(button.GetText()?.to_string(), label);
                use windows::Win32::{
                    Graphics::Gdi::*,
                    UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO},
                };
                let h = button.GetIcon()?;
                let mut icon = ICONINFO::default();
                GetIconInfo(h, &mut icon)?;
                DestroyIcon(h)?;
                // The tray can use the monochrome AND mask even for a 32-bit icon.
                let mut mask = [0u8; 4096];
                let n = GetBitmapBits(icon.hbmMask, mask.len() as i32, mask.as_mut_ptr().cast());
                DeleteObject(icon.hbmColor.into()).ok()?;
                DeleteObject(icon.hbmMask.into()).ok()?;
                assert!(n > 0);
                assert!(mask[..n as usize].iter().any(|&row| row != 0 && row != 255));
                Ok(())
            };
            check_mode("中")?;
            use windows::Win32::UI::Input::KeyboardAndMouse::*;
            let modifier = |key: Option<VIRTUAL_KEY>| {
                let mut state = [0; 256];
                if let Some(k) = key {
                    state[k.0 as usize] = 0x80;
                }
                SetKeyboardState(&state)
            };
            modifier(None)?;
            let accepts = |ctx: &ITfContext, key: VIRTUAL_KEY| -> Result<bool> {
                Ok(events
                    .OnTestKeyDown(ctx, WPARAM(key.0.into()), LPARAM(1))?
                    .as_bool())
            };
            let press = |key: VIRTUAL_KEY| -> Result<()> {
                let wp = WPARAM(key.0 as usize);
                let lp = LPARAM(1);
                let ctx = mgr.GetFocus()?.GetTop()?;
                assert!(accepts(&ctx, key)?, "test {key:?}");
                assert!(events.OnKeyDown(&ctx, wp, lp)?.as_bool(), "press {key:?}");
                Ok(())
            };
            let type_letters = |text: &str| -> Result<()> {
                for c in text.to_ascii_uppercase().bytes() {
                    press(VIRTUAL_KEY(c as u16))?;
                }
                Ok(())
            };
            let shift_down = || -> Result<()> {
                modifier(Some(VK_SHIFT))?;
                assert!(!accepts(&mgr.GetFocus()?.GetTop()?, VK_SHIFT)?);
                Ok(())
            };
            let shift_up = |tap: bool| -> Result<()> {
                modifier(None)?;
                let ctx = mgr.GetFocus()?.GetTop()?;
                let wp = WPARAM(VK_SHIFT.0 as usize);
                let lp = LPARAM(0xc0000001);
                assert_eq!(events.OnTestKeyUp(&ctx, wp, lp)?.as_bool(), tap);
                if tap {
                    assert!(!events.OnKeyUp(&ctx, wp, lp)?.as_bool());
                }
                Ok(())
            };
            assert!(!accepts(&ctx, VK_SPACE)?);
            modifier(Some(VK_CONTROL))?;
            assert!(!accepts(&ctx, VK_C)?);
            press(VK_SPACE)?;
            modifier(None)?;
            check_mode("英")?;
            assert!(!accepts(&ctx, VK_A)?);
            assert!(!accepts(&ctx, VK_OEM_COMMA)?);
            assert!(!accepts(&ctx, VK_1)?);
            shift_down()?;
            assert!(!accepts(&ctx, VK_A)?);
            shift_up(false)?;
            check_mode("英")?;
            modifier(Some(VK_CONTROL))?;
            press(VK_SPACE)?;
            modifier(None)?;
            check_mode("中")?;
            button.OnClick(TF_LBI_CLK_LEFT, POINT::default(), ptr::null())?;
            check_mode("英")?;
            button.OnClick(TF_LBI_CLK_LEFT, POINT::default(), ptr::null())?;
            check_mode("中")?;
            assert!(accepts(&ctx, VK_A)?);
            assert_eq!(data.text(), "");
            type_letters("uurufa")?;
            assert_eq!(data.text(), "uu'ru'fa");
            assert_eq!(data.selection.get().acpStart, 8);
            press(VK_LEFT)?;
            assert_eq!(data.selection.get().acpStart, 7);
            press(VK_LEFT)?;
            assert_eq!(data.selection.get().acpStart, 5);
            shift_down()?;
            press(VK_LEFT)?;
            press(VK_LEFT)?;
            shift_up(false)?;
            let sel = data.selection.get();
            assert_eq!((sel.acpStart, sel.acpEnd), (3, 5));
            press(VK_BACK)?;
            assert_eq!(data.text(), "uu'fa");
            press(VK_ESCAPE)?;
            assert_eq!(data.text(), "");
            // Keep the same TSF hooks and document alive across engine replacement.
            type_letters("uurufa")?;
            assert_eq!(data.text(), "uu'ru'fa");
            let endpoint = server.endpoint();
            drop(server);
            assert!(
                !events
                    .OnKeyDown(&ctx, WPARAM(VK_A.0.into()), LPARAM(1))?
                    .as_bool()
            );
            assert_eq!(data.text(), "uurufa");
            data.selection.set(TS_SELECTION_ACP {
                acpStart: 0,
                acpEnd: 6,
                ..Default::default()
            });
            assert!(
                !events
                    .OnKeyDown(&ctx, WPARAM(VK_B.0.into()), LPARAM(1))?
                    .as_bool()
            );
            let _replacement = xhim_engine::Server::start(endpoint, engine, None, |_| {}).unwrap();
            type_letters("aidamoxk")?;
            assert_eq!(data.text(), "ai'da'mo'xk");
            press(VK_SPACE)?;
            assert_eq!(data.text(), "AI大模型");
            assert_eq!(data.selection.get().acpStart, 5);
            press(VK_N)?;
            press(VK_ESCAPE)?;
            assert_eq!(data.text(), "AI大模型");
            type_letters("code")?;
            press(VK_RETURN)?;
            assert_eq!(data.text(), "AI大模型code");
            press(VK_A)?;
            press(VK_BACK)?;
            assert_eq!(data.text(), "AI大模型code");
            type_letters("uurufa")?;
            assert!(data.text().ends_with("uu'ru'fa"));
            let (other, doc2, ctx2) = test_document(&mgr, tid)?;
            assert!(!accepts(&ctx2, VK_SPACE)?);
            press(VK_A)?;
            assert_eq!(other.text(), "a");
            assert_eq!(data.text(), "AI大模型codeuurufa");
            press(VK_ESCAPE)?;
            type_letters("nihc")?;
            press(VK_OEM_COMMA)?;
            type_letters("code")?;
            press(VK_OEM_COMMA)?;
            type_letters("aidamoxk")?;
            press(VK_HOME)?;
            for _ in 0..5 {
                press(VK_RIGHT)?;
            }
            shift_down()?;
            for _ in 0..4 {
                press(VK_RIGHT)?;
            }
            shift_up(false)?;
            check_mode("中")?;
            let sel = other.selection.get();
            assert_eq!((sel.acpStart, sel.acpEnd), (6, 11));
            press(VK_2)?;
            assert_eq!(other.text(), "ni'hc,code,ai'da'mo'xk");
            press(VK_SPACE)?;
            assert_eq!(other.text(), "你好，code，AI大模型");
            press(VK_OEM_COMMA)?;
            assert_eq!(other.text(), "你好，code，AI大模型，");
            assert!(!accepts(&ctx2, VK_SPACE)?);
            shift_down()?;
            press(VK_OEM_7)?;
            shift_up(false)?;
            type_letters("nihc")?;
            shift_down()?;
            press(VK_OEM_7)?;
            shift_up(false)?;
            press(VK_SPACE)?;
            press(VK_OEM_PERIOD)?;
            assert_eq!(other.text(), "你好，code，AI大模型，“你好”。");
            type_letters("hello")?;
            press(VK_OEM_COMMA)?;
            shift_down()?;
            shift_up(true)?;
            check_mode("英")?;
            assert!(other.text().ends_with("hello,"));
            assert!(!accepts(&ctx2, VK_OEM_PERIOD)?);
            shift_down()?;
            shift_up(true)?;
            check_mode("中")?;
            type_letters("hello")?;
            press(VK_OEM_PERIOD)?;
            press(VK_RETURN)?;
            assert!(other.text().ends_with("hello,hello."));
            let (money, doc3, ctx3) = test_document(&mgr, tid)?;
            type_letters("uurufa")?;
            assert_eq!(money.text(), "uu'ru'fa");
            ctx3.cast::<ITfContextOwnerCompositionServices>()?
                .TerminateComposition(None)?;
            assert_eq!(money.text(), "uurufa");
            money.selection.set(TS_SELECTION_ACP {
                acpStart: 0,
                acpEnd: 6,
                ..Default::default()
            });
            type_letters("wohxle")?;
            press(VK_F3)?;
            press(VK_1)?;
            press(VK_0)?;
            press(VK_NUMPAD0)?;
            press(VK_F3)?;
            type_letters("yr")?;
            press(VK_1)?;
            assert_eq!(money.text(), "我花了100元");
            money.selection.set(TS_SELECTION_ACP {
                acpStart: 3,
                acpEnd: 6,
                ..Default::default()
            });
            type_letters("ai")?;
            assert_eq!(money.text(), "我花了ai元");
            press(VK_ESCAPE)?;
            assert_eq!(money.text(), "我花了100元");
            let restored = money.selection.get();
            assert_eq!((restored.acpStart, restored.acpEnd), (3, 6));
            money.readonly.set(true);
            let sink = money.sink.borrow().clone().ok_or(E_FAIL)?;
            sink.OnStatusChange(TS_SD_READONLY)?;
            assert!(!accepts(&ctx3, VK_A)?);
            assert!(!accepts(&ctx3, VK_OEM_COMMA)?);
            mgr.SetFocus(None)?;
            doc3.Pop(TF_POPF_ALL)?;
            doc2.Pop(TF_POPF_ALL)?;
            doc.Pop(TF_POPF_ALL)?;
            profiles.UnregisterProfile(
                &CLASS,
                crate::LANG,
                &crate::PROFILE,
                TF_URP_LOCALPROCESS,
            )?;
            CoRevokeClassObject(token)?;
            mgr.Deactivate()?;
        }
        CoUninitialize();
        assert_eq!(crate::LOCKS.load(Ordering::Relaxed), 0);
        assert_eq!(crate::DllCanUnloadNow(), S_OK);
    }
    Ok(())
}
