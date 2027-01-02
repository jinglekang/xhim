use super::*;
use crate::shared_model;

mod english;

fn type_keys(engine: &Engine, keys: &str) -> Input {
    type_in(engine, Session::default(), keys)
}

fn type_in(engine: &Engine, session: Session, keys: &str) -> Input {
    let mut input = Input::new(session, String::new());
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
    while input.page() != index / DEFAULT_PAGE_SIZE {
        input.apply(Key::Page(input.page() < index / DEFAULT_PAGE_SIZE), engine);
    }
    input.apply(Key::Pick(index % DEFAULT_PAGE_SIZE), engine)
}

#[test]
fn ranked_words_reach_the_first_slot_and_commit_while_typing() {
    let engine = shared_model();
    for (context, keys, goal) in [
        ("", "erqpyewufafjye", "而且也无法翻页"),
        (
            "",
            "veykgduiwomfuurufadelojiwftiba",
            "这应该是我们输入法的逻辑问题吧",
        ),
        ("", "rftmth", "任天堂"),
        ("", "rftmthyzxi", "任天堂游戏"),
        ("像做梦", "uide", "似的"),
        ("衣服是", "uide", "湿的"),
        ("", "veuidewftiggfuza", "这使得问题更复杂"),
        ("他是我的", "tsui", "同事"),
        ("这两件事可以", "tsui", "同时"),
        ("收到消息请", "hvfu", "回复"),
        ("系统已经", "hvfu", "恢复"),
        ("", "tauiwodetsui", "他是我的同事"),
        ("", "uzdcxnxiqkhvfu", "收到消息请回复"),
    ] {
        let mut input = Input::new(Default::default(), context.into());
        for ch in keys.chars() {
            assert!(matches!(
                input.apply(Key::Type(ch), &engine),
                Outcome::Preview
            ));
        }
        assert_eq!(input.choice_text(0), Some(goal), "{context} {keys}");
        assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == goal));
    }
}

#[test]
fn a_compound_keeps_its_first_word_when_extending_and_erasing_the_suffix() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "wwxb");
    assert_eq!(input.choice_text(0), Some("微信"));
    for ch in "uuru".chars() {
        assert!(matches!(
            input.apply(Key::Type(ch), &engine),
            Outcome::Preview
        ));
    }
    assert!(
        (0..2).any(|i| input.choice_text(i) == Some("微信输入")),
        "{:?}",
        input.choice_text(0)
    );
    for ch in "fa".chars() {
        assert!(matches!(
            input.apply(Key::Type(ch), &engine),
            Outcome::Preview
        ));
    }
    assert_eq!(input.choice_text(0), Some("微信输入法"));
    for _ in 0..2 {
        input.apply(Key::Erase(true), &engine);
    }
    assert!(
        (0..2).any(|i| input.choice_text(i) == Some("微信输入")),
        "{:?}",
        input.choice_text(0)
    );
    for ch in "fa".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "微信输入法"));
}

#[test]
fn selecting_a_prefix_keeps_the_same_continuation_as_typing_the_whole_word() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "dgdgkj");
    assert_eq!(input.choice_text(0), Some("等等看"));
    assert!(matches!(
        pick(&mut input, &engine, "等等"),
        Outcome::Preview
    ));
    assert_eq!(input.candidates.code, "kj");
    assert_eq!(input.choice_text(0), Some("看"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "等等看"));
}

#[test]
fn collocations_track_prefix_selection_extension_and_erasure() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "niuoua");
    assert_eq!(input.choice_text(0), Some("你说啥"));
    assert!(matches!(
        pick(&mut input, &engine, "你说"),
        Outcome::Preview
    ));
    assert_eq!(input.choice_text(0), Some("啥"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "你说啥"));

    let mut input = Input::new(Default::default(), "你说".into());
    for (keys, expected) in [("ua", "啥"), ("tj", "沙滩")] {
        for ch in keys.chars() {
            assert!(matches!(
                input.apply(Key::Type(ch), &engine),
                Outcome::Preview
            ));
        }
        assert_eq!(input.choice_text(0), Some(expected));
    }
    for _ in 0..2 {
        input.apply(Key::Erase(true), &engine);
    }
    assert_eq!(input.choice_text(0), Some("啥"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "啥"));
}

#[test]
fn a_question_can_turn_into_a_place_and_back_before_commit() {
    let engine = shared_model();
    for (context, keys, short, extended) in
        [("", "zdma", "在吗", "在马路"), ("在", "ma", "吗", "马路")]
    {
        let mut input = Input::new(Default::default(), context.into());
        for ch in keys.chars() {
            input.apply(Key::Type(ch), &engine);
        }
        assert_eq!(input.choice_text(0), Some(short));
        for ch in "lu".chars() {
            input.apply(Key::Type(ch), &engine);
        }
        assert_eq!(input.choice_text(0), Some(extended));
        for _ in 0..2 {
            input.apply(Key::Erase(true), &engine);
        }
        assert_eq!(input.choice_text(0), Some(short));
        assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == short));
    }
}

