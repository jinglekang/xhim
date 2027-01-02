mod candidates;
mod context;
#[cfg(target_arch = "x86")]
mod wow64;
use super::*;
use crate::{CLASS, DllGetClassObject};
use std::{ptr, sync::atomic::Ordering};
use windows::{
    Win32::System::Com::*,
    core::{HRESULT, HSTRING, IUnknown, PCWSTR, PWSTR},
};

#[derive(Default)]
struct Document {
    text: RefCell<Vec<u16>>,
    selection: Cell<TS_SELECTION_ACP>,
    sink: RefCell<Option<ITextStoreACPSink>>,
    readonly: Cell<bool>,
    transitory: bool,
    hwnd: Cell<HWND>,
    glyph: Cell<Option<RECT>>,
    field: Cell<Option<RECT>>,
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
            dwStaticFlags: if self.0.transitory {
                TF_SS_TRANSITORY
            } else {
                0
            },
            dwDynamicFlags: if self.0.readonly.get() {
                TS_SD_READONLY
            } else {
                0
            },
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
        Ok(self.0.hwnd.get())
    }
    fn GetTextExt(
        &self,
        _: u32,
        start: i32,
        end: i32,
        rect: *mut RECT,
        clipped: *mut BOOL,
    ) -> Result<()> {
        let glyph = self
            .0
            .glyph
            .get()
            .filter(|_| end - start == 1)
            .ok_or(TS_E_NOLAYOUT)?;
        unsafe {
            *rect = glyph;
            *clipped = false.into();
        }
        Ok(())
    }
    fn GetScreenExt(&self, _: u32) -> Result<RECT> {
        self.0.field.get().ok_or_else(|| TS_E_NOLAYOUT.into())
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
    create_document(manager, client, false)
}

fn create_document(
    manager: &ITfThreadMgr,
    client: u32,
    transitory: bool,
) -> Result<(Rc<Document>, ITfDocumentMgr, ITfContext)> {
    let data = Rc::new(Document {
        transitory,
        ..Default::default()
    });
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
    on_desktop("composition", exercise_tsf)
}

fn on_desktop(name: &str, test: fn(&HSTRING) -> Result<()>) -> Result<()> {
    use windows::Win32::System::StationsAndDesktops::*;
    // Give the hidden input child real focus without touching the user's desktop.
    let name = HSTRING::from(format!("XHIM.Tsf.{name}.{}", std::process::id()));
    let access = DESKTOP_CREATEWINDOW.0
        | DESKTOP_CREATEMENU.0
        | DESKTOP_READOBJECTS.0
        | DESKTOP_WRITEOBJECTS.0;
    let desktop = unsafe { CreateDesktopW(&name, None, None, Default::default(), access, None)? };
    let handle = desktop.0 as isize;
    let result = std::thread::spawn(move || {
        unsafe { SetThreadDesktop(HDESK(handle as _))? };
        test(&name)
    })
    .join();
    let closed = unsafe { CloseDesktop(desktop) };
    result.unwrap()?;
    closed
}

fn active_candidates(mgr: &ITfThreadMgr) -> Result<ITfCandidateListUIElementBehavior> {
    let ui: ITfUIElementMgr = mgr.cast()?;
    unsafe {
        let mut active = [None];
        let mut count = 0;
        ui.EnumUIElements()?.Next(&mut active, &mut count)?;
        active[0].as_ref().ok_or(E_FAIL)?.cast()
    }
}

fn first_page(mgr: &ITfThreadMgr) -> Result<Vec<String>> {
    let choices = active_candidates(mgr)?;
    unsafe {
        let count = choices.GetCount()?.min(xhim_ipc::DEFAULT_PAGE_SIZE as u32);
        (0..count)
            .map(|i| choices.GetString(i).map(|s| s.to_string()))
            .collect()
    }
}

#[cfg(target_arch = "x86")]
fn exercise_tsf(desktop: &HSTRING) -> Result<()> {
    let engine = wow64::Engine::new(desktop)?;
    exercise_service(&engine.endpoint, &engine.preferences(), || engine.start())
}

#[cfg(not(target_arch = "x86"))]
fn exercise_tsf(_: &HSTRING) -> Result<()> {
    let engine = Arc::new(
        xhim_core::Engine::load(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"),
        )
        .unwrap(),
    );
    let endpoint = Endpoint::local().unwrap();
    let preferences = tempfile::tempdir().unwrap();
    exercise_service(&endpoint, preferences.path(), || {
        Ok(xhim_engine::Server::start(
            endpoint.clone(),
            engine.clone(),
            Ok(xhim_core::words::Personal::open(preferences.path()).unwrap()),
            Some(preferences.path()),
            |_| {},
        )
        .unwrap())
    })
}

