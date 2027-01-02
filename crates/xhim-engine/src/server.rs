use crate::input::{self, Input, Outcome};
use crate::popup::{Panel, Popup};
use crate::settings::Source;
use std::{
    cell::Cell,
    io::{self, ErrorKind},
    path::Path,
    rc::Rc,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    System::{
        StationsAndDesktops::{GetThreadDesktop, HDESK, SetThreadDesktop},
        Threading::GetCurrentThreadId,
    },
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW},
};
use xhim_core::{
    Engine,
    words::{Personal, PersonalError},
};
use xhim_ipc::{
    ACTION, Connection, Endpoint, Key, Listener, NEXT, PREVIOUS, Preview, REFRESH_WORDS, Reply,
    Request, Status, Stop,
};

struct Runtime {
    model: Mutex<Arc<Engine>>,
    settings: Option<Source>,
    personal: Result<Arc<Personal>, PersonalError>,
    word_update: Arc<dyn Fn(bool) + Send + Sync>,
}

pub struct Server {
    endpoint: Endpoint,
    runtime: Arc<Runtime>,
    stop: Stop,
    listener: Option<JoinHandle<io::Result<()>>>,
}

impl Server {
    pub fn start(
        endpoint: Endpoint,
        model: Arc<Engine>,
        personal: Result<Arc<Personal>, PersonalError>,
        settings_root: Option<&Path>,
        word_update: impl Fn(bool) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (mut listener, stop) = Listener::bind(endpoint.clone())?;
        let runtime = Arc::new(Runtime {
            model: Mutex::new(model),
            settings: settings_root.map(Source::new),
            personal,
            word_update: Arc::new(word_update),
        });
        // A trial editor can live on an isolated desktop. Keep its popups there too.
        let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
            .map_err(io::Error::other)?
            .0 as isize;
        let shared = runtime.clone();
        let shutdown = stop.clone();
        let installed = endpoint.is_installed();
        let handle = thread::Builder::new().spawn(move || {
            // Drain outstanding compositions (including dictionary writes) before exit.
            thread::scope(|scope| {
                let result = loop {
                    let pipe = match listener.accept() {
                        Ok(pipe) => pipe,
                        Err(e) if e.kind() == ErrorKind::Interrupted => break Ok(()),
                        Err(e) => break Err(e),
                    };
                    let runtime = shared.clone();
                    let stop = shutdown.clone();
                    // A blocked client must not block the other editors or own their UI.
                    if let Err(e) = thread::Builder::new().spawn_scoped(scope, move || {
                        if unsafe { SetThreadDesktop(HDESK(desktop as _)) }.is_ok() {
                            let _ = runtime.serve(pipe, stop, installed);
                        }
                    }) {
                        break Err(e);
                    }
                };
                shutdown.signal();
                result
            })
        })?;
        Ok(Self {
            endpoint,
            runtime,
            stop,
            listener: Some(handle),
        })
    }

    pub fn local(
        model: Arc<Engine>,
        personal: Option<Arc<Personal>>,
        settings_root: Option<&Path>,
        word_update: impl Fn(bool) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start(
            Endpoint::local()?,
            model,
            personal.ok_or(PersonalError::DISABLED),
            settings_root,
            word_update,
        )
    }

    pub fn endpoint(&self) -> Endpoint {
        self.endpoint.clone()
    }

    pub fn reload(&self, model: Arc<Engine>) {
        *self.runtime.model.lock().unwrap_or_else(|e| e.into_inner()) = model;
    }

