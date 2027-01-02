use super::*;
use xhim_core::words::Personal;

#[test]
fn startup_reports_a_damaged_dictionary_without_disclosing_its_contents() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("user.db"), "private-text").unwrap();
    let failure = Store::load(dir.path().into()).err().unwrap();
    assert_eq!(
        format!("{failure:#}"),
        "无法打开个人词库 user.db: 数据库已损坏或格式无效"
    );
}

#[test]
fn external_word_changes_only_affect_personal_analysis() {
    let (dir, mut app) = test_app();
    let other = Personal::open(dir.path()).unwrap();
    app.keys = "xkheuurufa".into();
    app.refresh(true);
    let clean = app.result.clone();
    assert!(other.learn("xkhe", "行鹤").unwrap());
    app.reload_words();
    assert!(app.store.personal.words().get("xkhe")[0].learned);
    assert_eq!(app.result, clean);
    app.use_personal = true;
    app.refresh(true);
    assert_eq!(app.result.text(0), "行鹤输入法");
    assert_eq!(app.result.items[0].kind, "personal");
    other
        .remove(&other.refresh().unwrap(), "xkhe", "行鹤")
        .unwrap();
    app.reload_words();
    app.refresh(false);
    assert_eq!(app.result, clean);
    assert!(app.store.personal.words().is_empty());
}

#[test]
fn settings_edits_refresh_selected_profile_without_losing_analysis_input() {
    let (dir, mut app) = test_app();
    let editor = Personal::open(dir.path()).unwrap();
    app.keys = "xh".into();
    app.expected = "行鹤".into();
    app.use_personal = true;
    app.refresh(true);
    let original = app.result.clone();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(1042., 684., 1.).unwrap();
    let mut return_from_settings = |app: &mut Workbench| {
        ctx.set_window_focused(false);
        render(&mut ctx, &mut surface, app);
        ctx.set_window_focused(true);
        render(&mut ctx, &mut surface, app);
    };
    editor.save(&editor.words(), None, "xh", "行鹤").unwrap();
    return_from_settings(&mut app);
    assert_eq!(app.result.text(0), "行鹤");
    editor
        .save(&editor.words(), Some(("xh", "行鹤")), "xh", "行鹤输入法")
        .unwrap();
    return_from_settings(&mut app);
    assert_eq!(app.result.text(0), "行鹤输入法");
    editor.remove(&editor.words(), "xh", "行鹤输入法").unwrap();
    return_from_settings(&mut app);
    assert!(app.use_personal);
    assert_eq!(app.keys, "xh");
    assert_eq!(app.expected, "行鹤");
    assert_eq!(app.result, original);
}

#[test]
fn analysis_can_show_learned_order_without_writing_its_own_experiments() {
    let (dir, mut app) = test_app();
    let code = "jijm";
    for _ in 0..3 {
        app.store.personal.record(code, "纪检");
    }
    app.keys = code.into();
    app.refresh(true);
    assert_eq!(app.result.text(0), "基建");
    app.use_personal = true;
    app.refresh(true);
    assert_eq!(app.result.text(0), "纪检");
    let index = app.result.rank("基建").unwrap() - 1;
    app.insert(Some(index));
    drop(app);
    let reopened = Personal::open(dir.path()).unwrap();
    assert_eq!(
        reopened.session().compose(&ENGINE, code, "", false).text(0),
        "纪检"
    );
    assert!(reopened.words().is_empty());
}
