use super::*;

#[test]
fn literal_digits_keep_all_ten_keys_and_space_still_picks() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(1040., 700., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    click(&mut ctx, &mut surface, &mut app, "数字直输");
    assert!(app.literal_digits);
    for key in "nihc0123456789".chars() {
        ctx.input.text.push(key);
        render(&mut ctx, &mut surface, &mut app);
    }
    assert_eq!(app.keys, "nihc0123456789");
    assert!(app.draft.is_empty());
    let first = app.result.text(0);
    ctx.input.text.push(' ');
    render(&mut ctx, &mut surface, &mut app);
    assert!(app.keys.is_empty());
    assert_eq!(app.draft, first);
}

#[test]
fn pick_an_earlier_clause_then_continue_typing_and_commit() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    let keys = concat!("nihc,", "code,", "aidamoxk!");
    ctx.input.text.push_str(keys);
    render(&mut ctx, &mut surface, &mut app);
    for _ in 0..12 {
        ctx.input.push_key(Key::Left);
        render(&mut ctx, &mut surface, &mut app);
    }
    assert_eq!(app.result.active, 5..9);
    let picked = app.result.text(1);
    assert!(picked.eq_ignore_ascii_case("你好，code，AI大模型！"));
    ctx.input.text.push('2');
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.keys, keys);
    assert_eq!(app.edit.locked().len(), 1);
    assert_eq!(app.result.text(0), picked);
    assert_eq!(app.edit.selection(), keys.len()..keys.len());
    assert!(app.draft.is_empty());
    app.expected = app.result.text(0);
    app.save_case().unwrap();
    let saved = &app.store.cases[0];
    let replay = saved.run(&ENGINE);
    assert_eq!(replay.first, "你好，错的，AI大模型！");
    assert_eq!(saved.best_rank(), replay.rank);
    ctx.input.push_key(Key::Backspace);
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str(",uijp");
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.push_shortcut(Shortcut::new(Key::Space));
    render(&mut ctx, &mut surface, &mut app);
    let expected_draft = format!("{}，世界", picked.trim_end_matches('！'));
    assert_eq!(app.draft, expected_draft);
    assert_eq!(app.edit.locked().len(), 0);
    assert!(app.keys.is_empty());
}

#[test]
fn selecting_keys_with_shift_and_clicking_a_candidate_preserves_the_rest() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(1040., 700., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("woyscodexpddma");
    render(&mut ctx, &mut surface, &mut app);
    for _ in 0..6 {
        ctx.input.push_key(Key::Left);
    }
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.shift = true;
    for _ in 0..4 {
        ctx.input.push_key(Key::Left);
    }
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.shift = false;
    assert_eq!(app.edit.selection(), 4..8);
    assert_eq!(app.result.code, "code");
    let picked = app.result.text(1);
    assert!(picked.eq_ignore_ascii_case("我用Code写代码"));
    ctx.input.pointer = Some((706., 272.));
    ctx.input.pressed = true;
    ctx.frame(&mut surface, &mut app);
    ctx.input.released = true;
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.edit.locked().len(), 1);
    assert_eq!(app.result.text(0), picked);
    assert!(app.draft.is_empty());
    click(&mut ctx, &mut surface, &mut app, "确认到编辑区");
    assert_eq!(app.draft, picked);
}

#[test]
fn lock_and_release_a_word_without_changing_the_raw_input() {
    let (_dir, mut app) = test_app();
    let mut ctx = Context::new(palette::theme());
    let mut surface = Offscreen::new(852., 590., 1.).unwrap();
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.text.push_str("ai");
    render(&mut ctx, &mut surface, &mut app);
    ctx.input.push_key(Key::F2);
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.edit.locked().len(), 1);
    ctx.input.text.push_str("damoxk");
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.result.code, "damoxk");
    assert_eq!(app.edit.locked().len(), 1);
    ctx.input.shift = true;
    ctx.input.push_key(Key::F2);
    render(&mut ctx, &mut surface, &mut app);
    assert_eq!(app.edit.locked().len(), 0);
    assert_eq!(app.keys, "aidamoxk");
    assert_eq!(app.result.text(0), "AI大模型");
}
