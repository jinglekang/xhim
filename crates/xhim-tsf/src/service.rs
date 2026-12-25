mod edit;
mod mode;
#[cfg(test)]
mod tests;
mod words;

use super::{
    Lifetime, LocalService,
    input::{self, Key, Modifiers, Outcome},
    module_path,
    popup::{Panel, Popup},
};
use edit::Pending;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{Foundation::*, UI::TextServices::*},
    core::{BOOL, GUID, Interface, Ref, Result, implement},
};
use xhim_core::Engine;

pub(super) fn shared_model() -> Result<Arc<Engine>> {
    // The DLL can be activated on multiple STA threads in the same host process.
    static MODEL: Mutex<Weak<Engine>> = Mutex::new(Weak::new());
    let mut cached = MODEL.lock().map_err(|_| E_FAIL)?;
    if let Some(engine) = cached.upgrade() {
        return Ok(engine);
    }
    let dir = if cfg!(test) {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../model")
    } else {
        module_path()?.with_file_name("model")
    };
    // A malformed model must not unwind across a COM callback into the host.
    let loaded = std::panic::catch_unwind(|| Engine::load(dir)).map_err(|_| E_FAIL)?;
    let engine = Arc::new(loaded.map_err(|_| E_FAIL)?);
    *cached = Arc::downgrade(&engine);
    Ok(engine)
}

struct State {
    client: u32,
    enabled: Arc<AtomicBool>,
    shift_alone: Cell<bool>,
    updates: mode::Updates,
    busy: Cell<bool>,
    serial: Cell<u64>,
    engine: RefCell<Option<Arc<Engine>>>,
    local: Option<LocalService>,
    dictionary: RefCell<words::Dictionary>,
    pending: RefCell<Option<Pending>>,
    window: RefCell<Option<Popup>>,
    _lifetime: Lifetime,
}

impl State {
    fn new(client: u32, local: Option<&LocalService>) -> Rc<Self> {
        let root = match local {
            Some(service) => Some(service.root.clone()),
            None if cfg!(test) => None,
            None => xhim_core::words::user_dir().ok(),
        };
        Rc::new(Self {
            client,
            enabled: local.map_or_else(|| Arc::new(AtomicBool::new(true)), |s| s.enabled.clone()),
            shift_alone: Cell::new(false),
            updates: mode::Updates::default(),
            busy: Cell::new(false),
            serial: Cell::new(0),
            engine: RefCell::default(),
            local: local.cloned(),
            dictionary: RefCell::new(words::Dictionary::new(root)),
            pending: RefCell::default(),
            window: RefCell::default(),
            _lifetime: Lifetime::new(),
        })
    }

    fn chinese(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn toggle(&self) {
        self.shift_alone.set(false);
        self.enabled.fetch_xor(true, Ordering::Relaxed);
        self.updates.notify();
    }

    fn clear(&self) -> Option<Pending> {
        self.serial.set(self.serial.get().wrapping_add(1));
        let old = self.pending.take();
        if let Ok(window) = self.window.try_borrow()
            && let Some(popup) = window.as_ref()
        {
            popup.hide();
        }
        old
    }

    // Strip display separators in the original document, never in a new context.
    fn dismiss(&self) {
        self.shift_alone.set(false);
        if let Some(old) = self.clear() {
            let ctx = old.ctx.clone();
            let _ = edit::request(&ctx, self.client, TF_ES_READWRITE, move |ec| unsafe {
                let restored = old.restore_keys(ec);
                old.composition.EndComposition(ec)?;
                restored
            });
        }
    }

    fn observe_down(&self, wp: WPARAM, lp: LPARAM) {
        // Observe even keys TSF passes through, such as a letter in English mode.
        if !input::shift(wp.0) || lp.0 & (1 << 30) != 0 {
            self.shift_alone.set(false);
            return;
        }
        let m = Modifiers::current();
        self.shift_alone
            .set(!m.ctrl && !m.other && !self.busy.get());
    }

    fn translate(&self, ctx: &ITfContext, wp: WPARAM) -> Option<Key> {
        if self.busy.get() {
            return None;
        }
        let key = {
            let pending = self.pending.borrow();
            let active = pending.as_ref().filter(|p| p.ctx == *ctx).map(|p| &p.input);
            input::translate(wp.0, Modifiers::current(), self.chinese(), active)?
        };
        (!edit::disabled(ctx)).then_some(key)
    }

    fn dispatch(self: &Rc<Self>, ctx: &ITfContext, key: Key, sync: bool) -> Result<()> {
        if self.busy.get() {
            return Err(E_UNEXPECTED.into());
        }
        if self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.ctx != *ctx)
        {
            self.dismiss();
        }
        if key == Key::Toggle && self.pending.borrow().is_none() {
            self.toggle();
            return Ok(());
        }
        if matches!(key, Key::Type(_)) && self.pending.borrow().is_none() {
            if let Some(local) = &self.local {
                self.engine
                    .replace(Some(local.model.lock().map_err(|_| E_FAIL)?.clone()));
            } else if self.engine.borrow().is_none() {
                self.engine.replace(Some(shared_model()?));
            }
        }
        let state = self.clone();
        let target = ctx.clone();
        let serial = self.serial.get();
        let when = if sync {
            TF_ES_SYNC
        } else {
            TF_ES_ASYNCDONTCARE
        };
        edit::request(ctx, self.client, when | TF_ES_READWRITE, move |ec| {
            if state.serial.get() != serial || state.busy.replace(true) {
                return Err(E_UNEXPECTED.into());
            }
            let result = state.apply(target, ec, key, serial);
            state.busy.set(false);
            result
        })
    }