#[test]
fn continuing_a_long_expression_tracks_typed_syllables_and_backspace() {
    let engine = shared_model();
    let mut input = Input::new(Default::default(), "床前".into());
    for (pair, expected) in [("mkyt", "明月"), ("gl", "明月光")] {
        for ch in pair.chars() {
            assert!(matches!(
                input.apply(Key::Type(ch), &engine),
                Outcome::Preview
            ));
        }
        assert_eq!(input.choice_text(0), Some(expected));
    }
    for _ in 0..2 {
        assert!(matches!(
            input.apply(Key::Erase(true), &engine),
            Outcome::Preview
        ));
    }
    assert_eq!(input.choice_text(0), Some("明月"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "明月"));
}

#[test]
fn direct_digits_can_commit_a_mixed_sentence_or_the_original_keys() {
    let engine = shared_model();
    for command in [Key::Confirm, Key::Literal] {
        let mut input = type_keys(&engine, "xxwu");
        assert!(matches!(
            input.apply(Key::Digits, &engine),
            Outcome::Preview
        ));
        assert!(input.digits);
        for ch in "3dmkdhv".chars() {
            assert!(matches!(
                input.apply(Key::Type(ch), &engine),
                Outcome::Preview
            ));
        }
        assert_eq!(input.choice_text(0), Some("下午3点开会"));
        let expected = if matches!(command, Key::Literal) {
            "xxwu3dmkdhv"
        } else {
            "下午3点开会"
        };
        assert!(matches!(input.apply(command, &engine), Outcome::Commit(text) if text == expected));
    }
}

#[test]
fn spoken_candidate_reacts_to_typing_and_backspace() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "qisiwo");
    assert_eq!(input.choice_text(0), Some("气死我"));
    for c in "la".chars() {
        input.apply(Key::Type(c), &engine);
    }
    assert_eq!(input.choice_text(0), Some("气死我啦"));
    assert!(matches!(input.apply(Key::Confirm,&engine),Outcome::Commit(s) if s=="气死我啦"));

    let mut input = type_keys(&engine, "mafjnila");
    assert_eq!(input.choice_text(0), Some("麻烦你啦"));
    for c in "yixxmf".chars() {
        input.apply(Key::Type(c), &engine);
    }
    assert_eq!(input.choice_text(0), Some("麻烦你拉一下门"));
    for _ in "yixxmf".chars() {
        input.apply(Key::Erase(true), &engine);
    }
    assert_eq!(input.choice_text(0), Some("麻烦你啦"));
}

#[test]
fn continuing_and_erasing_a_clause_reconsiders_the_last_syllable() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "uiuiba");
    assert_eq!(input.choice_text(0), Some("试试吧"));
    assert!(input.candidates.rank("试试把").is_some());

    let continuation = "ufmenagold";
    for ch in continuation.chars() {
        assert!(matches!(
            input.apply(Key::Type(ch), &engine),
            Outcome::Preview
        ));
    }
    assert_eq!(input.choice_text(0), Some("试试把什么拿过来"));
    for _ in continuation.chars() {
        assert!(matches!(
            input.apply(Key::Erase(true), &engine),
            Outcome::Preview
        ));
    }
    assert_eq!(input.choice_text(0), Some("试试吧"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "试试吧"));
}

#[test]
fn extending_and_erasing_a_particle_recomputes_all_pages() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "wwufmeveyhya");
    let paused = |input: &Input| {
        assert_eq!(input.choice_text(0), Some("为什么这样呀"));
    };
    paused(&input);
    for ch in "so".chars() {
        assert!(matches!(
            input.apply(Key::Type(ch), &engine),
            Outcome::Preview
        ));
    }
    assert_eq!(input.choice_text(0), Some("为什么这样压缩"));
    for _ in 0..2 {
        assert!(matches!(
            input.apply(Key::Erase(true), &engine),
            Outcome::Preview
        ));
    }
    paused(&input);
    assert!(matches!(input.apply(Key::Confirm,&engine),Outcome::Commit(s) if s=="为什么这样呀"));
}

