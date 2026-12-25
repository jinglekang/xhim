use super::*;
use crate::service::shared_model;

fn type_keys(engine: &Engine, keys: &str) -> Input {
    let mut input = Input::default();
    for ch in keys.chars() {
        assert!(matches!(
            input.apply(Key::Type(ch), engine),
            Outcome::Preview
        ));
    }
    input
}

fn pick(input: &mut Input, engine: &Engine, text: &str) -> Outcome {
    let index = (0..input.choices.len())
        .find(|&i| input.choice_text(i) == Some(text))
        .unwrap_or_else(|| panic!("missing {text} for {}", input.candidates.code));
    while input.page != index / PAGE {
        input.apply(Key::Page(input.page < index / PAGE), engine);
    }
    input.apply(Key::Pick(index % PAGE), engine)
}

#[test]
fn short_words_and_prefixes_are_ranked_before_paging() {
    let engine = shared_model().unwrap();
    let mut input = type_keys(&engine, "ciku");
    let page = std::array::from_fn(|i| input.choice_text(i).unwrap());
    assert_eq!(page, ["词库", "词", "此", "次", "刺"]);
    assert_eq!(input.choices[0].score, 100);
    assert!(
        input
            .choices
            .windows(2)
            .all(|pair| pair[0].score >= pair[1].score)
    );
    assert!(
        input.choices[1..PAGE]
            .iter()
            .all(|r| matches!(r.target, Choice::Prefix(_)))
    );
    let mut indices: Vec<_> = input
        .choices
        .iter()
        .filter_map(|r| match r.target {
            Choice::Whole(i) => Some(i),
            _ => None,
        })
        .collect();
    indices.sort_unstable();
    assert_eq!(
        indices,
        (0..input.candidates.items.len()).collect::<Vec<_>>()
    );
    assert!(matches!(
        input.apply(Key::Pick(1), &engine),
        Outcome::Preview
    ));
    assert_eq!(input.display.text, "词ku");
    input.apply(Key::Erase(true), &engine);
    assert!(matches!(input.apply(Key::Pick(0), &engine), Outcome::Commit(s) if s=="词库"));
}

#[test]
fn build_unlisted_word_with_a_prefix_and_keep_raw_keys_editable() {
    let engine = shared_model().unwrap();
    let mut input = type_keys(&engine, "xkhe");
    let original = input.display.text.clone();
    let first = input.candidates.text(0);
    assert!(matches!(pick(&mut input, &engine, "行"), Outcome::Preview));
    assert_eq!(input.candidates.code, "he");
    assert_eq!(input.display.text, "行he");
    assert_eq!(input.display.selection(4..4), 3..3);
    assert!(matches!(input.apply(Key::Literal, &engine), Outcome::Commit(s) if s=="xkhe"));
    assert!(matches!(input.apply(Key::Cancel, &engine), Outcome::Cancel));
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.display.text, original);
    assert_eq!(input.candidates.text(0), first);
    assert_eq!(input.edit.keys(), "xkhe");
    pick(&mut input, &engine, "行");
    assert!(matches!(pick(&mut input, &engine, "鹤"), Outcome::Commit(s) if s=="行鹤"));
}

#[test]
fn choose_partial_word_then_character_and_undo_in_reverse_order() {
    let engine = shared_model().unwrap();
    let mut input = type_keys(&engine, "uuruxkhe");
    pick(&mut input, &engine, "输入");
    assert_eq!(input.candidates.code, "xkhe");
    pick(&mut input, &engine, "行");
    assert_eq!(input.display.text, "输入行he");
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.candidates.code, "xkhe");
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.candidates.code, "uuruxkhe");
    assert_eq!(input.edit.locked().len(), 0);
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.edit.keys(), "uuruxkh");
}

#[test]
fn learn_only_a_deliberately_assembled_chinese_word() {
    let engine = shared_model().unwrap();
    let mut input = type_keys(&engine, "xkhe");
    assert!(
        !input
            .edit
            .assembled_word(&engine, &input.candidates, "行鹤")
    );
    pick(&mut input, &engine, "行");
    let eligible = |i: &Input, text: &str| i.edit.assembled_word(&engine, &i.candidates, text);
    assert!(eligible(&input, "行鹤"));
    for invalid in ["行", "行好", "行he", "行鹤，", "行鹤输入法"] {
        assert!(!eligible(&input, invalid));
    }
    input.apply(Key::Erase(true), &engine);
    assert!(!eligible(&input, "行鹤"));
    let mut input = type_keys(&engine, "xk");
    input.apply(Key::Lock(false), &engine);
    for c in "he".chars() {
        input.apply(Key::Type(c), &engine);
    }
    assert!(eligible(&input, "行鹤"));
    let mut input = type_keys(&engine, "xkhe,");
    pick(&mut input, &engine, "行");
    assert!(!eligible(&input, "行鹤，"));
    assert!(matches!(pick(&mut input, &engine, "鹤"), Outcome::Commit(s) if s=="行鹤，"));
}

#[test]
fn prefix_choices_follow_pages_and_do_not_replace_complete_candidates() {
    let engine = shared_model().unwrap();
    let mut input = type_keys(&engine, "nihc,xkhe");
    assert_eq!(
        input.choice_text(0),
        Some(input.candidates.items[0].text.as_str())
    );
    let last_prefix = input
        .choices
        .iter()
        .rposition(|row| matches!(row.target, Choice::Prefix(_)))
        .unwrap();
    assert!(last_prefix >= PAGE);
    let last = input.choice_text(last_prefix).unwrap().to_owned();
    assert!(matches!(pick(&mut input, &engine, &last), Outcome::Preview));
    assert_eq!(input.page, 0);
    assert_eq!(input.candidates.prefix, format!("你好，{last}"));
    assert_eq!(input.candidates.code, "he");
    input.apply(Key::Lock(true), &engine);
    pick(&mut input, &engine, "行");
    input.apply(Key::Move(VK_LEFT.0.into(), false), &engine);
    assert_eq!(input.display.text, "ni'hc,xk'he");
    input.apply(Key::Move(VK_END.0.into(), false), &engine);
    assert_eq!(input.display.text, "ni'hc,行he");
    assert!(matches!(pick(&mut input, &engine, "鹤"), Outcome::Commit(s) if s=="你好，行鹤"));
}

#[test]
fn prefix_choices_leave_literals_numbers_and_explicit_selections_alone() {
    let engine = shared_model().unwrap();
    for code in ["ai", "GitHub", "user_name", "3.14", "wohxle100yr", "a@b.cn"] {
        let input = type_keys(&engine, code);
        assert_eq!(input.choices.len(), input.candidates.items.len(), "{code}");
    }
    let mut input = type_keys(&engine, "xkhe");
    input.apply(Key::Move(VK_HOME.0.into(), false), &engine);
    assert_eq!(input.choices.len(), input.candidates.items.len());
    input.apply(Key::Lock(false), &engine);
    assert_eq!(input.choices.len(), input.candidates.items.len());
}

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
