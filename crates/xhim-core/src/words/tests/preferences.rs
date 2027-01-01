use super::*;

#[test]
fn single_word_mixed_and_extended_preferences_survive_restart() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    let examples = [
        ("ai", "艾", 8),
        ("uiysid", "使用ID", 4),
        ("uiyslmjp", "使用连接", 6),
        ("buhvtnvgme", "不会调整Me", 24),
    ];
    for (code, word, picks) in examples {
        let mut edit = crate::Preedit::default();
        assert!(edit.replace(0..0, code));
        for _ in 0..picks {
            let result = session.compose_edit(&model, &edit, "", false);
            if result.text(0) == word {
                assert!(edit.alternatives(&model, &result, word).is_empty());
                break;
            }
            let selected = edit.alternatives(&model, &result, word);
            assert_eq!(selected, [(code, word)]);
            personal.record(selected[0].0, selected[0].1);
        }
        assert_eq!(
            session.compose(&model, code, "", false).text(0),
            word,
            "{code}"
        );
    }
    drop(personal);
    assert_eq!(counts(dir.path()).len(), examples.len());
    let reopened = Personal::open(dir.path())?;
    let mut session = reopened.session();
    for (code, word, _) in examples {
        assert_eq!(session.compose(&model, code, "", false).text(0), word);
        assert_ne!(
            Session::default().compose(&model, code, "", false).text(0),
            word
        );
    }
    Ok(())
}

#[test]
fn complete_words_keep_learning_beyond_the_first_few_selections() -> Result<()> {
    let engine = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    for (keys, word) in [("uiys", "试用"), ("jmli", "简历"), ("buzdxm", "不再现")] {
        let mut edit = crate::Preedit::default();
        assert!(edit.replace(0..0, keys));
        let mut previous = f64::INFINITY;
        for picks in 0..=32 {
            let r = session.compose_edit(&engine, &edit, "", true);
            let cost = r.items.iter().find(|r| r.text == word).unwrap().cost;
            assert!(
                cost < previous,
                "{word} stopped improving after {picks} picks"
            );
            previous = cost;
            if r.text(0) == word {
                assert!(picks > 4);
                break;
            }
            assert!(picks < 32, "{word} never reached first place");
            assert_eq!(edit.alternatives(&engine, &r, word), [(keys, word)]);
            personal.record(keys, word);
        }
    }
    Ok(())
}

#[test]
fn mixed_preference_compares_against_the_unmodified_best_cost() -> Result<()> {
    let engine = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let row = |text: &str, cost| crate::Candidate {
        text: text.into(),
        parts: vec!["uiys".into(), "id".into()],
        syllables: vec![0..2, 2..4],
        kind: "exact",
        cost,
    };
    let gap = |context: &str, reverse| {
        let mut rows = [row("使用ID", 15.), row("使用id", 10.)];
        if reverse {
            rows.reverse();
        }
        personal
            .index
            .scores
            .adjust(&engine, "uiysid", context, &mut rows);
        if reverse {
            rows.reverse();
        }
        rows[0].cost - rows[1].cost
    };
    for _ in 0..4 {
        personal.record("uiysid", "使用ID");
    }
    let initial = gap("", false);
    assert!(initial > 0.);
    for _ in 4..50 {
        personal.record("uiysid", "使用ID");
    }
    let learned = gap("", false);
    assert!(learned < 0.);
    assert!((learned - gap("", true)).abs() < 1e-5);
    for prefix in ["请", "你好，"] {
        let remaining = gap(prefix, false);
        assert!(remaining > 0. && remaining < initial);
    }
    Ok(())
}

