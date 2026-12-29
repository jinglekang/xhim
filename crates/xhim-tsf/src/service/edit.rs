mod document_feed;

use super::{Lifetime, State};
use std::{
    cell::RefCell,
    mem::ManuallyDrop,
    ptr,
    rc::{Rc, Weak},
};
use windows::{
    Win32::{
        Foundation::*,
        System::Com::CoTaskMemFree,
        UI::{Input::KeyboardAndMouse::GetFocus, TextServices::*, WindowsAndMessaging::*},
    },
    core::{IUnknown, Interface, Ref, Result, implement},
};
use xhim_ipc::{Preview, Reply};

type Work = Box<dyn FnOnce(u32) -> Result<()>>;

#[implement(ITfEditSession)]
struct Edit {
    work: RefCell<Option<Work>>,
    _lifetime: Lifetime,
}

impl ITfEditSession_Impl for Edit_Impl {
    fn DoEditSession(&self, cookie: u32) -> Result<()> {
        let run = self.work.take().ok_or(E_UNEXPECTED)?;
        run(cookie)
    }
}

pub(super) fn request(
    ctx: &ITfContext,
    client: u32,
    flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    work: impl FnOnce(u32) -> Result<()> + 'static,
) -> Result<()> {
    let edit: ITfEditSession = Edit {
        work: RefCell::new(Some(Box::new(work))),
        _lifetime: Lifetime::new(),
    }
    .into();
    unsafe { ctx.RequestEditSession(client, &edit, flags)?.ok() }
}

fn selection(ctx: &ITfContext, ec: u32) -> Result<ITfRange> {
    let mut selected = [TF_SELECTION::default()];
    let mut count = 0;
    unsafe {
        let result = ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut selected, &mut count);
        let range = ManuallyDrop::take(&mut selected[0].range);
        result?;
        range.filter(|_| count == 1).ok_or_else(|| E_FAIL.into())
    }
}

fn set_selection(ctx: &ITfContext, ec: u32, range: &ITfRange, reverse: bool) -> Result<()> {
    let mut selected = [TF_SELECTION {
        range: ManuallyDrop::new(Some(range.clone())),
        style: TF_SELECTIONSTYLE {
            ase: if reverse { TF_AE_START } else { TF_AE_END },
            fInterimChar: false.into(),
        },
    }];
    unsafe {
        let result = ctx.SetSelection(ec, &selected);
        ManuallyDrop::drop(&mut selected[0].range);
        result
    }
}

pub(super) fn disabled(ctx: &ITfContext) -> bool {
    unsafe {
        if ctx
            .GetStatus()
            .is_ok_and(|s| s.dwDynamicFlags & (TS_SD_READONLY | TS_SD_LOADING) != 0)
        {
            return true;
        }
        if let Ok(mgr) = ctx.cast::<ITfCompartmentMgr>() {
            for id in [
                GUID_COMPARTMENT_KEYBOARD_DISABLED,
                GUID_COMPARTMENT_EMPTYCONTEXT,
            ] {
                if let Ok(value) = mgr.GetCompartment(&id).and_then(|c| c.GetValue())
                    && i32::try_from(&value).is_ok_and(|v| v != 0)
                {
                    return true;
                }
            }
        }
        is_password_field(GetFocus())
    }
}

fn is_password_field(hwnd: HWND) -> bool {
    unsafe {
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]).to_ascii_lowercase();
        class
            .split('.')
            .any(|part| part == "edit" || part.starts_with("richedit"))
            && GetWindowLongW(hwnd, GWL_STYLE) & ES_PASSWORD != 0
    }
}

fn protected(ctx: &ITfContext, ec: u32, range: &ITfRange) -> bool {
    unsafe {
        let scope = ctx
            .GetAppProperty(&GUID_PROP_INPUTSCOPE)
            .and_then(|p| p.GetValue(ec, range))
            .and_then(|v| IUnknown::try_from(&v))
            .and_then(|v| v.cast::<ITfInputScope>());
        let scope = match scope {
            Ok(scope) => scope,
            Err(error) => return error.code() == E_ACCESSDENIED,
        };
        let mut ptr = ptr::null_mut();
        let mut size = 0;
        let scopes = scope.GetInputScopes(&mut ptr, &mut size);
        if scopes.is_err() || size == 0 {
            // A successful empty list is unmarked, even with a null array.
            CoTaskMemFree(Some(ptr.cast()));
            return scopes.is_err();
        }
        if ptr.is_null() {
            return true;
        }
        let private = std::slice::from_raw_parts(ptr, size as usize)
            .iter()
            .any(|s| {
                matches!(
                    *s,
                    IS_PASSWORD
                        | IS_PRIVATE
                        | IS_NUMERIC_PASSWORD
                        | IS_NUMERIC_PIN
                        | IS_ALPHANUMERIC_PIN
                        | IS_ALPHANUMERIC_PIN_SET
                )
            });
        CoTaskMemFree(Some(ptr.cast()));
        private
    }
}

// Missing optional TSF features are common. A permission denial, however,
// must never be retried through another API.
fn optional<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.code() == E_ACCESSDENIED => Err(err),
        Err(_) => Ok(None),
    }
}