#[test]
fn particles_and_long_words_preserve_real_homophones() {
    let engine = shared_model();
    for (keys, goal) in [
        ("nihcya", "你好呀"),
        ("keyiya", "可以呀"),
        ("uiuiya", "试试呀"),
        ("vfdema", "真的吗"),
        ("niuone", "你说呢"),
        ("keyiaa", "可以啊"),
        ("zdjmla", "再见啦"),
        ("zfmela", "怎么啦"),
        ("yuqiciyznaxp", "语气词有哪些"),
        ("yuqiciuiufme", "语气词是什么"),
        ("baufmenagold", "把什么拿过来"),
        ("uiuibamfgruh", "试试把门关上"),
        ("yiba", "一把"),
        ("xxba", "下巴"),
        ("hcma", "号码"),
        ("icuiksvi", "超时控制"),
        ("uuziuivs", "数字时钟"),
    ] {
        let mut input = type_keys(&engine, keys);
        assert_eq!(input.choice_text(0), Some(goal), "{keys}");
        assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == goal));
    }
}

#[test]
fn exact_and_corrected_leaders_survive_incremental_input_and_commit() {
    let engine = shared_model();
    for (keys, word) in [
        ("hcba", "好吧"),
        ("iijm", "时间"),
        ("wwuubudp", "为数不多"),
        ("byuihcrfxb", "不识好人心"),
        ("moyixptefu", "莫伊谢耶夫"),
        ("aidamoxk", "AI大模型"),
        ("ysgittijn", "用Git提交"),
        ("yehoicbujb", "野火烧不尽"),
        ("uzigtidcujdm", "瘦成一道闪电"),
        ("csquyhdjsrjnnh", "熊去氧胆酸胶囊"),
    ] {
        let mut input = type_keys(&engine, keys);
        assert_eq!(input.choice_text(0), Some(word), "{keys}");
        assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == word));
    }
}

#[test]
fn neighbor_correction_can_win_but_never_overrides_the_off_switch() {
    let engine = shared_model();
    let default = type_keys(&engine, "nuhc");
    assert_eq!(default.choice_text(0), Some("你好"));
    let mut exact = Input::default().with_settings(Settings::new(5, false));
    for ch in "nuhc".chars() {
        exact.apply(Key::Type(ch), &engine);
    }
    assert!(!(0..exact.choice_count()).any(|i| exact.choice_text(i) == Some("你好")));
}

#[test]
fn crowded_corrections_can_be_picked_without_displacing_exact_choices() {
    let engine = shared_model();
    for (keys, first, target) in [
        ("jijx", "几家", "计划"),
        ("vghc", "正好", "账号"),
        ("vfdr", "诊断", "真的"),
        ("uuqk", "抒情", "事情"),
        ("lmxu", "连续", "联系"),
    ] {
        let mut input = type_keys(&engine, keys);
        assert_eq!(input.choice_text(0), Some(first));
        assert!((1..5).any(|i| matches!(&input.choices[i].target,
            Choice::Prefix(p) if first.starts_with(&p.text))));
        assert!(
            (1..10).any(|i| input.choice_text(i) == Some(target)),
            "{keys}"
        );
        assert!(input.choices.windows(2).all(|p| p[0].score >= p[1].score));
        assert!(matches!(pick(&mut input, &engine, target), Outcome::Commit(s) if s == target));
    }
    for (keys, word, limit) in [
        ("jbhh", "金航", 6),
        ("qudc", "去到", 7),
        ("xkxk", "猩猩", 10),
    ] {
        let input = type_keys(&engine, keys);
        assert!(
            (0..limit).any(|i| input.choice_text(i) == Some(word)),
            "{keys} {word}"
        );
    }
}

