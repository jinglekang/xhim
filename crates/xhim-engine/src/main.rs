#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        env,
        io::{self, Write},
        sync::Arc,
    };
    use windows::Win32::UI::HiDpi::*;
    use xhim_core::{Engine, diagnostics::record, words};
    use xhim_engine::Server;
    use xhim_ipc::{Endpoint, Request, Status};

    let arg = env::args_os().nth(1);
    let exe = env::current_exe()?;
    let endpoint = Endpoint::installed(exe.clone())?;
    if arg.as_deref() == Some("--status".as_ref()) {
        let mut pipe = endpoint.connect()?;
        pipe.send(&Request::Status)?;
        let status: Status = pipe.receive(None)?;
        let mut out = io::stdout().lock();
        match status.personal_error {
            Some(reason) => writeln!(
                out,
                "后台已连接，个人词库 user.db 不可用（{reason}），自定义词和调频已停用"
            )?,
            None => writeln!(out, "后台已连接，个人词库 user.db 已启用")?,
        }
        return Ok(());
    }
    let model_dir = exe.with_file_name("model");
    if arg.as_deref() == Some("--check".as_ref()) {
        Engine::load(model_dir)?;
        return Ok(());
    }
    // Explorer can still run the logon entry after a client started us.
    let Some(_instance) = endpoint.claim_engine()? else {
        return Ok(());
    };
    let root = words::user_dir();
    let log = |event, error| {
        if let Ok(root) = &root {
            record(root, event, error);
        }
    };
    let model = Arc::new(Engine::load(model_dir).inspect_err(|_| {
        log("启动后台", Some("模型加载失败"));
    })?);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let personal = root
        .as_deref()
        .map_err(|&e| e)
        .and_then(words::Personal::open);
    let server = Server::start(endpoint, model, personal, root.as_deref().ok(), |_| {})
        .inspect_err(|_| {
            log("启动后台", Some("无法启动输入服务"));
        })?;
    log("启动后台", None);
    server
        .run()
        .inspect_err(|_| log("运行后台", Some("输入服务异常退出")))?;
    log("退出后台", None);
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
