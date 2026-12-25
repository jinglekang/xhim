use super::*;
use xhim_core::words::Dictionary;

#[test]
fn learning_across_clients_respects_pins_and_detects_stale_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("user.tsv");
    let mut editor = Store::load(dir.path().into()).unwrap();
    assert!(Dictionary::learn(&file, "xkhe", "行鹤").unwrap());
    assert!(!Dictionary::learn(&file, "xkhe", "行鹤").unwrap());
    // The editor was open before the IME created the first entry.
    editor.save_word(None, "ai", "AI").unwrap();
    assert!(editor.words.is_learned("xkhe"));
    assert!(!Dictionary::learn(&file, "ai", "爱").unwrap());
    assert!(Dictionary::learn(&file, "xkhe", "星鹤").unwrap());
    assert!(editor.remove_word("xkhe").is_err());
    assert!(editor.reload_words().unwrap());
    assert_eq!(editor.words.entries["xkhe"], "星鹤");
    editor.save_word(Some("xkhe"), "xkhe", "行鹤").unwrap();
    assert!(!editor.words.is_learned("xkhe"));
    assert!(!Dictionary::learn(&file, "xkhe", "星鹤").unwrap());
    let words = Dictionary::load(&file).unwrap();
    assert_eq!(words.entries["ai"], "AI");
    assert_eq!(words.entries["xkhe"], "行鹤");
    assert!(!words.is_learned("xkhe"));
}

#[test]
fn learning_never_overwrites_invalid_or_locked_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("user.tsv");
    for bad in ["broken", "xkhe\t行鹤\tinvalid\n", "a\t1\nA\t2\n"] {
        std::fs::write(&file, bad).unwrap();
        assert!(Dictionary::learn(&file, "xkhe", "行鹤").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), bad);
    }
    std::fs::write(&file, "ai\tAI\n").unwrap();
    let lock = std::fs::File::open(file.with_extension("lock")).unwrap();
    lock.lock().unwrap();
    assert!(Dictionary::learn(&file, "xkhe", "行鹤").is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "ai\tAI\n");
    drop(lock);
    assert!(Dictionary::learn(&file, "xkhe", "行鹤").unwrap());
}

#[test]
fn learned_word_can_be_found_and_deleted_without_affecting_clean_results() {
    let (dir, mut app) = test_app();
    let file = dir.path().join("user.tsv");
    app.keys = "xkheuurufa".into();
    app.refresh(true);
    let clean = app.result.clone();
    assert!(Dictionary::learn(&file, "xkhe", "行鹤").unwrap());
    let mut ctx = Context::new(view::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
    let mut surface = Offscreen::new(1040., 700., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "自定义词");
    assert!(app.store.words.is_learned("xkhe"));
    assert_eq!(app.result, clean);
    app.use_personal = true;
    app.refresh(true);
    assert_eq!(app.result.text(0), "行鹤输入法");
    assert_eq!(app.result.items[0].kind, "personal");
    click(&mut ctx, &mut surface, &mut app, "删除词条");
    click(&mut ctx, &mut surface, &mut app, "删除");
    assert_eq!(app.result, clean);
    assert!(Dictionary::load(&file).unwrap().entries.is_empty());
}

#[test]
fn existing_words_can_be_found_renamed_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("user.tsv");
    std::fs::write(&file, "\u{feff}XH\t行鹤\r\nml\tMachine Learning\r\n").unwrap();
    let load = || Store::load(dir.path().into()).unwrap();
    let mut store = load();
    store.save_word(None, "XHIM", "行鹤输入法").unwrap();
    assert_eq!(
        store.find_words(" XH "),
        [("xh", "行鹤"), ("xhim", "行鹤输入法")]
    );
    assert_eq!(store.find_words("行鹤").len(), 2);
    assert_eq!(store.find_words("learning"), [("ml", "Machine Learning")]);
    assert!(store.find_words("不存在").is_empty());
    assert_eq!(store.find_words("").len(), 3);
    let before = std::fs::read(&file).unwrap();
    assert!(store.save_word(None, "xh", "重复").is_err());
    assert!(store.save_word(Some("ml"), "Xh", "冲突").is_err());
    assert!(store.save_word(Some("ml"), "ml", " ").is_err());
    assert!(store.save_word(Some("ml"), "x,h", "标点").is_err());
    assert!(store.save_word(Some("ml"), "x", "换\n行").is_err());
    assert!(store.remove_word("missing").is_err());
    assert_eq!(before, std::fs::read(&file).unwrap());
    assert_eq!(store.words, load().words);
    store.save_word(Some("xh"), "XH2", "行鹤双拼").unwrap();
    assert_eq!(
        load().find_words("xh"),
        [("xh2", "行鹤双拼"), ("xhim", "行鹤输入法")]
    );
    store.remove_word("xh2").unwrap();
    assert_eq!(load().find_words("xh"), [("xhim", "行鹤输入法")]);
}