#[test]
fn standalone_history_respects_committed_text_and_spelling_evidence() -> Result<()> {
    let engine = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    let weak = [
        ("ciku", "此库", "词库"),
        ("xkhe", "行和", "星河"),
        ("buzdxm", "不再显", "不在线"),
    ];
    for _ in 0..100 {
        personal.record("ma", "马");
        personal.record("jijm", "纪检");
        for (keys, text, _) in weak {
            personal.record(keys, text);
        }
    }
    for (prefix, expected) in [
        ("是", "吗"),
        ("在", "吗"),
        ("验证", "码"),
        ("二维", "码"),
        ("干", "嘛"),
    ] {
        assert_eq!(
            session.compose(&engine, "ma", prefix, true).text(0),
            expected,
            "{prefix}"
        );
    }
    for (keys, text, expected) in weak {
        let r = session.compose(&engine, keys, "", true);
        assert_eq!(r.text(0), expected);
        assert!(r.rank(text).is_some(), "{text}");
    }
    assert_eq!(
        session.compose(&engine, "jijm", "铁路", false).text(0),
        "基建"
    );
    Ok(())
}

#[test]
fn saved_short_reply_stays_first_with_neighbor_correction_after_restart() -> Result<()> {
    let engine = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    // Replay the preferences saved when the correction used to win.
    for _ in 0..10 {
        personal.record("hcba", "好吧");
    }
    drop(personal);
    assert_eq!(counts(dir.path()), [("好吧".into(), 10)]);

    let reopened = Personal::open(dir.path())?;
    let mut session = reopened.session();
    let mut edit = crate::Preedit::default();
    assert!(edit.replace(0..0, "hcba"));
    let result = session.compose_edit(&engine, &edit, "", true);
    let choices = engine.choices(&edit, &result);
    assert!(matches!(choices[0].target, crate::Choice::Whole(0)));
    assert_eq!(result.text(0), "好吧");
    let fresh = Session::default().compose(&engine, "hcba", "", true);
    assert_eq!(fresh.text(0), "好吧");
    assert!(result.items[0].cost < fresh.items[0].cost);
    Ok(())
}

#[test]
fn learned_word_competes_in_longer_input_without_saving_the_sentence() -> Result<()> {
    let model = model();
    let dir = tempdir()?;
    let writer = Personal::open(dir.path())?;
    let reader = Personal::open(dir.path())?;
    let mut session = reader.session();
    let cost = |s: &mut Session, code: &str, word: &str| {
        s.compose(&model, code, "", false)
            .items
            .iter()
            .find(|r| r.text == word)
            .unwrap_or_else(|| panic!("{word} missing for {code}"))
            .cost
    };
    let link = cost(&mut session, "uiyslmjp", "使用链接");
    let connection = cost(&mut session, "uiyslmjp", "使用连接");
    let before = cost(&mut session, "tajbtmbuzdxm", "他今天不在线");
    let other = cost(&mut session, "tajbtmbuzdxm", "她今天不在线");
    let mixed = cost(&mut session, "woysgittijn", "我用git提交");
    writer.record("lmjp", "链接");
    writer.record("buzdxm", "不在线");
    writer.record("woysgit", "我用git");
    writer.refresh()?;
    reader.refresh()?;
    assert!(cost(&mut session, "uiyslmjp", "使用链接") < link);
    assert_eq!(cost(&mut session, "uiyslmjp", "使用连接"), connection);
    assert!(cost(&mut session, "tajbtmbuzdxm", "他今天不在线") < before);
    assert!(cost(&mut session, "tajbtmbuzdxm", "她今天不在线") < other);
    assert!(cost(&mut session, "woysgittijn", "我用git提交") < mixed);
    assert_eq!(counts(dir.path()).len(), 3);
    Ok(())
}

#[test]
fn committing_a_long_alternative_keeps_only_the_changed_words() -> Result<()> {
    let model = model();
    let mut session = Session::default();
    let mut edit = crate::Preedit::default();
    let keys = "womfjbtmbuzdxmlema";
    assert!(edit.replace(0..0, keys));
    let r = session.compose_edit(&model, &edit, "", false);
    assert_eq!(r.text(0), "我们今天不在线了吗");
    assert!(edit.alternatives(&model, &r, &r.text(0)).is_empty());
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let selected = edit.alternatives(&model, &r, "我们今天不再现了吗");
    assert_eq!(selected, [("buzdxm", "不再现")]);
    for (code, text) in selected {
        personal.record(code, text);
    }
    drop(personal);
    assert_eq!(counts(dir.path()), [("不再现".into(), 1)]);
    Ok(())
}

