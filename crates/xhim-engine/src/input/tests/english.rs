use super::*;

fn commit(input: &mut Input, engine: &Engine, key: Key, expected: &str) -> Option<Learning> {
    let Outcome::Commit(text) = input.apply(key, engine) else {
        panic!("expected a commit for {expected}");
    };
    assert_eq!(text, expected);
    input.learning(key, engine, &text)
}

#[test]
fn literal_words_survive_restart_and_complete_without_replacing_the_default() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    for (word, key) in [
        ("Gemini", Key::Literal),
        ("ChatGPT", Key::Toggle),
        ("DeepSeek", Key::Literal),
        ("GitHub", Key::Toggle),
        ("mytoolbox", Key::Literal),
    ] {
        let mut input = type_in(&engine, personal.session(), word);
        let learning = commit(&mut input, &engine, key, word).unwrap();
        let code = word.to_ascii_lowercase();
        // The frontend may drop a pending commit without acknowledging it.
        assert!(personal.words().get(&code).is_empty());
        assert_eq!(learning.save(&personal), Some(true));
        assert!(personal.words().get(&code)[0].learned);
        let mut next = type_in(&engine, personal.session(), &code);
        assert_eq!(next.custom_word(0), Some((code.as_str(), word)));
        assert!(commit(&mut next, &engine, Key::Confirm, word).is_none());
    }
    drop(personal);
    let personal = Personal::open(dir.path()).unwrap();
    for keys in ["gemini", "Gemini", "GEMINI"] {
        let input = type_in(&engine, personal.session(), keys);
        assert_eq!(input.choice_text(0), Some("Gemini"));
        assert_eq!(input.custom_word(0), Some(("gemini", "Gemini")));
    }
    let mut input = type_in(&engine, personal.session(), "gem");
    assert_eq!(
        input.choice_text(0),
        type_keys(&engine, "gem").choice_text(0)
    );
    assert_eq!(input.custom_word(1), Some(("gemini", "Gemini")));
    let selected = commit(&mut input, &engine, Key::Pick(1), "Gemini").unwrap();
    assert_eq!(selected.save(&personal), None);
    assert!(personal.words().get("gem").is_empty());
    let mut other = type_in(&engine, personal.session(), "GeM");
    assert!(other.remove_custom_word(1, &personal, &engine));
    assert!(other.custom_word(1).is_none());
    drop(personal);
    let reopened = Personal::open(dir.path()).unwrap();
    assert!(reopened.words().get("gemini").is_empty());
    assert_eq!(
        type_in(&engine, reopened.session(), "gemini").choice_text(0),
        type_keys(&engine, "gemini").choice_text(0)
    );
}

#[test]
fn deliberate_english_picks_keep_the_selected_case_and_respect_manual_entries() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    let original = type_keys(&engine, "gemini");
    let index = (0..original.choice_count())
        .find(|&i| original.choice_text(i) == Some("Gemini"))
        .unwrap();
    assert_ne!(index, 0);
    for key in [
        Key::Confirm,
        Key::Pick(index % original.page_size()),
        Key::Candidate {
            index,
            confirm: true,
        },
    ] {
        let mut input = type_in(&engine, personal.session(), "gemini");
        match key {
            Key::Pick(_) => {
                for _ in 0..index / input.page_size() {
                    input.apply(Key::Page(true), &engine);
                }
            }
            Key::Confirm => input.highlight(index),
            _ => {}
        }
        let learning = commit(&mut input, &engine, key, "Gemini").unwrap();
        assert_eq!(learning.save(&personal), Some(true));
        assert_eq!(personal.words().get("gemini")[0].text, "Gemini");
        personal
            .remove(&personal.words(), "gemini", "Gemini")
            .unwrap();
    }
    personal
        .save(&personal.words(), None, "gemini", "双子座")
        .unwrap();
    let mut input = type_in(&engine, personal.session(), "Gemini");
    let learned = commit(&mut input, &engine, Key::Literal, "Gemini").unwrap();
    assert_eq!(learned.save(&personal), Some(true));
    let saved = personal.words();
    assert_eq!(saved.get("gemini").len(), 2);
    assert!(!saved.find("gemini", "双子座").unwrap().1.learned);
    assert!(saved.find("gemini", "Gemini").unwrap().1.learned);
}