#[test]
fn failed_write_leaves_the_dictionary_intact() {
    let (dir, mut app) = test_app();
    app.store.save_word(None, "xh", "行鹤").unwrap();
    let old = app.store.words.clone();
    let tmp = dir.path().join(format!("user.{}.tmp", std::process::id()));
    std::fs::create_dir(tmp).unwrap();
    assert!(app.store.save_word(Some("xh"), "xh2", "改名").is_err());
    assert!(app.store.remove_word("xh").is_err());
    assert_eq!(app.store.words, old);
    assert_eq!(Store::load(dir.path().into()).unwrap().words, old);
}

pub(super) fn click(ctx: &mut Context, surface: &mut Offscreen, app: &mut Workbench, label: &str) {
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
    render(ctx, surface, app);
}

#[test]
fn manage_words_without_losing_active_input() {
    let (dir, mut app) = test_app();
    let mut ctx = Context::new(view::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    app.keys = "xh".into();
    app.expected = "行鹤".into();
    app.refresh(true);
    let initial = app.result.text(0);
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "自定义词");
    assert_eq!(app.tab, Tab::Words);
    assert!(!app.use_personal);
    click(&mut ctx, &mut surface, &mut app, "新增词条");
    ctx.input.text.push_str("xh");
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.push_key(Key::Enter);
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("行鹤");
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "保存");
    assert_eq!(app.store.find_words("xh"), [("xh", "行鹤")]);
    assert!(app.use_personal);
    assert_eq!(app.result.text(0), "行鹤");
    click(&mut ctx, &mut surface, &mut app, "编辑");
    click(&mut ctx, &mut surface, &mut app, "首选词");
    ctx.input.push_shortcut(Shortcut::command('a'));
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("行鹤输入法");
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "保存");
    assert_eq!(app.result.text(0), "行鹤输入法");
    assert_eq!(
        Store::load(dir.path().into()).unwrap().words.entries["xh"],
        "行鹤输入法"
    );
    click(&mut ctx, &mut surface, &mut app, "删除词条");
    click(&mut ctx, &mut surface, &mut app, "取消");
    assert_eq!(app.store.words.entries.len(), 1);
    click(&mut ctx, &mut surface, &mut app, "删除词条");
    click(&mut ctx, &mut surface, &mut app, "删除");
    assert!(
        Store::load(dir.path().into())
            .unwrap()
            .words
            .entries
            .is_empty()
    );
    click(&mut ctx, &mut surface, &mut app, "候选分析");
    assert_eq!(app.keys, "xh");
    assert_eq!(app.expected, "行鹤");
    assert_eq!(app.result.text(0), initial);
}

#[test]
fn quick_add_then_search_and_remove_only_the_matching_word() {
    let (dir, mut app) = test_app();
    app.store.save_word(None, "aaa", "其他词").unwrap();
    let mut ctx = Context::new(view::theme().with_motion_effect(cpui::MotionEffect::Popup, false));
    let mut surface = Offscreen::new(1040., 700., 1.).unwrap();
    app.keys = "ai".into();
    app.refresh(true);
    app.insert(Some(app.result.rank("AI").unwrap() - 1));
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "添加词条");
    click(&mut ctx, &mut surface, &mut app, "保存");
    assert_eq!(app.store.words.entries["ai"], "AI");
    assert_eq!(app.draft, "AI");
    click(&mut ctx, &mut surface, &mut app, "自定义词");
    click(&mut ctx, &mut surface, &mut app, "搜索按键或首选词");
    ctx.input.text.push_str("AI");
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.words.query, "AI");
    click(&mut ctx, &mut surface, &mut app, "删除词条");
    click(&mut ctx, &mut surface, &mut app, "删除");
    let saved = Store::load(dir.path().into()).unwrap();
    assert_eq!(saved.find_words(""), [("aaa", "其他词")]);
    click(&mut ctx, &mut surface, &mut app, "清空搜索");
    assert!(app.words.query.is_empty());
}