    pub fn run(mut self) -> io::Result<()> {
        self.listener
            .take()
            .unwrap()
            .join()
            .map_err(|_| io::Error::other("engine listener stopped"))?
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

impl Runtime {
    fn serve(&self, mut pipe: Connection, stop: Stop, installed: bool) -> io::Result<()> {
        let (context, frontend, mut key, target) = match pipe.receive(Some(&stop))? {
            Request::Status if installed => {
                return pipe.send(&Status {
                    personal_error: self.personal.as_ref().err().map(ToString::to_string),
                });
            }
            Request::Settings(action) if installed => {
                // Never return a local file path or OS error to a foreground app.
                let response = self
                    .settings
                    .as_ref()
                    .ok_or(())
                    .and_then(|source| source.apply(action).map_err(|_| ()));
                return pipe.send(&response);
            }
            Request::Shutdown if installed => {
                stop.signal();
                return Ok(());
            }
            Request::Begin {
                context,
                frontend,
                key,
                target,
            } => (context, frontend, key, target),
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        if context.encode_utf16().count() > xhim_ipc::CONTEXT_UNITS {
            return Err(ErrorKind::InvalidData.into());
        }
        if let Key::Punctuation(ch) = key {
            let text = input::punctuation(&context, ch).ok_or(ErrorKind::InvalidInput)?;
            return pipe.send(&Reply::Commit {
                text: text.into(),
                learn: false,
            });
        }
        if !matches!(key, Key::Type(_)) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let model = self.model.lock().unwrap().clone();
        let session = self
            .personal
            .as_ref()
            .map(|p| p.session())
            .unwrap_or_default();
        let settings = self
            .settings
            .as_ref()
            .map(Source::snapshot)
            .unwrap_or_default();
        let mut input = Input::new(session, context).with_settings(settings);
        if let Some(frontend) = frontend {
            if frontend.tsf.len() > 32
                || !frontend
                    .tsf
                    .bytes()
                    .all(|c| c.is_ascii_digit() || c == b'.')
            {
                return Err(ErrorKind::InvalidData.into());
            }
            input = input.with_tsf(frontend.tsf);
        }
        let mut window = None;
        let revision = Rc::new(Cell::new(0usize));
        loop {
            if matches!(key, Key::Type(ch) if !ch.is_ascii_graphic())
                || matches!(key, Key::Pick(n) if n >= input.page_size())
                || matches!(key, Key::Punctuation(_))
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            if key == Key::RefreshWords
                && let Ok(personal) = &self.personal
            {
                input.reload_words(personal);
            }
            match input.apply(key, &model) {
                Outcome::Cancel => return pipe.send(&Reply::Cancel),
                Outcome::Commit(text) => {
                    let learning = self
                        .personal
                        .as_ref()
                        .ok()
                        .and_then(|_| input.learning(key, &model, &text));
                    pipe.send(&Reply::Commit {
                        text,
                        learn: learning.is_some(),
                    })?;
                    // Only learn after the application accepted the commit.
                    if let (Some(learning), Ok(personal)) = (learning, &self.personal)
                        && matches!(pipe.receive(Some(&stop))?, Request::Learn)
                    {
                        drop(input);
                        if let Some(saved) = learning.save(personal) {
                            (self.word_update)(saved);
                        }
                        pipe.send(&Reply::Saved)?;
                    }
                    return Ok(());
                }
                Outcome::Preview => {
                    let span = input.edit.selection();
                    pipe.send(&Reply::Preview(Preview {
                        keys: input.edit.keys().into(),
                        text: input.display.text.clone(),
                        selection: input.display.selection(span.clone()),
                        reverse: span.start == input.cursor && !span.is_empty(),
                        digits: input.digits,
                        page_size: input.page_size(),
                        choices: (0..input.choice_count())
                            .map(|i| input.choice_text(i).unwrap().to_owned())
                            .collect(),
                        highlighted: input.highlighted,
                    }))?;
                }
            }

            loop {
                match pipe.receive(Some(&stop))? {
                    Request::Key(next) => {
                        key = next;
                        break;
                    }
                    Request::Show {
                        rect: [left, top, right, bottom],
                        owner,
                        revision: current,
                    } => {
                        if window.is_none() {
                            window = Some(candidate_window(
                                self,
                                target,
                                pipe.client_pid()?,
                                revision.clone(),
                            )?);
                        }
                        revision.set(current);
                        if let Some(popup) = &window {
                            let caret = RECT {
                                left,
                                top,
                                right,
                                bottom,
                            };
                            let _ = popup.show(Panel::from_input(&input), caret, HWND(owner as _));
                        }
                    }
                    Request::Hide => {
                        if let Some(popup) = &window {
                            popup.hide();
                        }
                    }
                    _ => return Err(ErrorKind::InvalidData.into()),
                }
            }
        }
    }
}

fn candidate_window(
    runtime: &Runtime,
    target: isize,
    client: u32,
    revision: Rc<Cell<usize>>,
) -> io::Result<Popup> {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(HWND(target as _), Some(&mut pid));
    }
    if pid != client {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let post = move |revision: usize, action: usize| unsafe {
        let _ = PostMessageW(
            Some(HWND(target as _)),
            ACTION,
            WPARAM(revision),
            LPARAM(action as isize),
        );
    };
    let current = revision.clone();
    let personal = runtime.personal.clone().ok();
    let update = runtime.word_update.clone();
    Popup::new(
        move |key| {
            let action = match key {
                Key::Pick(n) => n,
                Key::Page(true) => NEXT,
                Key::Page(false) => PREVIOUS,
                _ => return,
            };
            post(current.get(), action);
        },
        move |word| {
            let Some(personal) = &personal else { return };
            let rev = revision.get();
            let updated = update.clone();
            // Only the local popup can enqueue a deletion. The editor receives
            // a read-only refresh, discarded when a different revision is visible.
            let _ = personal.remove_async(&word.snapshot, &word.code, &word.text, move |saved| {
                updated(saved);
                let mut pid = 0;
                unsafe {
                    GetWindowThreadProcessId(HWND(target as _), Some(&mut pid));
                }
                if pid == client {
                    post(rev, REFRESH_WORDS);
                }
            });
        },
    )
    .map_err(io::Error::other)
}

#[test]
fn embedded_editor_rejects_installed_engine_control_requests() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::local(crate::shared_model(), None, Some(root.path()), |_| {}).unwrap();
    for action in [
        xhim_ipc::SettingAction::Read,
        xhim_ipc::SettingAction::Correct(false),
    ] {
        assert!(
            server
                .endpoint()
                .connect()
                .unwrap()
                .settings(action)
                .is_err()
        );
    }
    assert!(!root.path().join("settings.json").exists());
    for request in [Request::Shutdown, Request::Status] {
        let mut control = server.endpoint().connect().unwrap();
        control.send(&request).unwrap();
        assert!(control.receive::<Status>(None).is_err());
    }
    let mut editor = server.endpoint().connect().unwrap();
    editor
        .send(&Request::Begin {
            context: String::new(),
            frontend: None,
            key: Key::Punctuation(','),
            target: 0,
        })
        .unwrap();
    assert!(matches!(
        editor.receive(None).unwrap(),
        Reply::Commit { .. }
    ));
}