#[test]
fn picking_a_model_completion_learns_the_full_spelling_only() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    let mut input = type_keys(&engine, "pyth");
    let index = (0..input.choice_count())
        .find(|&i| input.choice_text(i) == Some("Python"))
        .unwrap();
    let key = Key::Candidate {
        index,
        confirm: true,
    };
    let learning = commit(&mut input, &engine, key, "Python").unwrap();
    assert_eq!(learning.save(&personal), Some(true));
    let words = personal.words();
    assert_eq!(words.iter().count(), 1);
    assert_eq!(words.get("python")[0].text, "Python");
    assert_eq!(
        type_in(&engine, personal.session(), "pyth").choice_text(0),
        type_keys(&engine, "pyth").choice_text(0)
    );
}

#[test]
fn raw_chinese_codes_commands_and_nonwords_do_not_become_english_pins() {
    let engine = shared_model();
    for raw in [
        "nihc",
        "ai",
        "jijm",
        "gemini",
        "xhimver",
        "GitHub.com",
        "Code,GitHub!",
        "Test123",
        "user_name",
        "a@b.cn",
    ] {
        let mut input = type_keys(&engine, raw);
        assert!(
            commit(&mut input, &engine, Key::Literal, raw).is_none(),
            "{raw}"
        );
    }
    let mut input = type_keys(&engine, "xkhe");
    assert!(matches!(pick(&mut input, &engine, "行"), Outcome::Preview));
    assert!(commit(&mut input, &engine, Key::Toggle, "xkhe").is_none());
    let input = type_keys(&engine, "Gemini");
    assert!(input.learning(Key::Cancel, &engine, "Gemini").is_none());
    assert!(input.learning(Key::Confirm, &engine, "GeMini").is_none());
}

#[test]
fn exact_group_tracks_picks_across_sources_restart_and_single_deletion() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let personal = Personal::open(dir.path()).unwrap();
    let mut input = type_in(&engine, personal.session(), "lina");
    assert!(matches!(pick(&mut input, &engine, "丽"), Outcome::Preview));
    let index = (0..input.choice_count())
        .find(|&i| input.choice_text(i) == Some("娜"))
        .unwrap();
    let last = Key::Candidate {
        index,
        confirm: true,
    };
    let add = commit(&mut input, &engine, last, "丽娜").unwrap();
    assert_eq!(add.save(&personal), Some(true));
    let mut input = type_in(&engine, personal.session(), "Lina");
    let add = commit(&mut input, &engine, Key::Literal, "Lina").unwrap();
    assert_eq!(add.save(&personal), Some(true));
    personal
        .save(&personal.words(), None, "LiNa", "莉娜")
        .unwrap();
    let check = |p: &Personal, expected: &[&str]| {
        let i = type_in(&engine, p.session(), "lina");
        for (n, &text) in expected.iter().enumerate() {
            assert_eq!(i.custom_word(n), Some(("lina", text)));
            assert_eq!(
                (0..i.choice_count())
                    .filter(|&j| i.choice_text(j) == Some(text))
                    .count(),
                1
            );
        }
        assert!(i.custom_word(expected.len()).is_none());
        i
    };
    let mut input = check(&personal, &["丽娜", "Lina", "莉娜"]);
    // A pending choice with no application acknowledgement does not count.
    let _ = commit(&mut input, &engine, Key::Pick(1), "Lina").unwrap();
    let mut input = check(&personal, &["丽娜", "Lina", "莉娜"]);
    let selected = commit(&mut input, &engine, Key::Pick(1), "Lina").unwrap();
    assert_eq!(selected.save(&personal), None);
    let mut input = check(&personal, &["Lina", "丽娜", "莉娜"]);
    input.apply(Key::Step(true), &engine);
    input.apply(Key::Step(true), &engine);
    commit(&mut input, &engine, Key::Confirm, "莉娜")
        .unwrap()
        .save(&personal);
    let mut input = type_in(&engine, personal.session(), "lina");
    let index = (0..3)
        .find(|&i| input.choice_text(i) == Some("莉娜"))
        .unwrap();
    commit(
        &mut input,
        &engine,
        Key::Candidate {
            index,
            confirm: true,
        },
        "莉娜",
    )
    .unwrap()
    .save(&personal);
    check(&personal, &["莉娜", "Lina", "丽娜"]);
    drop(personal);
    let reopened = Personal::open(dir.path()).unwrap();
    let mut input = check(&reopened, &["莉娜", "Lina", "丽娜"]);
    assert!(input.remove_custom_word(1, &reopened, &engine));
    check(&reopened, &["莉娜", "丽娜"]);
    assert!(input.remove_custom_word(0, &reopened, &engine));
    check(&reopened, &["丽娜"]);
}

