use super::*;

fn replay(app: &mut Workbench) -> Vec<Outcome> {
    for keys in ["uurufa", "ciku", "nihc"] {
        let expected = Session::default()
            .compose(&app.engine, keys, "", false)
            .text(0);
        app.store
            .save(Case {
                input: Probe {
                    keys: keys.into(),
                    ..Default::default()
                },
                expected,
                best: None,
            })
            .unwrap();
    }
    app.store.cases.iter().map(|c| c.run(&app.engine)).collect()
}

#[test]
fn replay_compares_to_best_and_keeps_rows_aligned_after_deleting_a_regression() {
    let (_dir, mut app) = test_app();
    let mut rows = replay(&mut app);
    app.finish_cases(rows.clone());
    assert_eq!(app.regressions(), 0);
    assert!(app.store.cases.iter().all(|c| c.best_rank() == Some(1)));

    rows[1].rank = None;
    rows[2].rank = Some(2);
    app.finish_cases(rows);
    assert_eq!(app.regressions(), 2);
    app.remove_case(1).unwrap();
    assert_eq!(app.regressions(), 1);
    assert_eq!(app.results.len(), 2);
    assert_eq!(app.store.cases.len(), 2);
    assert_eq!(app.store.cases[1].input.keys, "uurufa");
    assert_eq!(app.results[1].rank, Some(2));
    assert!(app.store.cases[1].regressed(&app.results[1]));
}

#[test]
fn active_replay_blocks_deletion_and_incomplete_results_are_not_displayed() {
    let (_dir, mut app) = test_app();
    let mut rows = replay(&mut app);
    let (_tx, rx) = mpsc::channel();
    app.batch = Some(rx);
    assert!(app.remove_case(1).is_err());
    assert_eq!(app.store.cases.len(), 3);
    rows.pop();
    app.finish_cases(rows);
    assert!(app.results.is_empty());
    assert_eq!(app.regressions(), 0);
    assert!(app.store.cases.iter().all(|case| case.best.is_none()));
}

#[test]
fn failed_writes_preserve_visible_results_and_saved_cases() {
    let (dir, mut app) = test_app();
    let rows = replay(&mut app);
    app.store.root = dir.path().join("unwritable");
    std::fs::write(&app.store.root, b"file").unwrap();
    app.finish_cases(rows);
    assert!(!app.notice.is_empty());
    assert_eq!(app.results.len(), 3);
    assert!(app.store.cases.iter().all(|case| case.best.is_none()));
    assert!(app.remove_case(1).is_err());
    assert_eq!(app.store.cases.len(), 3);
    assert_eq!(app.results.len(), 3);
    assert_eq!(app.results[1].first, app.store.cases[1].expected);
}

#[test]
fn filtered_analysis_loads_the_visible_case_with_its_expectation() {
    let (_dir, mut app) = test_app();
    let mut rows = replay(&mut app);
    app.finish_cases(rows.clone());
    rows[1].rank = Some(9);
    app.finish_cases(rows);
    app.tab = Tab::Cases;
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "只看退步");
    assert!(app.only_regressions);
    let tree = ctx.accessibility();
    assert_eq!(
        tree.nodes
            .iter()
            .filter(|(_, n)| n.label() == Some("载入"))
            .count(),
        1
    );
    click(&mut ctx, &mut surface, &mut app, "载入");
    assert_eq!(app.tab, Tab::Analysis);
    assert_eq!(app.keys, "ciku");
    assert_eq!(app.expected, app.store.cases[1].expected);
    assert!(app.recording);
    assert!(
        ctx.accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.value() == Some("已保存"))
    );
    ctx.input.push_key(Key::Escape);
    render(&mut ctx, &mut surface, &mut app);
    assert!(app.keys.is_empty() && app.expected.is_empty() && !app.recording);
    assert_eq!(app.regressions(), 1);
}

#[test]
fn manual_recording_focuses_the_target_and_leaves_no_stale_expectation() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(1042., 684., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("ai");
    render(&mut ctx, &mut surface, &mut app);
    assert!(!app.recording);
    click(&mut ctx, &mut surface, &mut app, "记录错例");
    ctx.input.text.push_str("AI");
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.expected, "AI");
    assert_eq!(app.keys, "ai");
    let tree = ctx.accessibility();
    let rect = |label| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    let save = rect("保存错例");
    let field = rect("整段预期结果");
    assert!(save.y1 <= field.y0);
    assert_eq!(save.x1, rect("确认到编辑区").x1);
    assert_eq!(field.x1, rect("按键输入").x1);
    click(&mut ctx, &mut surface, &mut app, "保存错例");
    assert_eq!(app.store.cases.len(), 1);
    click(&mut ctx, &mut surface, &mut app, "收起预期结果");
    assert!(!app.recording);
    assert_eq!(app.expected, "AI");
    ctx.input.push_shortcut(Shortcut::command('a'));
    ctx.input.push_key(Key::Backspace);
    render(&mut ctx, &mut surface, &mut app);
    assert!(app.keys.is_empty() && app.expected.is_empty());
    ctx.input.text.push_str("nihc");
    render(&mut ctx, &mut surface, &mut app);
    assert!(app.save_case().is_err());
    assert_eq!(app.store.cases.len(), 1);
}
