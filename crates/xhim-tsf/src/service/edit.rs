use super::{
    Lifetime, State,
    input::{Input, Key, Outcome},
};
use std::{
    cell::RefCell,
    mem::ManuallyDrop,
    ptr,
    rc::{Rc, Weak},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::ClientToScreen,
        System::Com::CoTaskMemFree,
        UI::{Input::KeyboardAndMouse::GetFocus, TextServices::*, WindowsAndMessaging::*},
    },
    core::{BOOL, IUnknown, Interface, Ref, Result, implement},
};
use xhim_core::{ChinesePunctuation, Engine};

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
        let hwnd = GetFocus();
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len]).to_ascii_lowercase();
        (class == "edit" || class.starts_with("richedit"))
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
        let Ok(scope) = scope else { return false };
        let mut ptr = ptr::null_mut();
        let mut size = 0;
        if scope.GetInputScopes(&mut ptr, &mut size).is_err() || ptr.is_null() {
            return false;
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

fn preceding(range: &ITfRange, ec: u32) -> Result<String> {
    let mut buf = [0; 128];
    let mut count = 0;
    let mut shifted = 0;
    unsafe {
        let before = range.Clone()?;
        before.Collapse(ec, TF_ANCHOR_START)?;
        before.ShiftStart(ec, -128, &mut shifted, ptr::null())?;
        before.GetText(ec, 0, &mut buf, &mut count)?;
    }
    Ok(String::from_utf16_lossy(&buf[..count as usize]))
}

pub(super) fn punctuation(ctx: &ITfContext, ec: u32, ch: char) -> Result<()> {
    let range = selection(ctx, ec)?;
    if protected(ctx, ec, &range) {
        return Err(E_ACCESSDENIED.into());
    }
    let before = if matches!(ch, '"' | '\'' | '.' | ':') {
        preceding(&range, ec).unwrap_or_default()
    } else {
        String::new()
    };
    // Standalone digits go straight to the editor. Keep a decimal point or
    // time separator usable even before the next digit is available.
    let text = match ch {
        '.' if before.ends_with(|c: char| c.is_ascii_digit()) => ".",
        ':' if before.ends_with(|c: char| c.is_ascii_digit()) => ":",
        _ => ChinesePunctuation::after(&before)
            .convert(ch)
            .ok_or(E_INVALIDARG)?,
    };
    unsafe {
        range.SetText(ec, 0, &text.encode_utf16().collect::<Vec<_>>())?;
        range.Collapse(ec, TF_ANCHOR_END)?;
        set_selection(ctx, ec, &range, false)
    }
}

pub(super) fn caret_rect(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Option<(RECT, HWND)> {
    unsafe {
        let view = ctx.GetActiveView().ok()?;
        let hwnd = view.GetWnd().unwrap_or_else(|_| GetFocus());
        // A hidden document can still receive composition updates. Its topmost
        // candidate window must not appear over an unrelated foreground app.
        if !hwnd.is_invalid() && !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut rect = RECT::default();
        let mut clipped = BOOL::default();
        if view.GetTextExt(ec, range, &mut rect, &mut clipped).is_ok() && rect.bottom > rect.top {
            return Some((rect, hwnd));
        }
        let mut pt = POINT::default();
        if GetCaretPos(&mut pt).is_ok() && ClientToScreen(GetFocus(), &mut pt).as_bool() {
            return Some((
                RECT {
                    left: pt.x,
                    right: pt.x,
                    top: pt.y,
                    bottom: pt.y + 20,
                },
                hwnd,
            ));
        }
        let bounds = view.GetScreenExt().ok()?;
        Some((
            RECT {
                bottom: bounds.top + 22,
                ..bounds
            },
            hwnd,
        ))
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
        // Some hosts only know the caret rectangle after the write lock is released.
        let _ = request(
            ctx.ok()?,
            owner.client,
            TF_ES_READ | TF_ES_ASYNC,
            move |ec| {
                if owner.serial.get() == serial && !owner.busy.get() {
                    owner.show(ec);
                }
                Ok(())
            },
        );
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
    pub input: Input,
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
            let mut input = Input::default();
            input.context = preceding(&range, ec).unwrap_or_default();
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
                input,
                original,
                subscriptions,
                selection: None,
            })
        }
    }

    // An application can replace the composition before notifying us. Only strip
    // our own separators when the old range still contains exactly our preview.
    pub fn restore_keys(&self, ec: u32) -> Result<()> {
        let preview = &self.input.display.text;
        let keys = self.input.edit.keys();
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

    // Returns false once the host owns the committed text again.
    pub fn apply(&mut self, ec: u32, key: Key, engine: &Engine) -> Result<bool> {
        let previous = self.input.display.text.clone();
        let outcome = self.input.apply(key, engine);
        unsafe {
            let range = self.composition.GetRange()?;
            match outcome {
                Outcome::Commit(text) => {
                    range.SetText(ec, 0, &text.encode_utf16().collect::<Vec<_>>())?;
                    range.Collapse(ec, TF_ANCHOR_END)?;
                }
                Outcome::Cancel => range.SetText(ec, 0, &self.original)?,
                Outcome::Preview => {
                    let display = &self.input.display;
                    if previous != display.text {
                        range.SetText(ec, 0, &display.text.encode_utf16().collect::<Vec<_>>())?;
                    }
                    let span = self.input.edit.selection();
                    let visible = display.selection(span.clone());
                    let caret = self.composition.GetRange()?;
                    let mut moved = 0;
                    caret.Collapse(ec, TF_ANCHOR_END)?;
                    let n = display.text.len() as i32;
                    caret.ShiftStart(ec, visible.start as i32 - n, &mut moved, ptr::null())?;
                    caret.ShiftEnd(ec, visible.end as i32 - n, &mut moved, ptr::null())?;
                    set_selection(
                        &self.ctx,
                        ec,
                        &caret,
                        span.start == self.input.cursor && !span.is_empty(),
                    )?;
                    self.selection = Some(caret);
                    return Ok(true);
                }
            }
            set_selection(&self.ctx, ec, &range, false)?;
            self.composition.EndComposition(ec)?;
            Ok(false)
        }
    }
}