// A transitory extension can expose a composition-only document. Its parent
// has a separate text store and requires its own read cookie.
fn parent_document(ctx: &ITfContext) -> Result<ITfContext> {
    unsafe {
        let compartments = ctx.GetDocumentMgr()?.cast::<ITfCompartmentMgr>()?;
        let value = compartments
            .GetCompartment(&GUID_COMPARTMENT_TRANSITORYEXTENSION_PARENT)?
            .GetValue()?;
        IUnknown::try_from(&value)?
            .cast::<ITfDocumentMgr>()?
            .GetTop()
    }
}

fn preceding(range: &ITfRange, ec: u32) -> Result<String> {
    let mut buf = [0; xhim_ipc::CONTEXT_UNITS];
    let mut count = 0;
    let mut shifted = 0;
    unsafe {
        let before = range.Clone()?;
        before.Collapse(ec, TF_ANCHOR_START)?;
        before.ShiftStart(ec, -(buf.len() as i32), &mut shifted, ptr::null())?;
        if shifted == 0 {
            return Ok(String::new());
        }
        before.GetText(ec, 0, &mut buf, &mut count)?;
    }
    let text = buf
        .get(..count as usize)
        .filter(|s| !s.is_empty())
        .ok_or(E_FAIL)?;
    Ok(String::from_utf16_lossy(text))
}

// None means the range could not supply text. A successful empty range in
// a full document is meaningful, even if an IMM editor still has old text.
fn read_document(ctx: &ITfContext, client: u32) -> Result<Option<String>> {
    let output = Rc::new(RefCell::new(None));
    let result = output.clone();
    let target = ctx.clone();
    request(ctx, client, TF_ES_READ | TF_ES_SYNC, move |ec| {
        let range = selection(&target, ec)?;
        if protected(&target, ec, &range) {
            return Err(E_ACCESSDENIED.into());
        }
        result.replace(Some(optional(preceding(&range, ec))?));
        Ok(())
    })?;
    output.take().ok_or_else(|| E_FAIL.into())
}

pub(super) fn context(ctx: &ITfContext, client: u32) -> Result<Option<String>> {
    let focus = unsafe { GetFocus() };
    if is_password_field(focus) {
        return Err(E_ACCESSDENIED.into());
    }
    let temporary = optional(unsafe { ctx.GetStatus() })?
        .is_some_and(|s| s.dwStaticFlags & TF_SS_TRANSITORY != 0);
    let mut text = read_document(ctx, client)?;
    if temporary {
        // Some transitory stores supply real text themselves.
        text = text.filter(|s| !s.is_empty());
        if let Some(parent) = optional(parent_document(ctx))?
            && parent != *ctx
            && unsafe { parent.GetStatus()? }.dwStaticFlags & TF_SS_TRANSITORY == 0
        {
            if disabled(&parent) {
                return Err(E_ACCESSDENIED.into());
            }
            text = read_document(&parent, client)?.or(text);
        }
    }
    if text.is_none() && !focus.is_invalid() {
        // Calling the editor under a TSF edit lock can re-enter its text store.
        let view = unsafe { ctx.GetActiveView().and_then(|view| view.GetWnd()) };
        if view.is_ok_and(|owner| owner == focus) {
            text = document_feed::preceding(focus);
        }
    }
    if unsafe { GetFocus() } != focus {
        return Err(E_FAIL.into());
    }
    Ok(text)
}

pub(super) fn punctuation(ctx: &ITfContext, ec: u32, text: &str) -> Result<()> {
    let range = selection(ctx, ec)?;
    if protected(ctx, ec, &range) {
        return Err(E_ACCESSDENIED.into());
    }
    unsafe {
        range.SetText(ec, 0, &text.encode_utf16().collect::<Vec<_>>())?;
        range.Collapse(ec, TF_ANCHOR_END)?;
        set_selection(ctx, ec, &range, false)
    }
}

#[implement(ITfCompositionSink, ITfTextEditSink, ITfTextLayoutSink)]
struct Watch {
    owner: Weak<State>,
    serial: u64,
    _lifetime: Lifetime,
}

impl ITfCompositionSink_Impl for Watch_Impl {
    fn OnCompositionTerminated(&self, ec: u32, _: Ref<ITfComposition>) -> Result<()> {
        if let Some(owner) = self.owner.upgrade()
            && owner.serial.get() == self.serial
            && let Some(old) = owner.clear()
        {
            owner.history.borrow_mut().remove(&old.ctx);
            old.restore_keys(ec)?;
        }
        Ok(())
    }
}

impl ITfTextLayoutSink_Impl for Watch_Impl {
    fn OnLayoutChange(
        &self,
        ctx: Ref<ITfContext>,
        code: TfLayoutCode,
        _: Ref<ITfContextView>,
    ) -> Result<()> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(());
        };
        let serial = self.serial;
        if code != TF_LC_CHANGE || owner.serial.get() != serial || owner.busy.get() {
            return Ok(());
        }
        owner.refresh_location(ctx.ok()?, TF_ES_READ | TF_ES_ASYNC);
        Ok(())
    }
}