fn exercise_service<T>(
    endpoint: &Endpoint,
    preferences: &std::path::Path,
    start: impl Fn() -> Result<T>,
) -> Result<()> {
    let server = start()?;
    ENDPOINT.set(Some(endpoint.clone()));
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        {
            let mgr: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None, CLSCTX_INPROC_SERVER)?;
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
            let ime: ITfTextInputProcessorEx = service.cast()?;
            ime.ActivateEx(&mgr, 0, TF_TMAE_SECUREMODE | TF_TMAE_UIELEMENTENABLEDONLY)?;
            assert!(EVENTS.take().is_none());
            // Only secure mode skips activation. UI-only activation must require
            // the thread manager, even when no desktop popup will be used.
            assert!(
                ime.ActivateEx(None, 0, TF_TMAE_UIELEMENTENABLEDONLY)
                    .is_err()
            );
            let profiles: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            // A profile in a different input language would only become active
            // on a later language switch. Match this thread without changing the desktop.
            let lang = profiles
                .cast::<ITfInputProcessorProfiles>()?
                .GetCurrentLanguage()?;
            let name: Vec<_> = "XHIM Test".encode_utf16().collect();
            let token =
                CoRegisterClassObject(&CLASS, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE)?;
            // Windows allocates the foreground keyboard client when activating the
            // manager. A client ID obtained by the application cannot stand in for it.
            profiles.RegisterProfile(
                &CLASS,
                lang,
                &crate::PROFILE,
                &name,
                &[],
                0,
                Default::default(),
                0,
                true,
                TF_RP_LOCALTHREAD,
            )?;
            profiles.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                lang,
                &CLASS,
                &crate::PROFILE,
                Default::default(),
                0,
            )?;
            let tid = mgr.Activate()?;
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
            assert!(
                item.GetTooltipString()?
                    .to_string()
                    .contains("右键打开菜单")
            );
            // A local test editor must not open installed tools. An installed
            // endpoint would display a modal menu on the test desktop.
            if !endpoint.is_installed() {
                assert_eq!(
                    button
                        .OnClick(TF_LBI_CLK_RIGHT, POINT::default(), ptr::null())
                        .unwrap_err()
                        .code(),
                    E_ACCESSDENIED
                );
            }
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
                let lp = LPARAM(0xc0000001u32 as isize);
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
            // No HWND or native caret. First only the search field is laid out,
            // then only nonempty ranges have coordinates on the second monitor.
            let context = ctx.clone();
            let store = data.clone();
            edit::request(&ctx, tid, TF_ES_SYNC | TF_ES_READ, move |ec| {
                let end = context.GetEnd(ec)?;
                store.field.set(Some(RECT {
                    left: -600,
                    right: -200,
                    top: 55,
                    bottom: 115,
                }));
                let anchor = caret::locate(&context, ec, &end).ok_or(E_FAIL)?;
                assert!(anchor.approximate);
                assert_eq!((anchor.rect.left, anchor.rect.top), (-600, 55));
                store.glyph.set(Some(RECT {
                    left: -443,
                    right: -432,
                    top: 61,
                    bottom: 80,
                }));
                let anchor = caret::locate(&context, ec, &end).ok_or(E_FAIL)?;
                assert!(!anchor.approximate);
                assert_eq!((anchor.rect.left, anchor.rect.bottom), (-432, 80));
                assert!(end.IsEmpty(ec)?.as_bool());
                store.field.set(None);
                store.glyph.set(None);
                Ok(())
            })?;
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
            let _replacement = start()?;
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
            let shown = other.text();
            let code = shown
                .strip_prefix("ni'hc,")
                .and_then(|s| s.strip_suffix(",ai'da'mo'xk"))
                .expect("selection must preserve both surrounding clauses");
            assert!(matches!(code, "code" | "co'de"));
            assert_eq!(
                (sel.acpStart, sel.acpEnd),
                (6, 6 + code.encode_utf16().count() as i32)
            );
            // Select the lowercase spelling by its visible number, preserving case.
            let page = first_page(&mgr)?;
            let index = page
                .iter()
                .position(|word| word == "code")
                .unwrap_or_else(|| panic!("code missing from the first page: {page:?}"));
            press(VIRTUAL_KEY(VK_1.0 + index as u16))?;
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
            // A new composition must use the text just committed in this document.
            let (sentence, sentence_doc, sentence_ctx) = test_document(&mgr, tid)?;
            type_letters("dgdg")?;
            press(VK_SPACE)?;
            assert_eq!(sentence.text(), "等等");
            assert_eq!(edit::context(&sentence_ctx, tid)?.as_deref(), Some("等等"));
            type_letters("kj")?;
            assert_eq!(sentence.text(), "等等kj");
            press(VK_SPACE)?;
            assert_eq!(sentence.text(), "等等看");
            let (money, doc3, ctx3) = test_document(&mgr, tid)?;
            sentence_doc.Pop(TF_POPF_ALL)?;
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
            context::exercise(&mgr, tid, press)?;
            context::without_document_text(&mgr, tid, press, accepts)?;
            exercise_hidden_site(&mgr, tid, press)?;
            candidates::exercise(&mgr, tid, &events, preferences)?;
            mgr.SetFocus(None)?;
            doc3.Pop(TF_POPF_ALL)?;
            doc2.Pop(TF_POPF_ALL)?;
            doc.Pop(TF_POPF_ALL)?;
            profiles.UnregisterProfile(&CLASS, lang, &crate::PROFILE, TF_URP_LOCALTHREAD)?;
            CoRevokeClassObject(token)?;
            mgr.Deactivate()?;
        }
        CoUninitialize();
        assert_eq!(crate::LOCKS.load(Ordering::Relaxed), 0);
        assert_eq!(crate::DllCanUnloadNow(), S_OK);
    }
    Ok(())
}

