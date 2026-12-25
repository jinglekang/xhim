#![cfg(windows)]
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use xhim_core::words::Dictionary;
use xhim_ipc::{Endpoint, Key, Reply, Request};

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

fn first(endpoint: &Endpoint, keys: &str) -> String {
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
    pipe.send(&Request::Key(Key::Pick(0))).unwrap();
    let Reply::Commit { text, learn: false } = pipe.receive(None).unwrap() else {
        panic!()
    };
    text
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
    fs::create_dir(root.join("xhim")).unwrap();
    let user_file = root.join("xhim/user.tsv");
    let original = first(&endpoint, "xkheuurufa");
    assert_ne!(original, "行鹤输入法");
    assert!(Dictionary::learn(&user_file, "xkhe", "行鹤").unwrap());
    assert_eq!(first(&endpoint, "xkheuurufa"), "行鹤输入法");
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
    let mut pending = begin();
    endpoint.stop_installed().unwrap();
    assert!(pending.receive::<Reply>(None).is_err());
    assert!(old.0.try_wait().unwrap().unwrap().success());
    drop(old);
    endpoint.stop_installed().unwrap();
    assert!(endpoint.connect().is_err());
    fs::copy(build, &exe).unwrap();
    let _replacement = launch(&exe, &endpoint);
    assert_eq!(first(&endpoint, "xkhe"), "行鹤");
    assert_eq!(first(&endpoint, "woysxkheuurufa"), "我用行鹤输入法");
    let mut words = Dictionary::load(&user_file).unwrap();
    assert!(words.is_learned("xkhe"));
    assert_eq!(words.entries.len(), 1);
    words.remove(&user_file, "xkhe").unwrap();
    assert_eq!(first(&endpoint, "xkheuurufa"), original);
    assert_eq!(first(&endpoint, "aidamoxk"), "AI大模型");
}
