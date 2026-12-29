mod actions;
mod candidates;
mod caret;
mod edit;
mod history;
mod mode;
mod startup;
#[cfg(test)]
mod tests;

use super::{
    Lifetime, LocalService,
    input::{self, Key, Modifiers},
    module_path,
};
use edit::Pending;
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{Foundation::*, UI::TextServices::*},
    core::{BOOL, GUID, Interface, Ref, Result, implement},
};
use xhim_ipc::{Connection, ContextSource, Endpoint, Frontend, Reply, Request};

struct State {
    client: u32,
    enabled: Arc<AtomicBool>,
    shift_alone: Cell<bool>,
    updates: mode::Updates,
    busy: Cell<bool>,
    serial: Cell<u64>,
    endpoint: OnceCell<Endpoint>,
    startup: startup::Startup,
    pipe: RefCell<Option<Connection>>,
    pending: RefCell<Option<Pending>>,
    history: RefCell<history::History>,
    actions: OnceCell<actions::Actions>,
    revision: Cell<usize>,
    location: Cell<Option<caret::Anchor>>,
    ui: ITfUIElementMgr,
    list: RefCell<Option<windows::core::ComObject<candidates::List>>>,
    _lifetime: Lifetime,
}

impl State {
    fn new(client: u32, local: Option<&LocalService>, ui: ITfUIElementMgr) -> Rc<Self> {
        let endpoint = OnceCell::new();
        if let Some(service) = local {
            let _ = endpoint.set(service.endpoint.clone());
        }
        #[cfg(test)]
        if let Some(test) = tests::ENDPOINT.with(|e| e.borrow().clone()) {
            let _ = endpoint.set(test);
        }
        Rc::new(Self {
            client,
            enabled: local.map_or_else(|| Arc::new(AtomicBool::new(true)), |s| s.enabled.clone()),
            shift_alone: Cell::new(false),
            updates: mode::Updates::default(),
            busy: Cell::new(false),
            serial: Cell::new(0),
            endpoint,
            startup: startup::Startup::default(),
            pipe: RefCell::default(),
            pending: RefCell::default(),
            history: RefCell::default(),
            actions: OnceCell::new(),
            revision: Cell::new(0),
            location: Cell::new(None),
            ui,
            list: RefCell::default(),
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
        self.location.take();
        self.pipe.take();
        let pending = self.pending.take();
        self.end_list();
        pending
    }

    // Strip display separators in the original document, never in a new context.
    fn dismiss(&self) {
        self.shift_alone.set(false);
        if let Some(old) = self.clear() {
            self.history.borrow_mut().remove(&old.ctx);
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
            let active = pending
                .as_ref()
                .filter(|p| p.ctx == *ctx)
                .map(|p| p.preview.digits);
            let key = input::translate(wp.0, Modifiers::current(), self.chinese(), active)?;
            if active == Some(false)
                && (0x36..=0x39).contains(&wp.0)
                && matches!(key, Key::Type('6'..='9'))
                && self
                    .list
                    .borrow()
                    .as_ref()
                    .is_some_and(|list| list.has_shortcut(wp.0 - 0x31))
            {
                Key::Pick(wp.0 - 0x31)
            } else {
                key
            }
        };
        if edit::disabled(ctx) {
            self.history.borrow_mut().remove(ctx);
            return None;
        }
        Some(key)
    }

    fn endpoint(&self) -> Result<&Endpoint> {
        if self.endpoint.get().is_none() {
            let path = module_path()?.with_file_name("xhim-engine.exe");
            let _ = self
                .endpoint
                .set(Endpoint::installed(path).map_err(|_| E_FAIL)?);
        }
        self.endpoint.get().ok_or_else(|| E_FAIL.into())
    }

    fn begin(self: &Rc<Self>, ctx: &ITfContext, key: Key) -> Result<Connection> {
        let (actual, source) = edit::context(ctx, self.client)?;
        let context = self.history.borrow_mut().resolve(ctx, actual.as_deref());
        let source = if actual.is_some() {
            source
        } else if context.is_empty() {
            ContextSource::None
        } else {
            ContextSource::History
        };
        if self.actions.get().is_none() {
            let _ = self.actions.set(actions::Actions::new(self)?);
        }
        let target = self.actions.get().ok_or(E_FAIL)?.hwnd.0 as isize;
        let mut pipe = self.startup.connect(self.endpoint()?).map_err(|_| E_FAIL)?;
        pipe.send(&Request::Begin {
            context,
            frontend: Some(Frontend {
                tsf: env!("CARGO_PKG_VERSION").into(),
                source,
            }),
            key,
            target,
        })
        .map_err(|_| E_FAIL)?;
        Ok(pipe)
    }

    fn dispatch(self: &Rc<Self>, ctx: &ITfContext, key: Key) -> Result<()> {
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
        self.busy.set(true);
        let key = self
            .list
            .borrow()
            .as_ref()
            .map_or(key, |list| list.route(key));
        let result = self.process(ctx, key);
        if result.is_ok() {
            self.publish();
        }
        self.busy.set(false);
        if result.is_ok()
            && self
                .list
                .borrow()
                .as_ref()
                .is_some_and(|list| list.native.get())
        {
            let retry = self.location.get().is_none_or(|a| a.approximate);
            self.present();
            if retry {
                // Do not queue speculative reads ahead of a later commit or cancel.
                self.refresh_location(ctx, TF_ES_SYNC | TF_ES_READ);
            }
        } else if result.is_err() {
            self.history.borrow_mut().remove(ctx);
            // The old pipe may have gone away during an update. Restore raw
            // keys and let the application handle the unprocessed keystroke.
            if self.pending.borrow().is_some()
                && let Some(endpoint) = self.endpoint.get()
            {
                let _ = self.startup.warm(endpoint);
            }
            self.dismiss();
        }
        result
    }

    fn process(self: &Rc<Self>, ctx: &ITfContext, key: Key) -> Result<()> {
        let serial = self.serial.get();
        // No TSF edit lock is held while waiting for the engine.
        let mut pipe = if let Some(mut pipe) = self.pipe.take() {
            pipe.send(&Request::Key(key)).map_err(|_| E_FAIL)?;
            pipe
        } else {
            self.begin(ctx, key)?
        };
        let reply: Reply = pipe.receive(None).map_err(|_| E_FAIL)?;
        if serial != self.serial.get() {
            return Err(E_UNEXPECTED.into());
        }
        let committed = match &reply {
            Reply::Commit { text, .. } => Some(text.clone()),
            _ => None,
        };
        let learn = matches!(reply, Reply::Commit { learn: true, .. });
        self.revision.set(self.revision.get().wrapping_add(1));
        let state = self.clone();
        let target = ctx.clone();
        edit::request(ctx, self.client, TF_ES_SYNC | TF_ES_READWRITE, move |ec| {
            if state.serial.get() != serial {
                return Err(E_UNEXPECTED.into());
            }
            if matches!(key, Key::Punctuation(_)) {
                let Reply::Commit { text, .. } = reply else {
                    return Err(E_UNEXPECTED.into());
                };
                return edit::punctuation(&target, ec, &text);
            }
            let mut pending = match state.pending.take() {
                Some(p) => p,
                None if matches!(key, Key::Type(_)) => Pending::begin(&state, target, ec)?,
                None => return Err(E_UNEXPECTED.into()),
            };
            match pending.apply(ec, reply) {
                Ok(true) if state.serial.get() == serial => {
                    state.pending.replace(Some(pending));
                    state.locate(ec);
                }
                Ok(false) => {
                    state.clear();
                    if key == Key::Toggle {
                        state.toggle();
                    }
                }
                result => {
                    state.clear();
                    unsafe {
                        let _ = pending.restore_keys(ec);
                        let _ = pending.composition.EndComposition(ec);
                    }
                    result?;
                }
            }
            Ok(())
        })?;
        // A prediction is not a commit until the host accepted the entire edit.
        if let Some(text) = committed {
            self.history.borrow_mut().commit(ctx, &text);
        }
        if learn {
            if pipe.send(&Request::Learn).is_ok() {
                let _ = pipe.receive::<Reply>(None);
            }
        } else if self.pending.borrow().is_some() && self.serial.get() == serial {
            self.pipe.replace(Some(pipe));
        }
        Ok(())
    }

    fn locate(&self, ec: u32) {
        let location = self
            .pending
            .borrow()
            .as_ref()
            .and_then(|p| Some((p.ctx.clone(), p.selection.clone()?)));
        let Some((ctx, range)) = location else { return };
        self.location.set(caret::locate(&ctx, ec, &range));
    }

    fn present(&self) {
        if let Some(list) = self.list.borrow().as_ref()
            && list.native.get()
            && let Some(caret::Anchor { rect: r, hwnd, .. }) = self.location.get()
            && let Some(pipe) = self.pipe.borrow_mut().as_mut()
        {
            list.visible.set(
                pipe.send(&Request::Show {
                    rect: [r.left, r.top, r.right, r.bottom],
                    owner: hwnd.0 as isize,
                    revision: self.revision.get(),
                })
                .is_ok(),
            );
        }
    }

    // Some hosts lay out the updated composition only after releasing the write lock.
    // Never apply an old position to a newer keystroke or another document.
    fn refresh_location(self: &Rc<Self>, ctx: &ITfContext, flags: TF_CONTEXT_EDIT_CONTEXT_FLAGS) {
        let serial = self.serial.get();
        let revision = self.revision.get();
        let owner = Rc::downgrade(self);
        let _ = edit::request(ctx, self.client, flags, move |ec| {
            if let Some(owner) = owner.upgrade()
                && owner.serial.get() == serial
                && owner.revision.get() == revision
                && !owner.busy.get()
            {
                owner.busy.set(true);
                owner.locate(ec);
                owner.busy.set(false);
                owner.present();
            }
            Ok(())
        });
    }
}

#[implement(ITfKeyEventSink, ITfThreadMgrEventSink, ITfThreadFocusSink)]
struct Hooks {
    state: Rc<State>,
}

impl ITfKeyEventSink_Impl for Hooks_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        if !foreground.as_bool() {
            self.state.history.borrow_mut().suspend();
            self.state.dismiss();
        }
        Ok(())
    }
    fn OnTestKeyDown(&self, ctx: Ref<ITfContext>, wp: WPARAM, lp: LPARAM) -> Result<BOOL> {
        self.state.observe_down(wp, lp);
        let Some(ctx) = ctx.as_ref() else {
            return Ok(false.into());
        };
        let handled = self.state.translate(ctx, wp).is_some();
        if !handled && !self.state.busy.get() {
            self.state.history.borrow_mut().passed(ctx, wp.0, lp.0);
        }
        Ok(handled.into())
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
        Ok(self.state.dispatch(ctx, key).is_ok().into())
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
            let _ = self.state.dispatch(ctx, Key::Toggle);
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
        if let Some(ctx) = ctx.as_ref() {
            self.state.history.borrow_mut().remove(ctx);
        }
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
        self.state.history.borrow_mut().suspend();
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
        let state = State::new(client, local, manager.cast()?);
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
        if flags & TF_TMAE_SECUREMODE != 0 {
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
        if let Ok(endpoint) = session.state.endpoint() {
            let _ = session.state.startup.warm(endpoint);
        }
        self.binding.replace(Some(Binding {
            mode,
            keys,
            session,
        }));
        Ok(())
    }
}