impl ITfTextEditSink_Impl for Watch_Impl {
    fn OnEndEdit(&self, ctx: Ref<ITfContext>, ec: u32, record: Ref<ITfEditRecord>) -> Result<()> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(());
        };
        if owner.serial.get() != self.serial || owner.busy.get() {
            return Ok(());
        }
        let expected = owner
            .pending
            .borrow()
            .as_ref()
            .and_then(|p| p.selection.clone());
        unsafe {
            if let Some(expected) = expected
                && record.ok()?.GetSelectionStatus()?.as_bool()
                && let Ok(actual) = selection(ctx.ok()?, ec)
                && (!actual
                    .IsEqualStart(ec, &expected, TF_ANCHOR_START)?
                    .as_bool()
                    || !actual.IsEqualEnd(ec, &expected, TF_ANCHOR_END)?.as_bool())
            {
                owner.dismiss();
            }
        }
        Ok(())
    }
}

pub(super) struct Pending {
    pub ctx: ITfContext,
    pub composition: ITfComposition,
    pub preview: Preview,
    pub selection: Option<ITfRange>,
    original: Vec<u16>,
    subscriptions: Vec<(ITfSource, u32)>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        for (source, cookie) in self.subscriptions.drain(..) {
            unsafe {
                let _ = source.UnadviseSink(cookie);
            }
        }
    }
}

impl Pending {
    pub fn begin(owner: &Rc<State>, ctx: ITfContext, ec: u32) -> Result<Self> {
        let range = selection(&ctx, ec)?;
        if protected(&ctx, ec, &range) {
            return Err(E_ACCESSDENIED.into());
        }
        unsafe {
            // Bound the copy needed to restore a selected string on Esc.
            let mut original = Vec::new();
            if !range.IsEmpty(ec)?.as_bool() {
                original.resize(4097, 0);
                let mut n = 0;
                range.GetText(ec, 0, &mut original, &mut n)?;
                if n as usize == original.len() {
                    return Err(E_BOUNDS.into());
                }
                original.truncate(n as usize);
            }
            let watch: ITfCompositionSink = Watch {
                owner: Rc::downgrade(owner),
                serial: owner.serial.get(),
                _lifetime: Lifetime::new(),
            }
            .into();
            let composition = ctx
                .cast::<ITfContextComposition>()?
                .StartComposition(ec, &range, &watch)?;
            let mut subscriptions = Vec::new();
            if let Ok(source) = ctx.cast::<ITfSource>() {
                for id in [ITfTextEditSink::IID, ITfTextLayoutSink::IID] {
                    if let Ok(cookie) = source.AdviseSink(&id, &watch) {
                        subscriptions.push((source.clone(), cookie));
                    }
                }
            }
            Ok(Self {
                ctx,
                composition,
                preview: Preview::default(),
                original,
                subscriptions,
                selection: None,
            })
        }
    }

    // An application can replace the composition before notifying us. Only strip
    // our own separators when the old range still contains exactly our preview.
    pub fn restore_keys(&self, ec: u32) -> Result<()> {
        let preview = &self.preview.text;
        let keys = &self.preview.keys;
        if preview != keys {
            unsafe {
                let range = self.composition.GetRange()?;
                let mut buf = vec![0; preview.len() + 1];
                let mut n = 0;
                range.GetText(ec, 0, &mut buf, &mut n)?;
                if buf[..n as usize].iter().copied().eq(preview.encode_utf16()) {
                    range.SetText(ec, 0, &keys.encode_utf16().collect::<Vec<_>>())?;
                }
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, ec: u32, reply: Reply) -> Result<bool> {
        unsafe {
            let range = self.composition.GetRange()?;
            match reply {
                Reply::Commit { text, .. } => {
                    range.SetText(ec, 0, &text.encode_utf16().collect::<Vec<_>>())?;
                    range.Collapse(ec, TF_ANCHOR_END)?;
                }
                Reply::Cancel => range.SetText(ec, 0, &self.original)?,
                Reply::Saved => return Err(E_UNEXPECTED.into()),
                Reply::Preview(display) => {
                    if !(1..=xhim_ipc::MAX_PAGE_SIZE).contains(&display.page_size) {
                        return Err(E_UNEXPECTED.into());
                    }
                    if self.preview.text != display.text {
                        range.SetText(ec, 0, &display.text.encode_utf16().collect::<Vec<_>>())?;
                    }
                    let visible = &display.selection;
                    let caret = self.composition.GetRange()?;
                    let mut moved = 0;
                    caret.Collapse(ec, TF_ANCHOR_END)?;
                    let n = display.text.encode_utf16().count() as i32;
                    caret.ShiftStart(ec, visible.start as i32 - n, &mut moved, ptr::null())?;
                    caret.ShiftEnd(ec, visible.end as i32 - n, &mut moved, ptr::null())?;
                    set_selection(&self.ctx, ec, &caret, display.reverse)?;
                    self.selection = Some(caret);
                    self.preview = display;
                    return Ok(true);
                }
            }
            set_selection(&self.ctx, ec, &range, false)?;
            self.composition.EndComposition(ec)?;
            Ok(false)
        }
    }
}