#[test]
fn short_words_and_prefixes_are_ranked_before_paging() {
    let engine = shared_model();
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
        input.choices[1..DEFAULT_PAGE_SIZE]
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
fn frequent_homophones_are_on_the_first_page_and_pick_the_displayed_word() {
    let engine = shared_model();
    for (keys, goal) in [
        ("wwxb", "微信"),
        ("wwbo", "微博"),
        ("uzdc", "收到"),
        ("jmli", "简历"),
        ("tsui", "同事"),
        ("viih", "职场"),
        ("whke", "网课"),
    ] {
        let mut input = type_keys(&engine, keys);
        let index = (0..DEFAULT_PAGE_SIZE)
            .find(|&i| input.choice_text(i) == Some(goal))
            .unwrap_or_else(|| panic!("{keys} missing {goal} on first page"));
        assert!(
            matches!(input.apply(Key::Pick(index), &engine), Outcome::Commit(text) if text == goal)
        );
    }
}

#[test]
fn build_unlisted_word_with_a_prefix_and_keep_raw_keys_editable() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "xkhe");
    let original = input.display.text.clone();
    let first = input.candidates.text(0);
    assert!(matches!(pick(&mut input, &engine, "行"), Outcome::Preview));
    assert_eq!(input.candidates.code, "he");
    assert_eq!(input.display.text, "行he");
    assert_eq!(input.display.selection(4..4), 3..3);
    assert_eq!(input.display.byte_selection(4..4), 5..5);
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
fn personal_word_is_both_a_continuous_conversion_and_an_editable_prefix() {
    let engine = shared_model();
    let mut session = Session::default();
    session.set_dictionary([("xkhe".into(), "行鹤".into())]);
    let mut input = Input::new(session, String::new());
    for ch in "xkhe".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.choice_text(0), Some("行鹤"));
    for ch in "uurufa".chars() {
        input.apply(Key::Type(ch), &engine);
        assert!((0..DEFAULT_PAGE_SIZE).any(|i| input.choice_text(i) == Some("行鹤")));
    }
    assert_eq!(input.choice_text(0), Some("行鹤输入法"));
    assert_eq!(input.display.text, "xk'he'uu'ru'fa");
    assert!(matches!(
        pick(&mut input, &engine, "行鹤"),
        Outcome::Preview
    ));
    assert_eq!(input.candidates.code, "uurufa");
    assert_eq!(input.choice_text(0), Some("输入法"));
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.candidates.code, "xkheuurufa");
    assert_eq!(input.choice_text(0), Some("行鹤输入法"));
    assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == "行鹤输入法"));
}

#[test]
fn repeated_personal_character_can_commit_together_or_one_at_a_time() {
    let model = shared_model();
    let start = || {
        let mut session = Session::default();
        session.set_dictionary([("en".into(), "嗯".into())]);
        let mut input = Input::new(session, String::new());
        for ch in "enen".chars() {
            input.apply(Key::Type(ch), &model);
        }
        input
    };
    let mut input = start();
    assert_eq!(input.display.text, "en'en");
    assert!(input.choice_count() > DEFAULT_PAGE_SIZE);
    input.apply(Key::Page(true), &model);
    assert_eq!(input.page(), 1);
    input.apply(Key::Page(false), &model);
    assert_eq!(input.page(), 0);
    assert_eq!(input.choice_text(0), Some("嗯嗯"));
    assert_eq!(input.custom_word(0), None);
    let first = (0..input.choice_count())
        .filter(|&i| input.choice_text(i) == Some("嗯"))
        .collect::<Vec<_>>();
    assert_eq!(first.len(), 1);
    assert!(first[0] < DEFAULT_PAGE_SIZE);
    assert_eq!(input.custom_word(first[0]), Some(("en", "嗯")));
    assert!(matches!(pick(&mut input, &model, "嗯"), Outcome::Preview));
    assert_eq!(input.candidates.code, "en");
    assert_eq!(input.choice_text(0), Some("嗯"));
    input.apply(Key::Erase(true), &model);
    assert_eq!(input.candidates.code, "enen");
    assert_eq!(input.choice_text(0), Some("嗯嗯"));
    assert!(matches!(input.apply(Key::Confirm, &model), Outcome::Commit(text) if text == "嗯嗯"));

    let mut input = start();
    assert!(matches!(pick(&mut input, &model, "嗯"), Outcome::Preview));
    assert!(matches!(input.apply(Key::Confirm, &model), Outcome::Commit(text) if text == "嗯嗯"));

    let mut wide = start().with_settings(Settings::new(10, true));
    assert_eq!(wide.page_size(), 10);
    let last_page = (wide.choice_count() - 1) / wide.page_size();
    for page in 1..=last_page {
        wide.apply(Key::Page(true), &model);
        assert_eq!(wide.page(), page);
        assert!(wide.choice_text(page * wide.page_size()).is_some());
    }
    wide.apply(Key::Page(true), &model);
    assert_eq!(wide.page(), last_page);
    for page in (0..last_page).rev() {
        wide.apply(Key::Page(false), &model);
        assert_eq!(wide.page(), page);
    }
    assert_eq!(wide.choice_text(0), Some("嗯嗯"));
}

#[test]
fn only_the_dictionary_prefix_is_removable_in_a_longer_conversion() {
    let model = shared_model();
    let mut session = Session::default();
    session.set_dictionary([("xkhe".into(), "行鹤".into())]);
    let mut input = Input::new(session, String::new());
    for ch in "xkheuurufa".chars() {
        input.apply(Key::Type(ch), &model);
    }
    assert_eq!(input.choice_text(0), Some("行鹤输入法"));
    assert_eq!(input.custom_word(0), None);
    assert_eq!(
        (0..input.choice_count())
            .filter_map(|i| input.custom_word(i))
            .collect::<Vec<_>>(),
        [("xkhe", "行鹤")]
    );
    assert!(input.custom_word(usize::MAX).is_none());
    for keys in ["ciku", "xhimver"] {
        let other = type_keys(&model, keys);
        assert!((0..other.choice_count()).all(|i| other.custom_word(i).is_none()));
    }
}

