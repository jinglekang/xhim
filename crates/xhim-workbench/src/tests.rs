use super::*;
use cpui::{Context, Key, Offscreen, Shortcut};
use std::sync::LazyLock;

mod editing;
mod words;

pub(crate) static ENGINE: LazyLock<Arc<Engine>> = LazyLock::new(|| {
    Arc::new(Engine::load(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../model")).unwrap())
});
fn test_app() -> (tempfile::TempDir, Workbench) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::load(dir.path().into()).unwrap();
    (dir, Workbench::new(ENGINE.clone(), store))
}
fn render(ctx: &mut Context, surface: &mut Offscreen, app: &mut Workbench) {
    ctx.frame(surface, app);
    ctx.frame(surface, app);
}
#[cfg(windows)]
#[test]
fn typing_tab_preserves_analysis_and_uses_the_same_workbench() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(view::theme());
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("uurufa");
    render(&mut ctx, &mut surface, &mut app);
    app.expected = "输入法".into();
    words::click(&mut ctx, &mut surface, &mut app, "输入体验");
    assert_eq!(app.tab, Tab::Typing);
    let tree = ctx.accessibility();
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("最小化测试台"))
    );
    words::click(&mut ctx, &mut surface, &mut app, "候选分析");
    assert_eq!(app.tab, Tab::Analysis);
    assert_eq!(app.keys, "uurufa");
    assert_eq!(app.expected, "输入法");
    assert_eq!(app.result.text(0), "输入法");
}

#[test]
fn type_page_choose_and_keep_original() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(view::theme());
    let mut surface = Offscreen::new(900., 630., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    for ch in "nihc,aidamoxk!".chars() {
        ctx.input.text.push(ch);
        render(&mut ctx, &mut surface, &mut app);
    }
    assert_eq!(app.result.text(0), "你好，AI大模型！");
    ctx.input.push_shortcut(Shortcut::new(Key::Space));
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.draft, "你好，AI大模型！");
    assert!(app.keys.is_empty());
    ctx.input.text.push_str("yi");
    render(&mut ctx, &mut surface, &mut app);
    let alt = app.result.text(6);
    ctx.input.text.push('=');
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.page, 1);
    assert_eq!(app.keys, "yi");
    ctx.input.text.push('2');
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.draft, format!("你好，AI大模型！{alt}"));
    ctx.input.text.push_str("code");
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.push_key(Key::Enter);
    render(&mut ctx, &mut surface, &mut app);
    assert!(app.draft.ends_with("code"));
    assert!(app.keys.is_empty());
}
#[test]
fn persist_and_retest_in_isolation() {
    let (dir, mut app) = test_app();
    app.load_probe(
        Probe {
            keys: "ai".into(),
            context: "生成式".into(),
            correct: false,
        },
        "AI".into(),
    );
    app.save_case().unwrap();
    assert!(app.save_case().is_err());
    let mut restored = Store::load(dir.path().into()).unwrap();
    let c = &restored.cases[0];
    assert_eq!(c.run(&ENGINE).rank, Some(1));
    assert_eq!(c.input.context, "生成式");
    assert_eq!(c.original.first, "AI");
    restored.remove(0).unwrap();
    assert!(Store::load(dir.path().into()).unwrap().cases.is_empty());
}
#[test]
fn render_scenarios() {
    let (_dir, mut app) = test_app();
    for (w, h, name) in [
        (1040, 700, "empty"),
        (1040, 700, "preview"),
        (852, 590, "small"),
        (1040, 700, "reselect"),
        (852, 590, "locked"),
        (1040, 700, "cases"),
        (1040, 700, "long"),
        (852, 590, "words-empty"),
        (1040, 700, "words"),
        (852, 590, "words-filter"),
        (852, 590, "words-none"),
        (852, 590, "words-edit"),
        (852, 590, "words-delete"),
    ] {
        let mut ctx =
            Context::new(view::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
        let mut surface = Offscreen::new(w as f32, h as f32, 1.).unwrap();
        if name == "preview" {
            app.load_probe(
                Probe {
                    keys: "nihc,aidamoxk!".into(),
                    ..Default::default()
                },
                "你好，AI大模型！".into(),
            );
        }
        if matches!(name, "reselect" | "locked") {
            app.load_probe(
                Probe {
                    keys: concat!("nihc,", "code,", "aidamoxk!").into(),
                    ..Default::default()
                },
                "你好，code，AI大模型！".into(),
            );
            render(&mut ctx, &mut surface, &mut app);
            for _ in 0..12 {
                ctx.input.push_key(Key::Left);
            }
            render(&mut ctx, &mut surface, &mut app);
            assert_eq!(app.result.code, "code");
            if name == "locked" {
                ctx.input.text.push('2');
            }
        }
        if name == "cases" {
            for (k, goal) in [("code", "code"), ("aidamoxk", "AI大模型"), ("nihv", "你好")] {
                app.load_probe(
                    Probe {
                        keys: k.into(),
                        ..Default::default()
                    },
                    goal.into(),
                );
                app.store.cases.push(Case {
                    input: app.last.clone().unwrap(),
                    expected: goal.into(),
                    original: Outcome::read(&ENGINE, &app.result, goal),
                });
            }
            app.results = app.store.cases.iter().map(|c| c.run(&ENGINE)).collect();
            app.tab = Tab::Cases;
        }
        if name == "long" {
            app.load_probe(
                Probe {
                    keys: "nihc,aidamoxk!".repeat(12) + &"abcd".repeat(16),
                    ..Default::default()
                },
                "示例".into(),
            );
        }
        if name.starts_with("words") {
            app.tab = Tab::Words;
            if name == "words" {
                app.store.words.entries = [
                    ("ai", "AI"),
                    ("api", "API"),
                    ("cpui", "CPUI"),
                    ("gpt4", "GPT-4"),
                    ("hyu", "会议室"),
                    ("xh", "行鹤"),
                    ("xhim", "行鹤输入法"),
                    ("xhimdev", "行鹤输入测试台"),
                    ("zh", "中华人民共和国"),
                ]
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect::<std::collections::BTreeMap<_, _>>()
                .into();
            }
            app.words.query = match name {
                "words-filter" | "words-edit" | "words-delete" => "行鹤",
                "words-none" => "不存在",
                _ => "",
            }
            .into();
        }
        render(&mut ctx, &mut surface, &mut app);
        if name == "words-edit" {
            words::click(&mut ctx, &mut surface, &mut app, "编辑");
        } else if name == "words-delete" {
            words::click(&mut ctx, &mut surface, &mut app, "删除词条");
        }
        let snap = surface.snapshot();
        assert_eq!((snap.width as i32, snap.height as i32), (w, h));
        if app.tab == Tab::Analysis && !app.keys.is_empty() {
            assert_eq!(app.result.parts(app.page * PAGE).concat(), app.keys);
        }
        if let Some(dir) = std::env::var_os("XHIM_SNAPSHOTS") {
            let bytes: Vec<_> = snap.pixels.iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::write(
                PathBuf::from(dir).join(format!("{name}-{w}-{h}.bgra")),
                bytes,
            )
            .unwrap();
        }
    }
}
#[test]
fn digits_and_right_click_keep_the_input() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(view::theme());
    let mut surface = Offscreen::new(1040., 700., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    app.literal_digits = true;
    for key in "woysgpt4xpddma".chars() {
        ctx.input.text.push(key);
        render(&mut ctx, &mut surface, &mut app);
    }
    assert_eq!(app.result.text(0), "我用GPT4写代码");
    assert!(app.draft.is_empty());
    ctx.input.pointer = Some((706., 272.));
    ctx.input.secondary = true;
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.expected, app.result.text(1));
    assert_eq!(app.result.rank(&app.expected), Some(2));
    assert!(!app.keys.is_empty());
    assert!(app.draft.is_empty());
}

