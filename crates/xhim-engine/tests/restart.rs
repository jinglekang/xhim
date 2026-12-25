#![cfg(windows)]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use xhim_core::words::Personal;
use xhim_ipc::{Connection, Endpoint, Key, Reply, Request};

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
    while endpoint.connect().is_err() {
        assert_eq!(process.0.try_wait().unwrap(), None);
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    process
}

fn type_keys(endpoint: &Endpoint, keys: &str) -> Connection {
    let mut pipe = endpoint.connect().unwrap();
    for (i, ch) in keys.char_indices() {
        let key = Key::Type(ch);
        let request = if i == 0 {
            Request::Begin {
                context: String::new(),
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
    }
    pipe
}

fn first(endpoint: &Endpoint, keys: &str) -> String {
    let mut pipe = type_keys(endpoint, keys);
    pipe.send(&Request::Key(Key::Pick(0))).unwrap();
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

fn select_alternative(endpoint: &Endpoint, index: usize, via_arrows: bool, acknowledge: bool) {
    let mut pipe = type_keys(endpoint, "buzdxm");
    let key = if via_arrows {
        for _ in 0..index {
            pipe.send(&Request::Key(Key::Step(true))).unwrap();
            assert!(matches!(pipe.receive(None).unwrap(), Reply::Preview(_)));
        }
        Key::Confirm
    } else {
        Key::Pick(index)
    };
    pipe.send(&Request::Key(key)).unwrap();
    let reply: Reply = pipe.receive(None).unwrap();
    let Reply::Commit { text, learn } = reply else {
        panic!("未返回整词")
    };
    assert_eq!(text, "不在线");
    assert!(learn);
    if acknowledge {
        pipe.send(&Request::Learn).unwrap();
        assert!(matches!(pipe.receive(None).unwrap(), Reply::Saved));
    }
}

fn check_frequency(endpoint: &Endpoint) {
    assert_eq!(first(endpoint, "buzdxm"), "不再现");
    for _ in 0..3 {
        select_alternative(endpoint, 3, false, false);
    }
    let mut cancelled = type_keys(endpoint, "buzdxm");
    cancelled.send(&Request::Key(Key::Cancel)).unwrap();
    assert!(matches!(cancelled.receive(None).unwrap(), Reply::Cancel));
    let mut literal = type_keys(endpoint, "buzdxm");
    literal.send(&Request::Key(Key::Literal)).unwrap();
    assert!(
        matches!(literal.receive(None).unwrap(), Reply::Commit {text,learn:false} if text == "buzdxm")
    );
    select_alternative(endpoint, 3, true, true);
    select_alternative(endpoint, 1, false, true);
    assert_eq!(first(endpoint, "buzdxm"), "不再现");
    select_alternative(endpoint, 1, true, true);
    assert_eq!(first(endpoint, "buzdxm"), "不在线");
}

#[test]
fn replace_engine_in_place_and_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../model");
    fs::create_dir(root.join("model")).unwrap();
    for name in ["lm.int8.safetensors", "lexicon.json", "rank.json"] {
        fs::copy(model.join(name), root.join("model").join(name)).unwrap();
    }
    let exe = root.join("xhim-engine.exe");
    let endpoint = Endpoint::installed(exe.clone()).unwrap();
    let build = env!("CARGO_BIN_EXE_xhim-engine");
    fs::copy(build, &exe).unwrap();
    let mut old = launch(&exe, &endpoint);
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
    check_frequency(&endpoint);
    let mut pending = begin();
    endpoint.stop_installed().unwrap();
    assert!(pending.receive::<Reply>(None).is_err());
    assert!(old.0.try_wait().unwrap().unwrap().success());
    drop(old);
    endpoint.stop_installed().unwrap();
    assert!(endpoint.connect().is_err());
    fs::copy(build, &exe).unwrap();
    let _replacement = launch(&exe, &endpoint);
    assert_eq!(first(&endpoint, "buzdxm"), "不在线");
    assert_eq!(first(&endpoint, "xkhe"), "行鹤");
    assert_eq!(first(&endpoint, "woysxkheuurufa"), "我用行鹤输入法");
    let words = personal.refresh().unwrap();
    assert!(words.is_learned("xkhe"));
    assert_eq!(words.entries.len(), 1);
    personal.remove(&words, "xkhe").unwrap();
    await_first(&endpoint, "xkheuurufa", &original);
    assert_eq!(first(&endpoint, "aidamoxk"), "AI大模型");
}