#[cfg(windows)]
#[test]
fn removal_matches_the_displayed_entry_and_keeps_an_identical_model_candidate() {
    let model = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    let editor = Personal::open(dir.path()).unwrap();
    personal.learn("ciku", "词库").unwrap();
    let mut input = Input::new(personal.session(), String::new());
    for ch in "ciku".chars() {
        input.apply(Key::Type(ch), &model);
    }
    assert_eq!(input.custom_word(0), Some(("ciku", "词库")));
    assert!(!input.remove_custom_word(1, &personal, &model));
    // Same spelling, but another client upgraded the entry from learned to manual.
    editor
        .save(
            &editor.refresh().unwrap(),
            Some(("ciku", "词库")),
            "ciku",
            "词库",
        )
        .unwrap();
    assert!(!input.remove_custom_word(0, &personal, &model));
    assert_eq!(input.custom_word(0), Some(("ciku", "词库")));
    assert!(!personal.words().get("ciku")[0].learned);
    assert!(input.remove_custom_word(0, &personal, &model));
    assert_eq!(input.custom_word(0), None);
    assert_eq!(input.choice_text(0), Some("词库"));
    assert_eq!(input.edit.keys(), "ciku");
    assert_eq!(input.edit.selection(), 4..4);
    assert!(editor.refresh().unwrap().get("ciku").is_empty());
    assert!(matches!(input.apply(Key::Confirm, &model), Outcome::Commit(s) if s == "词库"));
}

#[cfg(windows)]
#[test]
fn removing_the_active_word_preserves_context_and_locked_prefixes() {
    let model = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    personal.learn("xkhe", "行鹤").unwrap();
    personal.learn("uurufa", "输入发").unwrap();
    let mut input = Input::new(personal.session(), "使用".into());
    for ch in "xkheuurufa".chars() {
        input.apply(Key::Type(ch), &model);
    }
    assert!(matches!(pick(&mut input, &model, "行鹤"), Outcome::Preview));
    assert_eq!(input.custom_word(0), Some(("uurufa", "输入发")));
    input.apply(Key::Step(true), &model);
    assert!(input.remove_custom_word(0, &personal, &model));
    assert_eq!(input.context, "使用");
    assert_eq!(input.highlighted, 0);
    assert_eq!(input.edit.keys(), "xkheuurufa");
    assert_eq!(input.edit.selection(), 10..10);
    assert_eq!(input.candidates.prefix, "行鹤");
    assert_eq!(input.candidates.code, "uurufa");
    assert_eq!(input.choice_text(0), Some("输入法"));
    assert_eq!(input.custom_word(0), None);
    input.apply(Key::Erase(true), &model);
    assert_eq!(input.candidates.code, "xkheuurufa");
    assert_eq!(personal.words().iter().count(), 1);
    assert_eq!(personal.words().get("xkhe")[0].text, "行鹤");
}

#[test]
fn choose_partial_word_then_character_and_undo_in_reverse_order() {
    let engine = shared_model();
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
fn alternate_menu_choices_follow_the_live_order_and_survive_restart() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    let type_with = |code: &str, session| {
        let mut input = Input::new(session, String::new());
        for ch in code.chars() {
            assert!(matches!(
                input.apply(Key::Type(ch), &engine),
                Outcome::Preview
            ));
        }
        input
    };
    let mut saved = Vec::new();
    for (code, pair) in [
        ("ya", ["呀", "亚"]),
        ("jijm", ["纪检", "基建"]),
        ("buzdxm", ["不在线", "不再现"]),
    ] {
        let initial = type_with(code, Session::default());
        let original = initial.choice_text(0).unwrap().to_owned();
        let word = pair.into_iter().find(|word| *word != original).unwrap();
        let mut picks = 0;
        loop {
            let mut input = type_with(code, personal.session());
            let index = (0..input.choice_count())
                .find(|&i| input.choice_text(i) == Some(word))
                .unwrap_or_else(|| panic!("missing {word} in the menu for {code}"));
            if index == 0 {
                break;
            }
            assert!(picks < 32, "{word} never reached first place");
            for _ in 0..index / input.page_size() {
                input.apply(Key::Page(true), &engine);
            }
            let key = Key::Pick(index % input.page_size());
            let Outcome::Commit(text) = input.apply(key, &engine) else {
                panic!("menu selection failed for {word}");
            };
            assert_eq!(text, word);
            assert_eq!(
                input.learning(key, &engine, &text).unwrap().save(&personal),
                None
            );
            picks += 1;
        }
        assert!(picks > 0);
        saved.push((code, word, original));
    }
    drop(personal);
    let reopened = Personal::open(dir.path()).unwrap();
    assert!(reopened.words().is_empty());
    for (code, word, original) in saved {
        assert_eq!(
            type_with(code, reopened.session()).choice_text(0),
            Some(word)
        );
        assert_eq!(
            type_with(code, Session::default()).choice_text(0),
            Some(original.as_str())
        );
    }
}