#[test]
fn replay_uses_original_context_and_no_preferences() {
    let (_dir, mut app) = test_app();
    app.personal
        .set_dictionary([("ai".into(), "首选覆盖".into())]);
    app.load_probe(
        Probe {
            keys: "ai".into(),
            context: "我".into(),
            correct: false,
        },
        "爱".into(),
    );
    let case = Case {
        input: app.last.clone().unwrap(),
        expected: app.expected.clone(),
        original: Outcome::read(&ENGINE, &app.result, &app.expected),
    };
    app.use_personal = true;
    app.refresh(true);
    assert_eq!(app.result.text(0), "首选覆盖");
    assert!(app.save_case().is_err());
    assert_eq!(case.run(&ENGINE).first, "爱");
    app.load_probe(case.input, case.expected);
    assert!(!app.use_personal);
    app.insert(Some(0));
    assert_eq!(app.draft, "我爱");
}

#[test]
fn clearing_draft_resets_the_context_before_saving() {
    let (_dir, mut app) = test_app();
    app.load_probe(
        Probe {
            keys: "ai".into(),
            context: "我".into(),
            correct: false,
        },
        "AI".into(),
    );
    app.clear_draft();
    app.save_case().unwrap();
    let case = &app.store.cases[0];
    assert!(case.input.context.is_empty());
    assert_eq!(case.original.first, case.run(&ENGINE).first);
    assert_eq!(app.keys, "ai");
}

#[test]
fn summary_counts_exact_cutoffs_and_misses() {
    let results = [Some(1), Some(5), Some(6), Some(10), Some(11), None].map(|rank| Outcome {
        model: String::new(),
        first: String::new(),
        rank,
    });
    let summary = cases::summary(&results);
    assert!(summary.contains("首选  1/6  (16.7%)"));
    assert!(summary.contains("前五  2/6  (33.3%)"));
    assert!(summary.contains("前十  4/6  (66.7%)"));
}