#[test]
fn alternative_from_the_extended_character_list_moves_within_that_tier() -> Result<()> {
    let engine = model();
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let mut session = personal.session();
    let code = "ui";
    let before = session.compose(&engine, code, "", false);
    let tail = before.items.iter().position(|r| r.cost == 1000.).unwrap();
    let picked = &before.items[tail + 1].text;
    personal.record(code, picked);
    let after = session.compose(&engine, code, "", false);
    assert_eq!(&after.items[tail].text, picked);
    assert_eq!(before.text(0), after.text(0));
    Ok(())
}

#[test]
fn edited_alternative_requires_an_intact_lock() {
    let model = model();
    let mut session = Session::default();
    let mut edit = crate::Preedit::default();
    let code = "uiyslmjpdakd";
    assert!(edit.replace(0..0, code));
    assert!(edit.select(4..8));
    let result = session.compose_edit(&model, &edit, "", false);
    assert_eq!(result.code, "lmjp");
    let pick = result
        .items
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, r)| r.text == "链接" || r.text == "连接")
        .unwrap();
    assert!(edit.lock(&result, pick.0));
    let locked = session.compose_edit(&model, &edit, "", false);
    assert_eq!(
        edit.alternatives(&model, &locked, &locked.text(0)),
        [("lmjp", pick.1.text.as_str())]
    );
    assert!(edit.replace(4..8, "lmjp"));
    let unlocked = session.compose_edit(&model, &edit, "", false);
    assert!(
        edit.alternatives(&model, &unlocked, &unlocked.text(0))
            .is_empty()
    );
}

#[test]
fn short_preferences_do_not_stack_or_match_inside_an_identifier() -> Result<()> {
    use crate::Candidate;
    let dir = tempdir()?;
    let personal = Personal::open(dir.path())?;
    let engine = model();
    let score = |code: &str, text: &str| {
        let mut row = Candidate {
            text: text.into(),
            parts: Vec::new(),
            syllables: Vec::new(),
            kind: "exact",
            cost: 0.,
        };
        personal
            .index
            .scores
            .adjust(&engine, code, "前文", std::slice::from_mut(&mut row));
        -row.cost
    };
    for _ in 0..10 {
        personal.record("ai", "艾");
        personal.record("uiysid", "使用ID");
        personal.record("lmjp", "链接");
        personal.record("uiyslmjp", "使用链接");
        personal.record("buzdxm", "不在线");
    }
    assert_eq!(score("ai", "艾"), 0.6);
    assert_eq!(score("aida", "艾达"), 0.);
    assert_eq!(score("uiysid", "使用ID"), 1.2);
    assert_eq!(score("uiysid", "使用id"), 0.);
    assert_eq!(score("uiyside", "使用IDE"), 0.);
    assert_eq!(score("uiyslmjplmjp", "使用链接链接"), 1.2);
    assert_eq!(score("buzdxmbuzdxm", "不在线不在线"), 1.2);
    assert_eq!(score("buzdxm", "不在现"), 0.);
    assert_eq!(score("buzdxx", "不在线"), 0.);
    Ok(())
}

#[test]
fn extended_alternatives_do_not_store_unrelated_changes_or_literals() {
    use crate::Candidate;
    let row = |text: &str| Candidate {
        text: text.into(),
        kind: "exact",
        parts: vec![
            "ta".into(),
            "jbtm".into(),
            "buzdxm".into(),
            "lema".into(),
            "ni".into(),
        ],
        syllables: vec![],
        cost: 0.,
    };
    let code = "tajbtmbuzdxmlemani";
    let original = row("他今天不在线了吗你");
    assert!(crate::frequency::changed_span(code, &original, &row("她今天不在线了吗拟")).is_none());
    for (k, s) in [
        ("abc", "abc"),
        ("uiysid", "使用IP"),
        ("ai1", "爱1"),
        ("aiai", "爱!"),
        ("ai", "ai"),
        ("ai", "🦢"),
        ("aaaaaaaaaaaaaaaaaa", "一二三四五六七八九"),
    ] {
        assert!(Pair::new(k, s).is_none());
    }
}