#[test]
fn repeated_explicit_picks_reach_the_first_page_then_become_the_default() {
    let engine = shared_model();
    for code in ["ya", "ua"] {
        let dir = tempfile::tempdir().unwrap();
        let personal = Personal::open(dir.path()).unwrap();
        let compose = |session| {
            let mut input = Input::new(session, String::new());
            for ch in code.chars() {
                assert!(matches!(
                    input.apply(Key::Type(ch), &engine),
                    Outcome::Preview
                ));
            }
            input
        };

        // Exercise a real off-page character even when common particles
        // have moved onto the first page in a newer model.
        let initial = compose(Session::default());
        let word = initial.choice_text(DEFAULT_PAGE_SIZE).unwrap();
        assert_eq!(word.chars().count(), 1);
        assert!(word.chars().all(|ch| ('一'..='鿿').contains(&ch)));
        for picks in 0..50 {
            let mut input = compose(personal.session());
            let index = (0..input.choice_count())
                .find(|&i| input.choice_text(i) == Some(word))
                .unwrap();
            if picks == 0 {
                assert!(index >= DEFAULT_PAGE_SIZE, "{word} should start off-page");
            }
            if picks >= 10 {
                assert!(index < 5, "{word} ranked {} after {picks} picks", index + 1);
            }
            if index == 0 {
                break;
            }
            for _ in 0..index / input.page_size() {
                input.apply(Key::Page(true), &engine);
            }
            let key = Key::Pick(index % input.page_size());
            let Outcome::Commit(text) = input.apply(key, &engine) else {
                panic!("expected a full commit for {word}");
            };
            assert_eq!(text, word);
            let learning = input.learning(key, &engine, &text).unwrap();
            assert_eq!(learning.save(&personal), None);
        }

        drop(personal);
        let reopened = Personal::open(dir.path()).unwrap();
        assert!(reopened.words().is_empty());
        let mut input = compose(reopened.session());
        assert_eq!(input.choice_text(0), Some(word));
        assert!(matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == word));
        assert!(input.learning(Key::Confirm, &engine, word).is_none());
    }
}

#[test]
fn learn_only_a_deliberately_assembled_chinese_word() {
    let engine = shared_model();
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
    let engine = shared_model();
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
    assert!(last_prefix >= DEFAULT_PAGE_SIZE);
    let last = input.choice_text(last_prefix).unwrap().to_owned();
    assert!(matches!(pick(&mut input, &engine, &last), Outcome::Preview));
    assert_eq!(input.page(), 0);
    assert_eq!(input.candidates.prefix, format!("你好，{last}"));
    assert_eq!(input.candidates.code, "he");
    input.apply(Key::Lock(true), &engine);
    pick(&mut input, &engine, "行");
    input.apply(Key::Move(Direction::Left, false), &engine);
    assert_eq!(input.display.text, "ni'hc,xk'he");
    input.apply(Key::Move(Direction::End, false), &engine);
    assert_eq!(input.display.text, "ni'hc,行he");
    assert!(matches!(pick(&mut input, &engine, "鹤"), Outcome::Commit(s) if s=="你好，行鹤"));
}

#[test]
fn prefix_choices_leave_literals_numbers_and_explicit_selections_alone() {
    let engine = shared_model();
    for code in ["ai", "GitHub", "user_name", "3.14", "wohxle100yr", "a@b.cn"] {
        let input = type_keys(&engine, code);
        assert_eq!(input.choices.len(), input.candidates.items.len(), "{code}");
    }
    let mut input = type_keys(&engine, "xkhe");
    input.apply(Key::Move(Direction::Home, false), &engine);
    assert_eq!(input.choices.len(), input.candidates.items.len());
    input.apply(Key::Lock(false), &engine);
    assert_eq!(input.choices.len(), input.candidates.items.len());
}

#[test]
fn separators_follow_decoded_syllables_and_leave_literals_intact() {
    let engine = shared_model();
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
    let engine = shared_model();
    let mut input = Input::default();
    for ch in "code".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.display.text, "co'de");
    input.apply(Key::Move(Direction::Home, false), &engine);
    assert_eq!(input.choice_text(0), Some("错的"));
    assert!(matches!(
        pick(&mut input, &engine, "code"),
        Outcome::Preview
    ));
    assert_eq!(input.display.text, "code");
    for ch in "uurufa".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    assert_eq!(input.display.text, "code'uu'ru'fa");
}

