#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, sync::Arc};
    use windows::Win32::UI::HiDpi::*;
    use xhim_core::{Engine, words};
    use xhim_engine::Server;
    use xhim_ipc::Endpoint;

    let exe = env::current_exe()?;
    let arg = env::args_os().nth(1);
    let endpoint = Endpoint::installed(exe.clone())?;
    if arg.as_deref() == Some("--status".as_ref()) {
        endpoint.connect()?;
        return Ok(());
    }
    let model = Arc::new(Engine::load(exe.with_file_name("model"))?);
    if arg.as_deref() == Some("--check".as_ref()) {
        return Ok(());
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let personal = words::user_dir()
        .and_then(|root| words::Personal::open(&root))
        .ok();
    let server = Server::start(endpoint, model, personal, |_| {})?;
    Ok(server.run()?)
}

#[cfg(not(windows))]
fn main() {}
