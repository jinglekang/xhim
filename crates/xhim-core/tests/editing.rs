use std::{ops::Range, sync::LazyLock};
use xhim_core::{Composition, Engine, Preedit, Session};

static ENGINE: LazyLock<Engine> =
    LazyLock::new(|| Engine::load(concat!(env!("CARGO_MANIFEST_DIR"), "/../../model")).unwrap());

fn preview(edit: &Preedit) -> Composition {
    let result = Session::default().compose_edit(&ENGINE, edit, "", false);
    for i in 0..result.items.len() {
        assert_eq!(result.parts(i).concat(), edit.keys());
        assert_eq!(result.rank(&result.text(i)), Some(i + 1));
    }
    result
}

fn choose(edit: &mut Preedit, range: Range<usize>, word: &str) {
    assert!(edit.select(range.clone()));
    let result = preview(edit);
    assert_eq!(result.active, range);
    let i = result
        .items
        .iter()
        .position(|row| row.text == word)
        .unwrap();
    assert!(edit.lock(&result, i));
}

#[test]
fn cursor_tracks_clauses_and_preserves_literals_and_quotes() {
    let mut edit = Preedit::default();
    let raw = "🙂nihc,\"code\"\nhttps://example.com/a?b=3.14 uijp!";
    assert!(edit.replace(0..0, raw));
    let expected = "🙂你好，“错的”\nhttps://example.com/a?b=3.14 世界！";
    for (pos, code) in [
        (0, "nihc"),
        (8, "nihc"),
        (10, "code"),
        (12, "code"),
        (raw.len(), "uijp"),
    ] {
        assert!(edit.select(pos..pos));
        let result = preview(&edit);
        assert_eq!(result.code, code);
        assert_eq!(result.text(0), expected);
    }
    assert!(!edit.select(1..2));
    assert!(!edit.replace(1..raw.len(), "invalid"));
    assert_eq!(edit.keys(), raw);
    assert!(edit.select(4..14));
    assert!(!edit.lock(&preview(&edit), 0));
    assert!(edit.select(18..23));
    assert!(!edit.lock(&preview(&edit), 0));
}

#[test]
fn choosing_inside_a_clause_and_replacing_an_overlap_preserves_neighbours() {
    let mut edit = Preedit::default();
    edit.replace(0..0, "woyscodexpddma");
    choose(&mut edit, 4..8, "Code");
    assert_eq!(preview(&edit).text(0), "我用Code写代码");
    choose(&mut edit, 8..14, "写代码");
    choose(&mut edit, 0..4, "我用");
    choose(&mut edit, 4..8, "code");
    assert_eq!(edit.locked().len(), 3);
    assert_eq!(preview(&edit).text(0), "我用code写代码");
    let syllables = [0..2, 2..4, 8..10, 10..12, 12..14];
    for caret in [0, 5, 14] {
        edit.select(caret..caret);
        assert_eq!(preview(&edit).syllables(0).collect::<Vec<_>>(), syllables);
    }
    edit.replace(5..6, "a");
    assert_eq!(
        edit.locked().map(|(r, _)| r).collect::<Vec<_>>(),
        [0..4, 8..14]
    );
    edit.replace(5..6, "o");
    choose(&mut edit, 4..8, "Code");
    edit.replace(4..4, "🙂,");
    assert_eq!(preview(&edit).text(0), "我用🙂，Code写代码");
    edit.replace(4..9, "");
    assert_eq!(preview(&edit).text(0), "我用Code写代码");
    edit.replace(3..5, "");
    assert_eq!(edit.locked().next().unwrap().0, 6..12);
    assert_eq!(edit.locked().len(), 1);
    edit.unlock_all();
    assert_eq!(edit.locked().len(), 0);
}

#[test]
fn identical_runs_use_the_edited_occurrence_not_a_greedy_prefix() {
    for (range, remaining) in [(0..4, "code"), (4..8, "Code")] {
        let mut edit = Preedit::default();
        edit.sync("codecode", 8..8);
        choose(&mut edit, 0..4, "Code");
        choose(&mut edit, 4..8, "code");
        let start = range.start;
        edit.sync("codecode", range);
        edit.sync("code", start..start);
        assert_eq!(edit.locked().len(), 1);
        assert_eq!(preview(&edit).text(0), remaining);
    }
}

#[test]
fn locks_survive_cache_changes_and_stay_out_of_other_compositions() {
    let mut edit = Preedit::default();
    let mut session = Session::default();
    edit.replace(0..0, "code,code");
    choose(&mut edit, 0..4, "Code");
    session.set_dictionary([("code".into(), "自定义".into())]);
    assert_eq!(
        session.compose_edit(&ENGINE, &edit, "", true).text(0),
        "Code，自定义"
    );
    session.clear_cache();
    edit.select(2..2);
    let current = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(current.text(0), "Code，自定义");
    assert_eq!(
        session.compose(&ENGINE, edit.keys(), "", false).text(0),
        "自定义，自定义"
    );
    assert!(!edit.lock(&current, usize::MAX));
    edit.replace(0..1, "b");
    assert!(!edit.lock(&current, 0));
    assert_eq!(edit.locked().len(), 0);
}

#[test]
fn changing_topics_and_retyping_uses_only_the_current_clause() {
    let mut session = Session::default();
    let mut edit = Preedit::default();
    let mut history = "GitHub v1.2 检测到木马，你现在忙吗，".repeat(12);
    for (before, keys, expected) in [
        ("。检测到", "mhma", "木马"),
        ("！你现在", "mhma", "忙吗"),
        ("\n这件衣服的", "iima", "尺码"),
        ("？你还", "iima", "吃吗"),
        ("。能配置shift上屏", "ma", "吗"),
        ("\n验证", "ma", "码"),
        ("。好", "ma", "吗"),
    ] {
        history.push_str(before);
        let fresh = Session::default().compose(&ENGINE, keys, before, true);
        assert_eq!(fresh.text(0), expected);
        for n in (1..=keys.len()).chain([keys.len() - 1, keys.len()]) {
            edit.sync(&keys[..n], n..n);
            let result = session.compose_edit(&ENGINE, &edit, &history, true);
            if n == keys.len() {
                let top = |r: &Composition| {
                    (0..r.items.len().min(10))
                        .map(|i| r.text(i))
                        .collect::<Vec<_>>()
                };
                assert_eq!(top(&result), top(&fresh), "{before} + {keys}");
            }
        }
        history.push_str(expected);
    }
}

#[test]
fn long_input_keeps_a_choice_across_the_decoder_limit() {
    let mut edit = Preedit::default();
    let raw = format!("{}code{}", "nihc".repeat(15), "uijp".repeat(2));
    edit.replace(0..0, &raw);
    choose(&mut edit, 60..64, "Code");
    edit.replace(0..0, "wo");
    edit.select(65..65);
    let result = preview(&edit);
    assert_eq!(result.active, 62..66);
    assert_eq!(result.items[0].text, "Code");
    assert!(result.text(0).ends_with("Code世界世界"));
}