    fn apply(self: &Rc<Self>, ctx: ITfContext, ec: u32, key: Key, serial: u64) -> Result<()> {
        if let Key::Punctuation(ch) = key
            && self.pending.borrow().is_none()
        {
            return edit::punctuation(&ctx, ec, ch);
        }
        let mut pending = match self.pending.take() {
            Some(p) => p,
            None if matches!(key, Key::Type(_)) => Pending::begin(self, ctx, ec)?,
            None => return Err(E_UNEXPECTED.into()),
        };
        let engine = self.engine.borrow().clone().ok_or(E_FAIL)?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pending.apply(ec, key, &engine)
        }))
        .unwrap_or_else(|_| Err(E_FAIL.into()));
        if result.is_err()
            || (self.serial.get() != serial && matches!(result, Ok(Outcome::Preview)))
        {
            self.clear();
            unsafe {
                let _ = pending.composition.EndComposition(ec);
            }
            return result.map(|_| ());
        }
        let outcome = result?;
        if matches!(outcome, Outcome::Preview) {
            self.pending.replace(Some(pending));
            self.show(ec);
        } else {
            // The host must accept the entire composition before it can be learned.
            if let Outcome::Commit(text) = outcome
                && matches!(key, Key::Pick(_))
                && pending
                    .input
                    .edit
                    .assembled_word(&engine, &pending.input.candidates, &text)
            {
                let saved = self
                    .dictionary
                    .borrow_mut()
                    .learn(pending.input.edit.keys(), &text);
                if let (Some(local), Some(ok)) = (&self.local, saved) {
                    (local.word_update)(ok);
                }
            }
            self.clear();
            if key == Key::Toggle {
                self.toggle();
            }
        }
        Ok(())
    }

    fn show(self: &Rc<Self>, ec: u32) {
        // Host calls can re-enter TSF. Release the borrow before asking for layout.
        let location = self
            .pending
            .borrow()
            .as_ref()
            .and_then(|p| Some((p.ctx.clone(), p.selection.clone()?)));
        let Some((ctx, range)) = location else { return };
        let serial = self.serial.get();
        let Some((caret, hwnd)) = edit::caret_rect(&ctx, ec, &range) else {
            return;
        };
        if serial != self.serial.get() {
            return;
        }
        let panel = self
            .pending
            .borrow()
            .as_ref()
            .map(|p| Panel::from_input(&p.input));
        let Some(panel) = panel else { return };
        let Ok(mut window) = self.window.try_borrow_mut() else {
            return;
        };
        if window.is_none() {
            let owner = Rc::downgrade(self);
            *window = Popup::new(move |key| {
                if let Some(state) = owner.upgrade() {
                    let ctx = state.pending.borrow().as_ref().map(|p| p.ctx.clone());
                    if let Some(ctx) = ctx {
                        let _ = state.dispatch(&ctx, key, false);
                    }
                }
            })
            .ok();
        }
        if let Some(popup) = window.as_ref() {
            let _ = popup.show(panel, caret, hwnd);
            if self.serial.get() != serial {
                popup.hide();
            }
        }
    }
}

#[implement(ITfKeyEventSink, ITfThreadMgrEventSink, ITfThreadFocusSink)]
struct Hooks {
    state: Rc<State>,
}

impl ITfKeyEventSink_Impl for Hooks_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        if !foreground.as_bool() {
            self.state.dismiss();
        }
        Ok(())
    }
    fn OnTestKeyDown(&self, ctx: Ref<ITfContext>, wp: WPARAM, lp: LPARAM) -> Result<BOOL> {
        self.state.observe_down(wp, lp);
        Ok(ctx
            .as_ref()
            .is_some_and(|c| self.state.translate(c, wp).is_some())
            .into())
    }
    fn OnKeyDown(&self, ctx: Ref<ITfContext>, wp: WPARAM, lp: LPARAM) -> Result<BOOL> {
        self.state.observe_down(wp, lp);
        let Some(ctx) = ctx.as_ref() else {
            return Ok(false.into());
        };
        let Some(key) = self.state.translate(ctx, wp) else {
            return Ok(false.into());
        };
        if key == Key::Toggle && lp.0 & (1 << 30) != 0 {
            return Ok(true.into());
        }
        Ok(self.state.dispatch(ctx, key, true).is_ok().into())
    }
    fn OnTestKeyUp(&self, ctx: Ref<ITfContext>, wp: WPARAM, _: LPARAM) -> Result<BOOL> {
        if !input::shift(wp.0) {
            self.state.shift_alone.set(false);
        }
        Ok(
            (self.state.shift_alone.get() && ctx.as_ref().is_some_and(|c| !edit::disabled(c)))
                .into(),
        )
    }
    fn OnKeyUp(&self, ctx: Ref<ITfContext>, wp: WPARAM, _: LPARAM) -> Result<BOOL> {
        if self.state.shift_alone.take()
            && input::shift(wp.0)
            && let Some(ctx) = ctx.as_ref()
            && !edit::disabled(ctx)
        {
            let _ = self.state.dispatch(ctx, Key::Toggle, true);
        }
        // The host received Shift-down and must also see its release.
        Ok(false.into())
    }
    fn OnPreservedKey(&self, _: Ref<ITfContext>, _: *const GUID) -> Result<BOOL> {
        self.state.shift_alone.set(false);
        Ok(false.into())
    }
}