// Explorer's XAML search box focuses an invisible, zero-size child.
fn exercise_hidden_site(
    mgr: &ITfThreadMgr,
    tid: u32,
    press: impl Fn(windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> Result<()>,
) -> Result<()> {
    use windows::{
        Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
        core::w,
    };
    unsafe {
        let frame = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            WS_POPUP | WS_VISIBLE,
            10,
            10,
            800,
            420,
            None,
            None,
            None,
            None,
        )?;
        let site = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            WS_CHILD,
            0,
            0,
            0,
            0,
            Some(frame),
            None,
            None,
            None,
        )?;
        let _ = SetFocus(Some(site));
        assert_eq!(GetFocus(), site);
        assert!(!IsWindowVisible(site).as_bool());
        let (data, doc, ctx) = test_document(mgr, tid)?;
        data.hwnd.set(site);
        data.field.set(Some(RECT {
            left: 310,
            top: 50,
            right: 570,
            bottom: 82,
        }));
        let type_hello = || -> Result<()> {
            for key in [VK_N, VK_I, VK_H, VK_C] {
                press(key)?;
            }
            Ok(())
        };
        type_hello()?;
        assert_eq!(data.text(), "ni'hc");
        let wait_popup = |left: i32| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let mut rect = RECT::default();
            loop {
                if let Ok(hwnd) = FindWindowW(None, w!("行鹤候选"))
                    && IsWindowVisible(hwnd).as_bool()
                    && GetWindowRect(hwnd, &mut rect).is_ok()
                    && rect.left == left
                    && (70..110).contains(&rect.top)
                {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "expected popup at {left}, got {rect:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        wait_popup(310);
        data.glyph.set(Some(RECT {
            left: 347,
            top: 55,
            right: 356,
            bottom: 75,
        }));
        press(VK_LEFT)?;
        wait_popup(356);
        assert_eq!(GetFocus(), site);
        press(VK_ESCAPE)?;
        assert_eq!(data.text(), "");
        // A windowless TSF view can report no HWND at all.
        data.hwnd.set(HWND::default());
        type_hello()?;
        wait_popup(356);
        press(VK_DOWN)?;
        press(VK_UP)?;
        assert_eq!(data.text(), "ni'hc");
        press(VK_SPACE)?;
        assert_eq!(data.text(), "你好");

        // Never anchor a hidden document to a different focused window.
        let foreign = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )?;
        data.hwnd.set(foreign);
        let context = ctx.clone();
        edit::request(&ctx, tid, TF_ES_SYNC | TF_ES_READ, move |ec| {
            assert!(caret::locate(&context, ec, &context.GetEnd(ec)?).is_none());
            Ok(())
        })?;
        mgr.SetFocus(None)?;
        doc.Pop(TF_POPF_ALL)?;
        DestroyWindow(foreign)?;
        DestroyWindow(frame)?;
        Ok(())
    }
}