#[test]
fn digit_labels_page_boundaries_and_navigation_share_the_configured_size() {
    let engine = shared_model();
    assert_eq!(Settings::new(0, true), Settings::default());
    assert_eq!(
        Settings::new(MAX_PAGE_SIZE + 1, false).page_size(),
        DEFAULT_PAGE_SIZE
    );
    assert_eq!(selection_index('x', 10), None);
    let input = type_keys(&engine, "ui");
    let expected = (0..input.choice_count())
        .map(|i| input.choice_text(i).unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(expected.len() > MAX_PAGE_SIZE);
    for size in 1..=MAX_PAGE_SIZE {
        let mut page = Input::default().with_settings(Settings::new(size, true));
        for ch in "ui".chars() {
            page.apply(Key::Type(ch), &engine);
        }
        assert_eq!(page.page_size(), size);
        for (i, key) in "1234567890".chars().enumerate() {
            assert_eq!(selection_index(key, size), (i < size).then_some(i));
        }
        assert!(matches!(
            page.apply(Key::Pick(size), &engine),
            Outcome::Preview
        ));
        assert_eq!(page.highlighted, 0);
        page.apply(Key::Page(true), &engine);
        assert_eq!(page.highlighted, size);
        assert_eq!(page.page(), 1);
        page.apply(Key::Step(false), &engine);
        assert_eq!(page.highlighted, size - 1);
        assert_eq!(page.page(), 0);
        let Outcome::Commit(selected) = page.apply(Key::Pick(size - 1), &engine) else {
            panic!("failed to select the last visible row")
        };
        assert_eq!(selected, expected[size - 1]);
    }
}

#[test]
fn arrows_cross_pages_without_changing_rank_or_editing_keys() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "ai");
    let ranked: Vec<_> = (0..input.choices.len())
        .map(|i| input.choice_text(i).unwrap().to_owned())
        .collect();
    assert!(ranked.len() > DEFAULT_PAGE_SIZE);
    let last = ranked.len() - 1;
    for (next, expected) in (0..=last)
        .map(|i| (true, (i + 1).min(last)))
        .chain((0..=last).rev().map(|i| (false, i.saturating_sub(1))))
    {
        assert!(matches!(
            input.apply(Key::Step(next), &engine),
            Outcome::Preview
        ));
        assert_eq!(input.highlighted, expected);
        assert_eq!(input.page(), expected / DEFAULT_PAGE_SIZE);
        assert_eq!(input.cursor, 2);
        assert_eq!(input.edit.keys(), "ai");
        assert!(
            matches!(input.apply(Key::Confirm, &engine), Outcome::Commit(s) if s == ranked[expected])
        );
        assert!(
            matches!(input.apply(Key::Pick(0), &engine), Outcome::Commit(s) if s == ranked[expected/DEFAULT_PAGE_SIZE*DEFAULT_PAGE_SIZE])
        );
    }
    input.apply(Key::Step(true), &engine);
    input.apply(Key::Page(true), &engine);
    assert_eq!(input.highlighted, DEFAULT_PAGE_SIZE);
    input.apply(Key::Step(false), &engine);
    input.apply(Key::Lock(false), &engine);
    assert_eq!(input.candidates.text(0), ranked[DEFAULT_PAGE_SIZE - 1]);
    assert_eq!(input.highlighted, 0);
}

#[test]
fn highlighted_prefix_can_be_confirmed_and_undone() {
    let engine = shared_model();
    let mut input = type_keys(&engine, "ciku");
    input.apply(Key::Step(true), &engine);
    assert_eq!(input.display.text, "ci'ku");
    assert!(matches!(
        input.apply(Key::Confirm, &engine),
        Outcome::Preview
    ));
    assert_eq!(input.display.text, "词ku");
    assert_eq!(input.highlighted, 0);
    input.apply(Key::Erase(true), &engine);
    assert_eq!(input.display.text, "ci'ku");
    input.apply(Key::Step(true), &engine);
    assert!(matches!(input.apply(Key::Literal, &engine), Outcome::Commit(s) if s == "ciku"));
    input.apply(Key::Type('a'), &engine);
    assert_eq!(input.highlighted, 0);
}