impl ITfThreadMgrEventSink_Impl for Hooks_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnSetFocus(&self, next: Ref<ITfDocumentMgr>, old: Ref<ITfDocumentMgr>) -> Result<()> {
        if next.as_ref() != old.as_ref() {
            self.state.dismiss();
        }
        Ok(())
    }
    fn OnPushContext(&self, _: Ref<ITfContext>) -> Result<()> {
        Ok(())
    }
    fn OnPopContext(&self, ctx: Ref<ITfContext>) -> Result<()> {
        if self
            .state
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| Some(&p.ctx) == ctx.as_ref())
        {
            self.state.dismiss();
        }
        Ok(())
    }
}

impl ITfThreadFocusSink_Impl for Hooks_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        Ok(())
    }
    fn OnKillThreadFocus(&self) -> Result<()> {
        self.state.dismiss();
        Ok(())
    }
}

/// Document and focus notifications live as long as the editor's key sink.
/// The installed keyboard also registers the sink for system key dispatch.
pub struct TextSession {
    source: ITfSource,
    cookies: Vec<u32>,
    events: ITfKeyEventSink,
    state: Rc<State>,
}

impl LocalService {
    /// Bind directly to an editor's TSF thread, independently of the active keyboard.
    pub fn bind(&self, manager: &ITfThreadMgr, client: u32) -> Result<TextSession> {
        TextSession::new(manager, client, Some(self))
    }
}

impl TextSession {
    fn new(manager: &ITfThreadMgr, client: u32, local: Option<&LocalService>) -> Result<Self> {
        let state = State::new(client, local);
        let mut session = Self {
            source: manager.cast()?,
            cookies: Vec::new(),
            events: Hooks {
                state: state.clone(),
            }
            .into(),
            state,
        };
        for id in [ITfThreadMgrEventSink::IID, ITfThreadFocusSink::IID] {
            let cookie = unsafe { session.source.AdviseSink(&id, &session.events)? };
            session.cookies.push(cookie);
        }
        Ok(session)
    }

    pub fn events(&self) -> &ITfKeyEventSink {
        &self.events
    }

    pub fn chinese(&self) -> bool {
        self.state.chinese()
    }
}

impl Drop for TextSession {
    fn drop(&mut self) {
        for &cookie in &self.cookies {
            unsafe {
                let _ = self.source.UnadviseSink(cookie);
            }
        }
        self.state.dismiss();
    }
}

struct Binding {
    mode: Option<mode::Registration>,
    keys: ITfKeystrokeMgr,
    session: TextSession,
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.mode.take();
        unsafe {
            let _ = self.keys.UnadviseKeyEventSink(self.session.state.client);
        }
    }
}

#[implement(ITfTextInputProcessorEx, ITfTextInputProcessor)]
pub(super) struct Processor {
    binding: RefCell<Option<Binding>>,
    _lifetime: Lifetime,
}

impl Processor {
    pub(super) fn new() -> Self {
        Self {
            binding: RefCell::default(),
            _lifetime: Lifetime::new(),
        }
    }
}

impl ITfTextInputProcessor_Impl for Processor_Impl {
    fn Activate(&self, manager: Ref<ITfThreadMgr>, client: u32) -> Result<()> {
        self.ActivateEx(manager, client, 0)
    }
    fn Deactivate(&self) -> Result<()> {
        drop(self.binding.take());
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for Processor_Impl {
    fn ActivateEx(&self, manager: Ref<ITfThreadMgr>, client: u32, flags: u32) -> Result<()> {
        self.Deactivate()?;
        if flags & (TF_TMAE_SECUREMODE | TF_TMAE_UIELEMENTENABLEDONLY) != 0 {
            return Ok(());
        }
        let manager = manager.ok()?;
        let keys: ITfKeystrokeMgr = manager.cast()?;
        let session = TextSession::new(manager, client, None)?;
        unsafe {
            keys.AdviseKeyEventSink(client, session.events(), true)?;
        }
        // Headless TSF hosts may not expose a language bar.
        let mode = mode::Registration::attach(manager, session.state.clone()).ok();
        #[cfg(test)]
        tests::EVENTS.set(Some(session.events().clone()));
        self.binding.replace(Some(Binding {
            mode,
            keys,
            session,
        }));
        Ok(())
    }
}
