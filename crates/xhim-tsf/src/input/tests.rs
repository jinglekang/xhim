use super::*;
use crate::service::shared_model;

#[test]
fn separators_follow_decoded_syllables_and_leave_literals_intact() {
    let engine = shared_model().unwrap();
    for (keys, expected) in [
        ("u", "u"),
        ("uu", "uu"),
        ("uur", "uu'r"),
        ("uuru", "uu'ru"),
        ("uuruf", "uu'ru'f"),
        ("uurufa", "uu'ru'fa"),
        ("urf", "u'r'f"),
        ("ysgittijn", "ys'git'ti'jn"),
        ("woysrust", "wo'ys'rust"),
        ("wohxle100yr", "wo'hx'le'100'yr"),
        ("hello", "hello"),
        ("GitHub", "GitHub"),
        ("nihc,a@b.cn,uurufa", "ni'hc,a@b.cn,uu'ru'fa"),
        ("3.14,12:30,1,000", "3.14,12:30,1,000"),
        ("user_name", "user_name"),
        ("nihc'uurufa", "ni'hc'uu'ru'fa"),
    ] {
        let mut input = Input::default();
        for ch in keys.chars() {
            input.apply(Key::Type(ch), &engine);
        }
        assert_eq!(input.display.text, expected, "{keys}");
        assert_eq!(input.edit.keys(), keys);
        for i in 0..=keys.len() {
            let visible = input.display.selection(i..i);
            assert!(visible.is_empty());
            if i < keys.len() {
                let one = input.display.selection(i..i + 1);
                assert_eq!(expected[one], keys[i..i + 1], "{keys} at {i}");
            }
        }
        assert!(matches!(input.apply(Key::Literal,&engine),Outcome::Commit(s) if s==keys));
    }
}

#[test]
fn locking_an_english_choice_removes_only_its_internal_separator() {
    let engine = shared_model().unwrap();
    let mut input = Input::default();
    for ch in "code".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.display.text, "co'de");
    input.apply(Key::Move(VK_HOME.0 as usize, false), &engine);
    let i = input
        .candidates
        .items
        .iter()
        .position(|c| c.text == "code")
        .unwrap();
    input.apply(Key::Pick(i), &engine);
    assert_eq!(input.display.text, "code");
    for ch in "uurufa".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.display.text, "code'uu'ru'fa");
}

#[test]
fn pass_through_and_number_row() {
    let input = Input::default();
    let key = |vk: VIRTUAL_KEY, m, active| translate(vk.0 as usize, m, true, active);
    let plain = Modifiers::default;
    let shift = || Modifiers {
        shift: true,
        ..plain()
    };
    for vk in [
        VK_1, VK_ESCAPE, VK_BACK, VK_SPACE, VK_F2, VK_F3, VK_DECIMAL, VK_HOME,
    ] {
        assert_eq!(key(vk, plain(), None), None);
    }
    for vk in [VK_A, VK_C, VK_V, VK_TAB, VK_LEFT, VK_DELETE] {
        assert_eq!(
            key(
                vk,
                Modifiers {
                    ctrl: true,
                    ..plain()
                },
                Some(&input)
            ),
            None
        );
        assert_eq!(
            key(
                vk,
                Modifiers {
                    other: true,
                    ..plain()
                },
                Some(&input)
            ),
            None
        );
    }
    assert_eq!(
        key(
            VK_A,
            Modifiers {
                caps: true,
                ..plain()
            },
            None
        ),
        None
    );
    assert_eq!(key(VK_A, shift(), None), Some(Key::Type('A')));
    assert_eq!(key(VK_1, shift(), Some(&input)), Some(Key::Type('!')));
    assert_eq!(key(VK_5, plain(), Some(&input)), Some(Key::Pick(4)));
    assert_eq!(key(VK_NUMPAD1, plain(), Some(&input)), Some(Key::Type('1')));
    assert_eq!(key(VK_OEM_2, shift(), Some(&input)), Some(Key::Type('?')));
}

#[test]
fn punctuation_is_direct_in_chinese_and_passthrough_in_english() {
    let input = Input::default();
    for (vk, shift, ch) in [
        (VK_OEM_COMMA, false, ','),
        (VK_OEM_PERIOD, false, '.'),
        (VK_OEM_1, true, ':'),
        (VK_OEM_7, true, '"'),
        (VK_OEM_2, true, '?'),
        (VK_1, true, '!'),
        (VK_OEM_MINUS, true, '_'),
    ] {
        let translate_symbol = |enabled, active| {
            translate(
                vk.0 as usize,
                Modifiers {
                    shift,
                    ..Default::default()
                },
                enabled,
                active,
            )
        };
        assert_eq!(translate_symbol(true, None), Some(Key::Punctuation(ch)));
        assert_eq!(translate_symbol(true, Some(&input)), Some(Key::Type(ch)));
        assert_eq!(translate_symbol(false, None), None);
        assert_eq!(
            translate(
                vk.0 as usize,
                Modifiers {
                    shift,
                    ctrl: true,
                    ..Default::default()
                },
                true,
                None
            ),
            None
        );
    }
}

#[test]
fn page_navigation_lock_and_commit() {
    let engine = shared_model().unwrap();
    let mut input = Input::default();
    for ch in "ai".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let sixth = input.candidates.text(PAGE);
    assert!(!sixth.is_empty());
    input.apply(Key::Page(false), &engine);
    assert_eq!(input.page, 0);
    input.apply(Key::Page(true), &engine);
    assert_eq!(input.page, 1);
    assert!(matches!(input.apply(Key::Pick(0),&engine),Outcome::Commit(s) if s==sixth));
    input.apply(Key::Lock(false), &engine);
    assert_eq!(input.candidates.text(0), sixth);
    assert_eq!(input.page, 0);
    assert_eq!(input.edit.locked().len(), 1);
    input.apply(Key::Lock(true), &engine);
    assert_eq!(input.edit.locked().len(), 0);
    for _ in 0..input.candidates.items.len() {
        input.apply(Key::Page(true), &engine);
    }
    assert_eq!(input.page, (input.candidates.items.len() - 1) / PAGE);
}

#[test]
fn edit_limit_and_selection_replacement() {
    let engine = shared_model().unwrap();
    let mut input = Input::default();
    for _ in 0..MAX_KEYS {
        input.apply(Key::Type('1'), &engine);
    }
    input.apply(Key::Type('x'), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS);
    input.apply(Key::Move(VK_LEFT.0 as usize, true), &engine);
    input.apply(Key::Type('2'), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS);
    assert!(input.edit.keys().ends_with('2'));
    input.apply(Key::Move(VK_HOME.0 as usize, false), &engine);
    input.apply(Key::Erase(false), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS - 1);
}
