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
        assert!(!personal.words().entries.contains_key(&code));
        assert_eq!(learning.save(&personal), Some(true));
        assert!(personal.words().is_learned(&code));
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
    assert!(commit(&mut input, &engine, Key::Pick(1), "Gemini").is_none());
    assert!(!personal.words().entries.contains_key("gem"));
    let mut other = type_in(&engine, personal.session(), "GeM");
    assert!(other.remove_custom_word(1, &personal, &engine));
    assert!(other.custom_word(1).is_none());
    drop(personal);
    let reopened = Personal::open(dir.path()).unwrap();
    assert!(!reopened.words().entries.contains_key("gemini"));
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
        assert_eq!(personal.words().entries["gemini"], "Gemini");
        personal.remove(&personal.words(), "gemini").unwrap();
    }
    personal
        .save(&personal.words(), None, "gemini", "双子座")
        .unwrap();
    let mut input = type_in(&engine, personal.session(), "Gemini");
    assert!(commit(&mut input, &engine, Key::Literal, "Gemini").is_none());
    assert_eq!(personal.words().entries["gemini"], "双子座");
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
    assert_eq!(words.entries.len(), 1);
    assert_eq!(words.entries["python"], "Python");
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