#[test]
fn page_navigation_lock_and_commit() {
    let engine = shared_model();
    let mut input = Input::default();
    for ch in "ai".chars() {
        input.apply(Key::Type(ch), &engine);
    }
    let sixth = input.candidates.text(DEFAULT_PAGE_SIZE);
    assert!(!sixth.is_empty());
    input.apply(Key::Page(false), &engine);
    assert_eq!(input.page(), 0);
    input.apply(Key::Page(true), &engine);
    assert_eq!(input.page(), 1);
    assert!(matches!(input.apply(Key::Pick(0),&engine),Outcome::Commit(s) if s==sixth));
    input.apply(Key::Lock(false), &engine);
    assert_eq!(input.candidates.text(0), sixth);
    assert_eq!(input.page(), 0);
    assert_eq!(input.edit.locked().len(), 1);
    input.apply(Key::Lock(true), &engine);
    assert_eq!(input.edit.locked().len(), 0);
    for _ in 0..input.candidates.items.len() {
        input.apply(Key::Page(true), &engine);
    }
    assert_eq!(
        input.page(),
        (input.candidates.items.len() - 1) / DEFAULT_PAGE_SIZE
    );
}

#[test]
fn edit_limit_and_selection_replacement() {
    let engine = shared_model();
    let mut input = Input::default();
    for _ in 0..MAX_KEYS {
        input.apply(Key::Type('1'), &engine);
    }
    input.apply(Key::Type('x'), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS);
    input.apply(Key::Move(Direction::Left, true), &engine);
    input.apply(Key::Type('2'), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS);
    assert!(input.edit.keys().ends_with('2'));
    input.apply(Key::Move(Direction::Home, false), &engine);
    input.apply(Key::Erase(false), &engine);
    assert_eq!(input.edit.keys().len(), MAX_KEYS - 1);
}

#[test]
fn frequency_requires_an_exact_alternative_with_a_chinese_reading() {
    let engine = shared_model();
    let eligible =
        |i: &Input, text: &str| !i.edit.alternatives(&engine, &i.candidates, text).is_empty();
    let mut input = type_keys(&engine, "buzdxm");
    assert_eq!(input.candidates.text(0), "不在线");
    assert!(eligible(&input, "不再现"));
    for excluded in ["不在线", "不再现。", "不", "不在", "buzdxm", "错误词"] {
        assert!(!eligible(&input, excluded));
    }
    pick(&mut input, &engine, "不");
    assert!(!eligible(&input, "不再现"));
    // The same spelling can also have perfectly valid Chinese alternatives.
    for (code, text) in [
        ("aidamoxk", "AI大模型"),
        ("code", "code"),
        ("scrollWidth", "scrollWidth"),
    ] {
        let i = type_keys(&engine, code);
        assert!(i.candidates.rank(text).is_some());
        assert!(!eligible(&i, text));
    }
    for (code, text) in [
        ("ai", "艾"),
        ("woysxkheuurufa", "我用行和输入法"),
        ("woysgittijn", "我用git提交"),
    ] {
        let i = type_keys(&engine, code);
        assert!(eligible(&i, text), "{code} {text}");
    }
    for code in ["buzdxm,", "buzdx", "buzdxm100"] {
        let i = type_keys(&engine, code);
        for row in i.candidates.items.iter() {
            assert!(!eligible(&i, &row.text), "unexpected learning for {code}");
        }
    }
}

#[test]
fn version_is_an_exact_local_query_and_never_a_learned_candidate() {
    let engine = shared_model();
    let mut input = Input::new(Session::default(), "测试隐私".into());
    for ch in "xhimve".chars() {
        input.apply(Key::Type(ch), &engine);
        assert!(!input.is_info());
    }
    input.apply(Key::Type('r'), &engine);
    assert!(input.is_info());
    assert!(input.choices.is_empty());
    assert_eq!(input.display.text, "xhimver");
    assert_eq!(input.choice_count(), 2);
    assert_eq!(
        input.choice_text(0),
        Some(concat!("行鹤 ", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(
        input.choice_text(1).unwrap(),
        format!("模型 {}", engine.fingerprint)
    );
    assert_eq!(input.choice_text(2), None);
    let empty = type_keys(&engine, "xhimver");
    assert_eq!(empty.info, input.info);
    assert!(input.learning(Key::Confirm, &engine, "xhimver").is_none());
    assert!(matches!(
        input.apply(Key::Confirm, &engine),
        Outcome::Cancel
    ));
    assert!(matches!(input.apply(Key::Cancel, &engine), Outcome::Cancel));
    assert!(matches!(input.apply(Key::Literal, &engine), Outcome::Commit(s) if s=="xhimver"));
    input.apply(Key::Type('s'), &engine);
    assert!(!input.is_info());
    assert!(!input.choices.is_empty());
    input.apply(Key::Erase(true), &engine);
    assert!(input.is_info());
    input.apply(Key::Erase(true), &engine);
    assert!(!input.is_info());
    assert!(!type_keys(&engine, "Xhimver").is_info());
}