#[test]
fn completion_selects_and_removes_the_full_case_sensitive_entry_only() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let p = Personal::open(dir.path()).unwrap();
    p.learn("gemini", "Gemini").unwrap();
    p.learn("gemini", "GEMINI").unwrap();
    p.learn("gem", "甲").unwrap();
    p.learn("gem", "乙").unwrap();
    let mut i = type_in(&engine, p.session(), "gem");
    assert_eq!(i.choice_text(0), Some("甲"));
    assert_eq!(i.choice_text(1), Some("乙"));
    let index = (2..i.choice_count())
        .find(|&j| i.choice_text(j) == Some("GEMINI"))
        .unwrap();
    let pick = Key::Candidate {
        index,
        confirm: true,
    };
    commit(&mut i, &engine, pick, "GEMINI").unwrap().save(&p);
    let next = type_in(&engine, p.session(), "gemini");
    assert_eq!(next.choice_text(0), Some("GEMINI"));
    let mut i = type_in(&engine, p.session(), "gem");
    assert_eq!(i.choice_text(0), Some("甲"));
    let index = (2..i.choice_count())
        .find(|&j| i.choice_text(j) == Some("GEMINI"))
        .unwrap();
    assert!(i.remove_custom_word(index, &p, &engine));
    assert_eq!(p.words().get("gem").len(), 2);
    assert_eq!(p.words().get("gemini").len(), 1);
    assert_eq!(p.words().get("gemini")[0].text, "Gemini");
}

#[test]
fn space_on_the_default_never_teaches_english_but_picking_the_same_row_does() {
    let engine = shared_model();
    for (keys, word) in [
        ("hello", "hello"),
        ("python", "Python"),
        ("github", "GitHub"),
    ] {
        let mut input = type_keys(&engine, keys);
        assert!(commit(&mut input, &engine, Key::Confirm, word).is_none());
        let mut input = type_keys(&engine, keys);
        assert!(matches!(
            commit(&mut input, &engine, Key::Pick(0), word),
            Some(Learning::CustomWord { code, text }) if code == keys && text == word
        ));
    }
}

#[test]
fn a_host_can_explicitly_choose_the_contextual_first_row() {
    let engine = shared_model();
    let dir = tempfile::tempdir().unwrap();
    let p = Personal::open(dir.path()).unwrap();
    let mut input = Input::new(p.session(), "生成式".into());
    for c in "ai".chars() {
        input.apply(Key::Type(c), &engine);
    }
    assert_eq!(input.choice_text(0), Some("AI"));
    assert!(input.learning(Key::Confirm, &engine, "AI").is_none());
    let select = Key::Candidate {
        index: 0,
        confirm: false,
    };
    assert!(matches!(input.apply(select, &engine), Outcome::Preview));
    let finalize = Key::Candidate {
        index: input.highlighted,
        confirm: true,
    };
    let selection = commit(&mut input, &engine, finalize, "AI").unwrap();
    assert!(p.words().is_empty());
    assert_eq!(selection.save(&p), Some(true));
    assert_eq!(
        type_in(&engine, p.session(), "ai").choice_text(0),
        Some("AI")
    );
}
