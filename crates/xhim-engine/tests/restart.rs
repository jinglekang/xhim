#![cfg(windows)]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use xhim_core::words::Personal;
use xhim_ipc::{Connection, Endpoint, Key, Reply, Request, Status};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}

fn launch(exe: &Path, endpoint: &Endpoint) -> Process {
    let mut process = Process(
        Command::new(exe)
            .env("LOCALAPPDATA", exe.parent().unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    // Windows allows a connection before the listener has accepted it and
    // prepared the next pipe instance. Wait for a complete round trip.
    let mut probe = loop {
        if let Ok(pipe) = endpoint.connect() {
            break pipe;
        }
        assert_eq!(process.0.try_wait().unwrap(), None);
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    };
    probe.send(&Request::Status).unwrap();
    probe.receive::<Status>(None).unwrap();
    process
}

fn type_keys(endpoint: &Endpoint, keys: &str) -> Connection {
    preview_keys(endpoint, keys).0
}

fn preview_keys(endpoint: &Endpoint, keys: &str) -> (Connection, xhim_ipc::Preview) {
    let mut pipe = endpoint.connect().unwrap();
    for (i, ch) in keys.char_indices() {
        let key = Key::Type(ch);
        let request = if i == 0 {
            Request::Begin {
                context: String::new(),
                frontend: None,
                key,
                target: 0,
            }
        } else {
            Request::Key(key)
        };
        pipe.send(&request).unwrap();
        let Reply::Preview(preview) = pipe.receive(None).unwrap() else {
            panic!()
        };
        assert_eq!(preview.keys, &keys[..=i]);
        if preview.keys == keys {
            return (pipe, preview);
        }
    }
    panic!("missing composition")
}

fn first(endpoint: &Endpoint, keys: &str) -> String {
    let mut pipe = type_keys(endpoint, keys);
    // Inspect the default without explicitly picking it and changing its frequency.
    pipe.send(&Request::Key(Key::Confirm)).unwrap();
    let Reply::Commit { text, learn: false } = pipe.receive(None).unwrap() else {
        panic!()
    };
    text
}

fn await_first(endpoint: &Endpoint, code: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while first(endpoint, code) != expected {
        assert!(Instant::now() < deadline, "后台未同步自定义词");
        thread::sleep(Duration::from_millis(30));
    }
}

fn select_alternative(
    endpoint: &Endpoint,
    code: &str,
    goal: &str,
    via_arrows: bool,
    acknowledge: bool,
) {
    let (mut pipe, preview) = preview_keys(endpoint, code);
    let index = preview
        .choices
        .iter()
        .position(|item| item == goal)
        .unwrap_or_else(|| panic!("{code} missing {goal}"));
    assert_ne!(index, 0, "{goal} must be an explicit alternative");
    assert!(
        index < preview.page_size * 2,
        "{goal} left the first two pages"
    );
    let key = if via_arrows {
        for _ in 0..index {
            pipe.send(&Request::Key(Key::Step(true))).unwrap();
            assert!(matches!(pipe.receive(None).unwrap(), Reply::Preview(_)));
        }
        Key::Confirm
    } else {
        for _ in 0..(index / preview.page_size) {
            pipe.send(&Request::Key(Key::Page(true))).unwrap();
            assert!(matches!(pipe.receive(None).unwrap(), Reply::Preview(_)));
        }
        Key::Pick(index % preview.page_size)
    };
    pipe.send(&Request::Key(key)).unwrap();
    let reply: Reply = pipe.receive(None).unwrap();
    let Reply::Commit { text, learn } = reply else {
        panic!("{code} 第 {} 项未返回整词 {goal}", index + 1)
    };
    assert_eq!(text, goal);
    assert!(learn);
    if acknowledge {
        pipe.send(&Request::Learn).unwrap();
        assert!(matches!(pipe.receive(None).unwrap(), Reply::Saved));
    }
}

fn check_frequency(endpoint: &Endpoint) -> &'static str {
    assert_eq!(first(endpoint, "jijm"), "基建");
    for _ in 0..3 {
        select_alternative(endpoint, "jijm", "纪检", false, false);
    }
    let mut cancelled = type_keys(endpoint, "jijm");
    cancelled.send(&Request::Key(Key::Cancel)).unwrap();
    assert!(matches!(cancelled.receive(None).unwrap(), Reply::Cancel));
    let mut literal = type_keys(endpoint, "jijm");
    literal.send(&Request::Key(Key::Literal)).unwrap();
    assert!(
        matches!(literal.receive(None).unwrap(), Reply::Commit {text,learn:false} if text == "jijm")
    );
    assert_eq!(first(endpoint, "jijm"), "基建");
    // Follow the displayed order at every selection. Unacknowledged
    // commits must not teach the engine, including across a restart.
    let choose = |code: &str, goal: &str| {
        let initial = first(endpoint, code);
        assert_ne!(initial, goal);
        select_alternative(endpoint, code, goal, false, false);
        assert_eq!(first(endpoint, code), initial);
        for attempt in 0..8 {
            select_alternative(endpoint, code, goal, attempt % 2 == 0, true);
            if first(endpoint, code) == goal {
                return;
            }
        }
        panic!("{goal} never promoted");
    };
    choose("jijm", "纪检");
    assert_eq!(first(endpoint, "lmjp"), "连接");
    choose("lmjp", "链接");
    assert_eq!(first(endpoint, "uiyslmjp"), "使用链接");
    let mixed = match first(endpoint, "uiysid").as_str() {
        "使用ID" => "使用id",
        "使用id" => "使用ID",
        other => panic!("unexpected identifier: {other}"),
    };
    choose("uiysid", mixed);
    choose("ai", "艾");
    mixed
}

struct Installation {
    _dir: tempfile::TempDir,
    exe: PathBuf,
    endpoint: Endpoint,
}

impl Drop for Installation {
    fn drop(&mut self) {
        let _ = self.endpoint.set_maintenance(false);
    }
}

fn install() -> Installation {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../model");
    fs::create_dir(root.join("model")).unwrap();
    for name in ["lm.int8.safetensors", "lexicon.bin", "rank.json"] {
        fs::copy(model.join(name), root.join("model").join(name)).unwrap();
    }
    let exe = root.join("xhim-engine.exe");
    let endpoint = Endpoint::installed(exe.clone()).unwrap();
    let build = env!("CARGO_BIN_EXE_xhim-engine");
    fs::copy(build, &exe).unwrap();
    Installation {
        _dir: dir,
        exe,
        endpoint,
    }
}

fn status(exe: &Path) -> String {
    // Query the server's state, even if the caller sees a different data directory.
    let caller = tempfile::tempdir().unwrap();
    let output = Command::new(exe)
        .env("LOCALAPPDATA", caller.path())
        .arg("--status")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "status command exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert!(!caller.path().join("xhim").exists());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn broken_database_keeps_typing_and_status_available_even_when_logging_fails() {
    let install = install();
    let root = install.exe.parent().unwrap().join("xhim");
    fs::create_dir(&root).unwrap();
    let db = root.join("user.db");
    let marker = "sensitive-value";
    fs::write(&db, marker).unwrap();
    let logs = root.join("logs");
    let run = || {
        let _engine = launch(&install.exe, &install.endpoint);
        assert_eq!(first(&install.endpoint, "nihc"), "你好");
        let report = status(&install.exe);
        assert!(report.contains("数据库已损坏或格式无效"));
        assert!(report.contains("自定义词和调频已停用"));
        assert!(!report.contains(marker));
        assert!(!report.contains(root.to_str().unwrap()));
        install.endpoint.stop_installed().unwrap();
        assert_eq!(fs::read_to_string(&db).unwrap(), marker);
    };
    run();
    let log = fs::read_to_string(logs.join("xhim.log")).unwrap();
    assert!(log.contains("打开 user.db 数据库已损坏或格式无效"));
    for private in [marker, "nihc", "你好", root.to_str().unwrap()] {
        assert!(!log.contains(private));
    }
    fs::rename(&logs, root.join("saved-logs")).unwrap();
    fs::write(&logs, "occupied").unwrap();
    run();
    assert_eq!(fs::read_to_string(logs).unwrap(), "occupied");
}

#[test]
fn setup_waits_for_blocked_word_and_frequency_writes() {
    let install = install();
    let endpoint = &install.endpoint;
    let mut engine = launch(&install.exe, endpoint);
    let file = install.exe.parent().unwrap().join("xhim/user.db");
    let db = rusqlite::Connection::open(file).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    // The normal pipe deadline applies even while another process owns the writer.
    let mut typing = type_keys(endpoint, "Gemini");
    typing.send(&Request::Key(Key::Literal)).unwrap();
    assert!(matches!(typing.receive(None).unwrap(),
        Reply::Commit { text, learn: true } if text == "Gemini"));
    typing.send(&Request::Learn).unwrap();
    assert!(matches!(typing.receive(None).unwrap(), Reply::Saved));
    drop(typing);
    assert_eq!(first(endpoint, "gemini"), "Gemini");
    select_alternative(endpoint, "jijm", "纪检", false, true);
    thread::scope(|scope| {
        let stop = scope.spawn(|| endpoint.pause_for_setup());
        let deadline = Instant::now() + Duration::from_secs(3);
        while !endpoint.maintenance().unwrap() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        // Hold the writer past the worker's short timeout, then allow its final flush.
        thread::sleep(Duration::from_millis(200));
        assert!(!stop.is_finished());
        db.execute_batch("COMMIT").unwrap();
        stop.join().unwrap().unwrap();
    });
    assert!(engine.0.wait().unwrap().success());
    let uses: i64 = db
        .query_row(
            "SELECT uses FROM frequency WHERE code='jijm' AND word='纪检'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(uses, 1);
    let saved: String = db
        .query_row(
            "SELECT word FROM custom_words WHERE code='gemini' AND learned=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(saved, "Gemini");
}

#[test]
fn saving_options_only_affects_the_next_composition() {
    let install = install();
    let _process = launch(&install.exe, &install.endpoint);
    let file = install.exe.parent().unwrap().join("xhim/settings.json");
    let finish = |mut pipe: Connection| {
        pipe.send(&Request::Key(Key::Type('v'))).unwrap();
        let Reply::Preview(view) = pipe.receive(None).unwrap() else {
            panic!()
        };
        assert_eq!(view.keys, "nihv");
        (view.page_size, view.choices.iter().any(|s| s == "你好"))
    };

    let active = type_keys(&install.endpoint, "nih");
    fs::write(&file, r#"{"page_size":10,"correct":false}"#).unwrap();
    assert_eq!(finish(active), (5, true));
    assert_eq!(finish(type_keys(&install.endpoint, "nih")), (10, false));

    fs::write(&file, r#"{"page_size":1,"correct":true}"#).unwrap();
    assert_eq!(finish(type_keys(&install.endpoint, "nih")), (1, true));
    let mut page = type_keys(&install.endpoint, "ui");
    page.send(&Request::Key(Key::Page(true))).unwrap();
    assert!(
        matches!(page.receive::<Reply>(None).unwrap(), Reply::Preview(view) if view.highlighted == 1)
    );
    page.send(&Request::Key(Key::Pick(1))).unwrap();
    assert!(page.receive::<Reply>(None).is_err());
}

#[test]
fn menu_settings_use_a_separate_connection_and_persist_across_restarts() {
    use xhim_ipc::{
        SettingAction::{Correct, PageSize, Read},
        Settings,
    };
    let install = install();
    let endpoint = &install.endpoint;
    let file = install.exe.parent().unwrap().join("xhim/settings.json");
    let menu = |action| endpoint.connect().unwrap().settings(action);
    let mut process = launch(&install.exe, endpoint);
    assert_eq!(menu(Read).unwrap(), Settings::default());
    assert!(!file.exists());
    let mut active = type_keys(endpoint, "nuh");
    assert_eq!(menu(Correct(false)).unwrap(), Settings::new(5, false));
    for n in 1..=10 {
        assert_eq!(menu(PageSize(n)).unwrap(), Settings::new(n, false));
    }
    active.send(&Request::Key(Key::Type('c'))).unwrap();
    let Reply::Preview(old) = active.receive(None).unwrap() else {
        panic!()
    };
    assert_eq!(old.page_size, 5);
    assert_eq!(old.choices[0], "你好");
    assert!(active.settings(Correct(true)).is_err());
    for bad in [0, 11, usize::MAX] {
        assert!(menu(PageSize(bad)).is_err());
    }
    assert_eq!(menu(Read).unwrap(), Settings::new(10, false));
    assert_ne!(first(endpoint, "nuhc"), "你好");

    endpoint.stop_installed().unwrap();
    assert!(process.0.wait().unwrap().success());
    let _engine = launch(&install.exe, endpoint);
    assert_eq!(menu(Read).unwrap(), Settings::new(10, false));
    assert_eq!(menu(Correct(true)).unwrap(), Settings::new(10, true));
    assert_eq!(first(endpoint, "nuhc"), "你好");
    fs::write(&file, "{").unwrap();
    assert!(menu(Read).is_err());
    assert!(menu(Correct(false)).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
}

#[test]
fn full_length_composition_preserves_the_host_candidate_list() {
    let install = install();
    let endpoint = &install.endpoint;
    let _engine = launch(&install.exe, endpoint);
    let mut pipe = type_keys(endpoint, &format!("{}uurufa", "nihc,".repeat(50)));
    pipe.send(&Request::Key(Key::Candidate {
        index: 0,
        confirm: false,
    }))
    .unwrap();
    let Reply::Preview(preview) = pipe.receive(None).unwrap() else {
        panic!()
    };
    assert_eq!(preview.keys.len(), 256);
    assert_eq!(preview.highlighted, 0);
    // The list covers the active clause, as in the native panel. A commit
    // must retain the earlier clauses even at the composition limit.
    assert_eq!(preview.choices[0], "输入法");
    pipe.send(&Request::Key(Key::Confirm)).unwrap();
    let Reply::Commit { text, .. } = pipe.receive(None).unwrap() else {
        panic!()
    };
    assert_eq!(text, format!("{}输入法", "你好，".repeat(50)));
}

#[test]
fn replace_engine_in_place_and_reconnect() {
    let install = install();
    let exe = &install.exe;
    let root = exe.parent().unwrap();
    let build = env!("CARGO_BIN_EXE_xhim-engine");
    let endpoint = install.endpoint.clone();
    let mut old = launch(exe, &endpoint);
    assert!(status(exe).contains("个人词库 user.db 已启用"));
    assert_eq!(first(&endpoint, "ciku"), "词库");
    let personal = Personal::open(&root.join("xhim")).unwrap();
    let original = first(&endpoint, "xkheuurufa");
    assert_ne!(original, "行鹤输入法");
    assert!(personal.learn("xkhe", "行鹤").unwrap());
    await_first(&endpoint, "xkheuurufa", "行鹤输入法");
    assert_eq!(first(&endpoint, "xkhe"), "行鹤");
    let begin = || {
        let mut pipe = endpoint.connect().unwrap();
        pipe.send(&Request::Begin {
            context: String::new(),
            frontend: None,
            key: Key::Type('a'),
            target: 0,
        })
        .unwrap();
        assert!(matches!(pipe.receive(None).unwrap(), Reply::Preview(_)));
        pipe
    };
    let mut invalid = begin();
    invalid.send(&Request::Shutdown).unwrap();
    assert!(invalid.receive::<Reply>(None).is_err());
    let mixed = check_frequency(&endpoint);
    // Disconnecting before the host acknowledges an English commit must
    // leave the old ranking intact. Shift uses the same acknowledgement.
    for key in [Key::Literal, Key::Toggle] {
        assert_ne!(first(&endpoint, "gemini"), "Gemini");
        let mut pipe = type_keys(&endpoint, "Gemini");
        pipe.send(&Request::Key(key)).unwrap();
        assert!(matches!(pipe.receive(None).unwrap(),
            Reply::Commit { text, learn: true } if text == "Gemini"));
        if key == Key::Toggle {
            pipe.send(&Request::Learn).unwrap();
            assert!(matches!(pipe.receive(None).unwrap(), Reply::Saved));
        }
    }
    assert_eq!(first(&endpoint, "gemini"), "Gemini");
    let mut pending = begin();
    endpoint.stop_installed().unwrap();
    assert!(pending.receive::<Reply>(None).is_err());
    assert!(old.0.try_wait().unwrap().unwrap().success());
    drop(old);
    endpoint.stop_installed().unwrap();
    assert!(endpoint.connect().is_err());
    fs::copy(build, exe).unwrap();
    let _replacement = launch(exe, &endpoint);
    assert_eq!(first(&endpoint, "jijm"), "纪检");
    assert_eq!(first(&endpoint, "lmjp"), "链接");
    assert_eq!(first(&endpoint, "uiyslmjp"), "使用链接");
    assert_eq!(first(&endpoint, "uiysid"), mixed);
    assert_eq!(first(&endpoint, "ai"), "艾");
    assert_eq!(first(&endpoint, "xkhe"), "行鹤");
    assert_eq!(first(&endpoint, "woysxkheuurufa"), "我用行鹤输入法");
    assert_eq!(first(&endpoint, "gemini"), "Gemini");
    let words = personal.refresh().unwrap();
    assert!(words.get("xkhe")[0].learned);
    assert!(words.get("gemini")[0].learned);
    assert_eq!(words.iter().count(), 2);
    personal.remove(&words, "xkhe", "行鹤").unwrap();
    await_first(&endpoint, "xkheuurufa", &original);
    assert_eq!(first(&endpoint, "aidamoxk"), "AI大模型");
}

fn duplicate_exit(exe: &Path) -> std::process::ExitStatus {
    let mut other = Process(
        Command::new(exe)
            .env("LOCALAPPDATA", exe.parent().unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(status) = other.0.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn occupied_marker_without_a_decoder_is_not_a_successful_launch() {
    let installation = install();
    let endpoint = &installation.endpoint;
    let marker = endpoint.claim_engine().unwrap().unwrap();
    assert!(!duplicate_exit(&installation.exe).success());
    assert!(endpoint.connect().is_err());
    drop(marker);
    let _engine = launch(&installation.exe, endpoint);
    assert_eq!(first(endpoint, "nihc"), "你好");
}

#[test]
fn activation_login_crash_and_setup_share_one_decoder() {
    let install = install();
    let exe = &install.exe;
    let endpoint = &install.endpoint;
    let launch_guard = endpoint.claim_launch().unwrap().unwrap();
    let mut first_process = launch(exe, endpoint);
    drop(launch_guard);
    assert!(endpoint.engine_running().unwrap());
    assert!(endpoint.claim_launch().unwrap().is_none());
    let mut session = type_keys(endpoint, "nihc");

    // A late Windows Run entry must exit before loading the model or resetting
    // the active client. The same holds if Run fires while MSI is replacing it.
    assert!(duplicate_exit(exe).success());
    session.send(&Request::Key(Key::Confirm)).unwrap();
    assert!(matches!(session.receive::<Reply>(None).unwrap(),
        Reply::Commit { text, .. } if text == "你好"));
    first_process.0.kill().unwrap();
    first_process.0.wait().unwrap();
    assert!(!endpoint.engine_running().unwrap());
    let guard = endpoint.claim_launch().unwrap().unwrap();
    let mut replacement = launch(exe, endpoint);
    drop(guard);
    assert_eq!(first(endpoint, "nihc"), "你好");

    endpoint.pause_for_setup().unwrap();
    assert!(replacement.0.wait().unwrap().success());
    assert!(endpoint.claim_launch().unwrap().is_none());
    assert!(duplicate_exit(exe).success());
    assert!(!endpoint.starting().unwrap());
    assert!(endpoint.connect().is_err());
    endpoint.set_maintenance(false).unwrap();
    assert!(endpoint.claim_launch().unwrap().is_some());
    let _new = launch(exe, endpoint);
    assert_eq!(first(endpoint, "nihc"), "你好");
}
