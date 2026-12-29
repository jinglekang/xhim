use super::*;
use cpui::{Context, Key, Offscreen, Shortcut};
use std::sync::LazyLock;

mod editing;
mod replay;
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
fn click(
    ctx: &mut Context,
    surface: &mut Offscreen,
    app: &mut Workbench,
    label: &str,
) -> cpui::FrameOutput {
    let tree = ctx.accessibility();
    let button = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(label))
        .unwrap_or_else(|| {
            panic!(
                "未找到 {label}，当前控件 {:?}",
                tree.nodes
                    .iter()
                    .filter_map(|(_, n)| n.label())
                    .collect::<Vec<_>>()
            )
        });
    let rect = button.1.bounds().unwrap();
    ctx.input.pointer = Some((
        ((rect.x0 + rect.x1) / 2.) as f32,
        ((rect.y0 + rect.y1) / 2.) as f32,
    ));
    ctx.input.pressed = true;
    ctx.frame(surface, app);
    ctx.input.released = true;
    let out = ctx.frame(surface, app);
    ctx.frame(surface, app);
    out
}

#[cfg(windows)]
#[test]
fn settings_menu_opens_shared_windows_without_changing_analysis() {
    let (_dir, mut app) = test_app();
    let mut ctx =
        Context::new(palette::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
    let mut surface = Offscreen::new(1042., 684., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("uurufa");
    render(&mut ctx, &mut surface, &mut app);
    app.expected = "输入法".into();
    for (label, title) in [
        ("设置", "行鹤设置"),
        ("自定义词", "行鹤自定义词"),
        ("快捷键", "行鹤快捷键"),
        ("关于行鹤", "关于行鹤"),
    ] {
        let tree = ctx.accessibility();
        let visible = |name: &str| {
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
        };
        for missing in ["自定义词", "快捷键", "添加词条", "最大化"] {
            assert!(!visible(missing));
        }
        assert!(visible("行鹤测试台"));
        let pressed = click(&mut ctx, &mut surface, &mut app, "设置菜单");
        assert!(!pressed.drag_window);
        render(&mut ctx, &mut surface, &mut app);
        let open = click(&mut ctx, &mut surface, &mut app, label);
        let window = Window::named(title);
        assert_eq!(open.open_windows.len(), 1, "{title}");
        assert_eq!(open.open_windows[0].0, window);
        if matches!(label, "快捷键" | "关于行鹤") {
            let mut page = Context::new(palette::theme());
            page.set_windows(window, &[Window::MAIN, window]);
            let mut screen = Offscreen::new(478., 578., 1.).unwrap();
            render(&mut page, &mut screen, &mut app);
            page.input.push_key(Key::Escape);
            let closed = page.frame(&mut screen, &mut app);
            assert!(closed.request_close && !closed.quit);
            app.settings.retain(&[Window::MAIN]);
        }
        assert_eq!(app.tab, Tab::Analysis);
        assert_eq!(app.keys, "uurufa");
        assert_eq!(app.expected, "输入法");
        assert_eq!(app.result.text(0), "输入法");
        render(&mut ctx, &mut surface, &mut app);
    }
}
#[cfg(windows)]
#[test]
fn typing_tab_preserves_analysis_and_uses_the_same_workbench() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("uurufa");
    render(&mut ctx, &mut surface, &mut app);
    app.expected = "输入法".into();
    click(&mut ctx, &mut surface, &mut app, "输入体验");
    assert_eq!(app.tab, Tab::Typing);
    let tree = ctx.accessibility();
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("最小化测试台"))
    );
    click(&mut ctx, &mut surface, &mut app, "候选分析");
    assert_eq!(app.tab, Tab::Analysis);
    assert_eq!(app.keys, "uurufa");
    assert_eq!(app.expected, "输入法");
    assert_eq!(app.result.text(0), "输入法");
}

#[test]
fn type_page_choose_and_keep_original() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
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
    assert_eq!(c.best.as_ref().unwrap().first, "AI");
    restored.remove(0).unwrap();
    assert!(Store::load(dir.path().into()).unwrap().cases.is_empty());
}
#[test]
fn render_scenarios() {
    let (_dir, mut app) = test_app();
    for (w, h, name) in [
        (1042, 684, "empty"),
        (1042, 684, "preview"),
        (1042, 684, "typing"),
        #[cfg(windows)]
        (1042, 684, "menu"),
        (852, 590, "small"),
        (1042, 684, "reselect"),
        (852, 590, "locked"),
        (1042, 684, "cases"),
        (852, 590, "smallcases"),
        (1042, 684, "long"),
    ] {
        let mut ctx =
            Context::new(palette::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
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
        if name == "typing" {
            app.recording = false;
            app.expected.clear();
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
            for (k, goal, best, rank, first) in [
                ("qisiwola", "气死我啦", Some(1), Some(1), "气死我啦"),
                ("dvvhqkdj", "对账清单", Some(1), Some(4), "队长清单"),
                ("uayisi", "啥意思", Some(1), Some(1), "啥意思"),
                ("uauihz", "啥时候", Some(2), None, "啥时候了"),
                ("uadsxi", "啥东西", None, Some(1), "啥东西"),
                ("uaxngo", "啥效果", Some(3), Some(3), "啥效果呀"),
                ("uurufa", "输入法", Some(1), Some(1), "输入法"),
                ("xkhe", "行鹤", None, None, "星河"),
            ] {
                let outcome = |rank| Outcome {
                    model: ENGINE.fingerprint.clone(),
                    first: first.into(),
                    rank,
                };
                app.store.cases.push(Case {
                    input: Probe {
                        keys: k.into(),
                        ..Default::default()
                    },
                    expected: goal.into(),
                    best: best.map(|n| Outcome {
                        first: if n == 1 { goal } else { first }.into(),
                        ..outcome(Some(n))
                    }),
                });
                app.results.push(outcome(rank));
            }
            let rows = std::mem::take(&mut app.results);
            app.finish_cases(rows);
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
        render(&mut ctx, &mut surface, &mut app);
        #[cfg(windows)]
        if name == "menu" {
            click(&mut ctx, &mut surface, &mut app, "设置菜单");
            render(&mut ctx, &mut surface, &mut app);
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
    let mut ctx = Context::new(palette::theme());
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
    assert!(app.recording);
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
        best: None,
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
    assert_eq!(case.best_rank(), case.run(&ENGINE).rank);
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
