//! Decoder, user dictionary and native candidate window. Each pipe owns one composition.
#![cfg(windows)]

mod input;
mod popup;

use input::{Input, Outcome};
use popup::{Panel, Popup};
use std::{
    cell::Cell,
    io::{self, ErrorKind},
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
    ChinesePunctuation, Engine,
    words::{Personal, PersonalError},
};
use xhim_ipc::{
    ACTION, Connection, Endpoint, Key, Listener, NEXT, PREVIOUS, Preview, Reply, Request, Status,
    Stop,
};

struct Runtime {
    model: Mutex<Arc<Engine>>,
    personal: Result<Arc<Personal>, PersonalError>,
    word_update: Box<dyn Fn(bool) + Send + Sync>,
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
        word_update: impl Fn(bool) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let (mut listener, stop) = Listener::bind(endpoint.clone())?;
        let runtime = Arc::new(Runtime {
            model: Mutex::new(model),
            personal,
            word_update: Box::new(word_update),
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
        word_update: impl Fn(bool) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start(
            Endpoint::local()?,
            model,
            personal.ok_or(PersonalError::DISABLED),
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
        let (context, mut key, target) = match pipe.receive(Some(&stop))? {
            Request::Status if installed => {
                return pipe.send(&Status {
                    personal_error: self.personal.as_ref().err().map(ToString::to_string),
                });
            }
            Request::Shutdown if installed => {
                stop.signal();
                return Ok(());
            }
            Request::Begin {
                context,
                key,
                target,
            } => (context, key, target),
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        if context.encode_utf16().count() > 128 {
            return Err(ErrorKind::InvalidData.into());
        }
        if let Key::Punctuation(ch) = key {
            let text = match ch {
                '.' if context.ends_with(|c: char| c.is_ascii_digit()) => ".",
                ':' if context.ends_with(|c: char| c.is_ascii_digit()) => ":",
                _ => ChinesePunctuation::after(&context)
                    .convert(ch)
                    .ok_or(ErrorKind::InvalidInput)?,
            };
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
        let mut input = Input::new(session, context);
        let mut window = None;
        let revision = Rc::new(Cell::new(0usize));
        loop {
            if matches!(key, Key::Type(ch) if !ch.is_ascii_graphic())
                || matches!(key, Key::Pick(n) if n >= input::PAGE)
                || matches!(key, Key::Punctuation(_))
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            match input.apply(key, &model) {
                Outcome::Cancel => return pipe.send(&Reply::Cancel),
                Outcome::Commit(text) => {
                    let explicit = matches!(key, Key::Pick(_) | Key::Confirm);
                    let assembled =
                        explicit && input.edit.assembled_word(&model, &input.candidates, &text);
                    let alternative =
                        explicit && input.edit.alternative(&model, &input.candidates, &text);
                    let learn = self.personal.is_ok() && (assembled || alternative);
                    pipe.send(&Reply::Commit {
                        text: text.clone(),
                        learn,
                    })?;
                    // Only learn after the application accepted the commit.
                    if learn
                        && let Ok(personal) = &self.personal
                        && matches!(pipe.receive(Some(&stop))?, Request::Learn)
                    {
                        let keys = input.edit.keys().to_owned();
                        drop(input);
                        if assembled {
                            match personal.learn(&keys, &text) {
                                Ok(false) => {}
                                result => (self.word_update)(result.is_ok()),
                            }
                        } else {
                            personal.record(&keys, &text);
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
                    _ => return Err(ErrorKind::InvalidData.into()),
                }
            }
        }
    }
}

fn candidate_window(target: isize, client: u32, revision: Rc<Cell<usize>>) -> io::Result<Popup> {
    let target = HWND(target as _);
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(target, Some(&mut pid));
    }
    if pid != client {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Popup::new(move |key| {
        let action = match key {
            Key::Pick(n) => n,
            Key::Page(true) => NEXT,
            Key::Page(false) => PREVIOUS,
            _ => return,
        };
        unsafe {
            let _ = PostMessageW(
                Some(target),
                ACTION,
                WPARAM(revision.get()),
                LPARAM(action as isize),
            );
        }
    })
    .map_err(io::Error::other)
}

#[test]
fn embedded_editor_rejects_installed_engine_control_requests() {
    let server = Server::local(shared_model().unwrap(), None, |_| {}).unwrap();
    for request in [Request::Shutdown, Request::Status] {
        let mut control = server.endpoint().connect().unwrap();
        control.send(&request).unwrap();
        assert!(control.receive::<Status>(None).is_err());
    }
    let mut editor = server.endpoint().connect().unwrap();
    editor
        .send(&Request::Begin {
            context: String::new(),
            key: Key::Punctuation(','),
            target: 0,
        })
        .unwrap();
    assert!(matches!(
        editor.receive(None).unwrap(),
        Reply::Commit { .. }
    ));
}

#[cfg(test)]
fn shared_model() -> windows::core::Result<Arc<Engine>> {
    use std::sync::OnceLock;
    static MODEL: OnceLock<Arc<Engine>> = OnceLock::new();
    Ok(MODEL
        .get_or_init(|| {
            Arc::new(
                Engine::load(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"))
                    .unwrap(),
            )
        })
        .clone())
}
