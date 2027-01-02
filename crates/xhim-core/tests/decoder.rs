use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, LazyLock},
};
use xhim_core::{Candidate, Engine, Mode, QueryOptions, Session};

const MODEL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../model");
static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::load(MODEL).unwrap());

#[test]
fn live_menu_preserves_ranked_readings_beyond_the_first_pages() {
    use xhim_core::{Choice, Preedit, SENTENCE_BEAM};
    for correct in [false, true] {
        let mut session = Session::default();
        let mut edit = Preedit::default();
        for keys in ["lwma", "dvma", "yivi"] {
            edit.sync(keys, keys.len()..keys.len());
            let result = session.compose_edit(&ENGINE, &edit, "", correct);
            let menu = ENGINE.choices(&edit, &result);
            let rows = ENGINE.query(
                keys,
                "",
                QueryOptions {
                    correct,
                    limit: SENTENCE_BEAM,
                    ..Default::default()
                },
            );
            if keys == "lwma" {
                assert!(rows.iter().any(|r| r.text == "累吗"));
            }
            for row in rows {
                assert!(
                    menu.iter().any(|c| {
                        matches!(c.target, Choice::Whole(i) if result.items[i].text == row.text)
                    }),
                    "{keys} correct={correct} lost {}",
                    row.text
                );
            }
        }
    }
}

#[test]
fn mixed_spelling_alternatives_survive_prefix_selection_on_the_first_page() {
    use xhim_core::{Choice, Preedit};
    for correct in [false, true] {
        let mut session = Session::default();
        let mut edit = Preedit::default();
        let keys = "uiysid";
        for n in 1..=keys.len() {
            edit.sync(&keys[..n], n..n);
            session.compose_edit(&ENGINE, &edit, "", correct);
        }
        let result = session.compose_edit(&ENGINE, &edit, "", correct);
        let choices = ENGINE.choices(&edit, &result);
        let first = &choices[..5];
        for text in ["使用id", "使用ID"] {
            assert!(
                first.iter().any(|choice| {
                    matches!(choice.target, Choice::Whole(i) if result.items[i].text == text)
                }),
                "{text} correct={correct}"
            );
        }
        assert!(
            first.iter().any(|choice| {
                matches!(&choice.target, Choice::Prefix(p) if p.text == "使用")
            })
        );
        assert_eq!(
            session.compose(&ENGINE, "uiysID", "", correct).text(0),
            "使用ID"
        );
    }
}

#[test]
fn live_sentence_cache_matches_fresh_queries_across_edits_and_context_changes() {
    let mut session = Session::default();
    let mut edit = xhim_core::Preedit::default();
    for (context, code, correct) in [
        ("", "uiys", false),
        ("", "uiysgit", false),
        ("使用", "git", false),
        ("使用", "git", true),
        ("使用", "gi", true),
        ("使用", "git", true),
        ("", "uiysgit", false),
        ("好", "ma", false),
        ("验证", "ma", false),
        ("", "ma", false),
        ("", "ni,ma", true),
        ("", "ni,ma", false),
    ] {
        edit.sync(code, code.len()..code.len());
        let live = session.compose_edit(&ENGINE, &edit, context, correct);
        let fresh = Session::default().compose_edit(&ENGINE, &edit, context, correct);
        assert_eq!(live, fresh, "{context} / {code} / {correct}");
    }
    session.clear_cache();
    let mining = Engine::load_for(MODEL, Mode::Retrieval).unwrap();
    assert_eq!(mining.fingerprint, ENGINE.fingerprint);
    let raw = "uiysgit";
    for engine in [&*ENGINE, &mining, &ENGINE] {
        let actual = session.compose(engine, raw, "", false);
        let fresh = Session::default().compose(engine, raw, "", false);
        assert_eq!(actual, fresh);
    }
}

#[test]
fn recall_pool_keeps_partial_syllables_and_literal_english_distinct() {
    let pool = ENGINE.recall_pool("uiysu", "", 24);
    let letter = pool.iter().find(|r| r.text == "使用U").unwrap();
    assert_eq!(letter.kind, "literal");
    assert_eq!(letter.syllables, [0..2, 2..4]);
    assert!(
        pool.iter()
            .any(|r| r.kind == "partial" && r.syllables.last() == Some(&(4..5)))
    );

    let pool = ENGINE.recall_pool("uiysnora", "", 24);
    let name = pool.iter().find(|r| r.text == "使用Nora").unwrap();
    let literal = pool.iter().find(|r| r.text == "使用nora").unwrap();
    assert!(name.cost < literal.cost);
    assert_eq!(name.syllables, literal.syllables);
    assert_eq!(name.parts, literal.parts);
}

#[test]
fn recall_pool_uses_one_stable_spelling_set_at_all_widths() {
    for keys in [
        "uiysu",
        "uiysgrc",
        "uiysnora",
        "qkuurua",
        "xhimuurufa",
        "ni",
        "uibp",
        "uiysUSB",
        "AI12",
        "ni,ha",
        "",
    ] {
        let pool = ENGINE.recall_pool(keys, "我们", 32);
        if !keys.bytes().all(|b| b.is_ascii_lowercase()) {
            assert_eq!(pool, ENGINE.before_rerank(keys, "我们", 32));
        }
        for width in [0, 1, 5, 24] {
            assert_eq!(
                ENGINE.recall_pool(keys, "我们", width),
                pool[..pool.len().min(width)]
            );
        }
        assert!(pool.windows(2).all(|pair| pair[0].cost <= pair[1].cost));
        let mut seen = HashSet::new();
        for row in &pool {
            assert!(seen.insert(&row.text) && row.cost.is_finite());
            assert_eq!(row.parts.concat(), keys);
            if row.kind != "exact" {
                continue;
            }
            let mut pos = 0;
            let mut syllables = row.syllables.iter();
            for ch in row.text.chars() {
                if ch.is_ascii() {
                    assert!(keys.as_bytes()[pos].eq_ignore_ascii_case(&(ch as u8)));
                    pos += 1;
                } else {
                    assert_eq!(syllables.next(), Some(&(pos..pos + 2)));
                    pos += 2;
                }
            }
            assert!(syllables.next().is_none());
            assert_eq!(pos, keys.len());
        }
    }
}

#[test]
fn sentence_rescoring_preserves_word_boundaries_and_genuine_identifiers() {
    for correct in [false, true] {
        let mut session = Session::default();
        for (context, keys, expected) in [
            ("", "fjye", "翻页"),
            ("", "yewufafjye", "也无法翻页"),
            ("", "erqpyewufafjye", "而且也无法翻页"),
            ("", "erqpyewufafjyele", "而且也无法翻页了"),
            ("而且", "yewufafjye", "也无法翻页"),
            ("而且也无法", "fjye", "翻页"),
            (
                "",
                "veykgduiwomfuurufadelojiwftiba",
                "这应该是我们输入法的逻辑问题吧",
            ),
        ] {
            let result = session.compose(&ENGINE, keys, context, correct);
            assert_eq!(
                result.text(0),
                expected,
                "{context}/{keys} correct={correct}"
            );
        }
    }
}

#[test]
fn word_boundaries_distinguish_a_pause_from_a_continuation() {
    for correct in [false, true] {
        let mut session = Session::default();
        for (context, keys, expected) in [
            ("", "zjuibuysgd", "暂时不用改"),
            ("没事，", "zjuibuysgd", "暂时不用改"),
            ("没事，", "zjuibuysgdgsng", "暂时不用该功能"),
            ("没事，", "zjuibuysgd", "暂时不用改"),
            ("暂时", "buysgd", "不用改"),
            ("暂时不用", "gd", "改"),
            ("暂时不用", "uj", "删"),
            ("是", "ma", "吗"),
            ("暂时不用", "gr", "管"),
            ("", "zjuibuysvl", "暂时不用装"),
            ("", "zjuibuyszo", "暂时不用做"),
            ("", "uiysgdgsng", "使用该功能"),
            ("验证", "ma", "码"),
        ] {
            assert_eq!(
                session.compose(&ENGINE, keys, context, correct).text(0),
                expected,
                "{context}/{keys} correct={correct}"
            );
        }
        assert!(
            session
                .compose(&ENGINE, "zd", "下次", correct)
                .rank("再")
                .is_some_and(|rank| rank <= 2),
            "下次/zd correct={correct}"
        );
        session.set_dictionary([("zjuibuysgd".into(), "暂时不用盖".into())]);
        assert_eq!(
            session.compose(&ENGINE, "zjuibuysgd", "", correct).text(0),
            "暂时不用盖"
        );
    }
}

#[test]
fn changing_context_reorders_the_same_keys_without_overriding_personal_words() {
    let mut session = Session::default();
    for (before, expected) in [
        ("他是我的", "同事"),
        ("这两件事可以", "同时"),
        ("他是我的", "同事"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, "tsui", before, false).text(0),
            expected
        );
    }
    session.set_dictionary([("tsui".into(), "同事".into())]);
    assert_eq!(
        session
            .compose(&ENGINE, "tsui", "这两件事可以", false)
            .text(0),
        "同事"
    );
}

#[test]
fn standalone_replies_and_joined_words_respect_context_and_preferences() {
    let mut session = Session::default();
    for (context, keys, expected) in [
        ("这样", "uide", "使得"),
        ("", "mdke", "迈克"),
        ("", "lude", "录得"),
        ("", "wwxberwwma", "微信二维码"),
        ("", "wozdyswwxbuurufa", "我在用微信输入法"),
        ("我在用", "wwxbuurufa", "微信输入法"),
        ("专门", "wwxbuurufa", "为新输入法"),
        ("", "wwxbijpb", "为新产品"),
        ("", "wobuxihriayebuxihrkafw", "我不喜欢茶也不喜欢咖啡"),
        ("", "faugveuiuimmbulnde", "发生这事是免不了的"),
        ("", "ufmeuidmbnuifa", "什么是点表示法"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, context, false).text(0),
            expected,
            "{context} + {keys}"
        );
    }
    session.remember("uide", "使得");
    assert_eq!(session.compose(&ENGINE, "uide", "", false).text(0), "使得");
    session.set_dictionary([("wwxbuurufa".into(), "为新输入法".into())]);
    assert_eq!(
        session.compose(&ENGINE, "wwxbuurufa", "", false).text(0),
        "为新输入法"
    );
}

#[test]
fn full_word_pairs_stay_selectable_alongside_contextual_readings() {
    use xhim_core::{Choice, Preedit};
    let mut edit = Preedit::default();
    let mut session = Session::default();
    let keys = "wwxbuurufa";
    edit.sync(keys, keys.len()..keys.len());
    for context in ["使用", "下载", "安装", "专门"] {
        let result = session.compose_edit(&ENGINE, &edit, context, false);
        let choices = ENGINE.choices(&edit, &result);
        assert!(matches!(choices[0].target, Choice::Whole(0)));
        if context != "专门" {
            assert_eq!(result.text(0), "微信输入法", "{context}");
        }
        assert!(
            choices.iter().take(5).any(
                |choice| matches!(choice.target, Choice::Whole(i) if result.items[i].text == "微信输入法")
            ),
            "{context}"
        );
    }
}

#[test]
fn single_syllable_continuations_follow_the_committed_word() {
    let mut session = Session::default();
    for (before, keys, expected) in [
        ("等等", "kj", "看"),
        ("期", "kj", "刊"),
        ("周", "kj", "刊"),
        ("用刀", "kj", "砍"),
        ("周。", "kj", "看"),
        ("等等", "kj", "看"),
        ("验证", "ma", "码"),
        ("下班", "ui", "时"),
        ("没什么", "ui", "事"),
        ("安静", "de", "的"),
        ("我用", "ai", "AI"),
        ("澳大利", "ya", "亚"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, before, false).text(0),
            expected,
            "{before} + {keys}"
        );
    }
    assert!(
        session
            .compose(&ENGINE, "zd", "下次", false)
            .rank("再")
            .is_some_and(|rank| rank <= 2)
    );
    session.set_dictionary([("kj".into(), "刊".into())]);
    assert_eq!(session.compose(&ENGINE, "kj", "等等", false).text(0), "刊");
}

#[test]
fn four_key_questions_keep_the_competing_word_on_the_first_page() {
    use xhim_core::{Choice, Preedit};
    for correct in [false, true] {
        for (keys, question, alternative, neighbor) in [
            ("dvma", "对吗", "对骂", false),
            ("zzma", "走吗", "走马", false),
            ("iima", "吃吗", "尺码", false),
            ("ldma", "来吗", "来嘛", false),
            ("mhma", "忙吗", "木马", true),
            ("lwma", "累吗", "喇嘛", true),
        ] {
            let mut edit = Preedit::default();
            let mut session = Session::default();
            for n in 1..keys.len() {
                edit.sync(&keys[..n], n..n);
                session.compose_edit(&ENGINE, &edit, "", correct);
            }
            edit.sync(keys, keys.len()..keys.len());
            let result = session.compose_edit(&ENGINE, &edit, "", correct);
            let menu = ENGINE.choices(&edit, &result);
            assert!(matches!(menu[0].target, Choice::Whole(0)));
            assert_eq!(result.text(0), question, "{keys} correct={correct}");
            assert_eq!(result.items[0].kind, "exact");
            let visible = menu
                .iter()
                .take(5)
                .any(|c| matches!(c.target, Choice::Whole(i) if result.text(i) == alternative));
            assert_eq!(visible, !neighbor || correct, "{keys} correct={correct}");
        }
    }
}

#[test]
fn short_clause_corrections_require_support_from_the_current_context() {
    let mut session = Session::default();
    for context in ["检测到", "检查到"] {
        let result = session.compose(&ENGINE, "mhma", context, true);
        assert_eq!(result.text(0), "木马", "{context}");
        assert_eq!(result.items[0].kind, "correct");
        assert_eq!(result.text(1), "忙吗");

        let result = session.compose(&ENGINE, "mhma", context, false);
        assert_eq!(result.text(0), "忙吗", "{context}");
        assert_eq!(result.items[0].kind, "exact");
        assert!(result.rank("木马").is_none());
    }
    for context in ["你现在", "你今天", "你最近", "检测到。", "检测到，"] {
        let result = session.compose(&ENGINE, "mhma", context, true);
        assert_eq!(result.text(0), "忙吗", "{context}");
    }
    for (context, keys, expected) in [
        ("现在", "lwma", "累吗"),
        ("他们", "lwma", "累吗"),
        ("他现在", "lwma", "累吗"),
        ("你现在", "zdma", "在吗"),
        ("你现在", "dsma", "懂吗"),
        ("今天", "gvma", "贵吗"),
        ("你最近", "rema", "热吗"),
    ] {
        let result = session.compose(&ENGINE, keys, context, true);
        assert_eq!(result.text(0), expected, "{context} + {keys}");
    }
}

#[test]
fn provisional_question_does_not_override_longer_input_or_personal_words() {
    let mut session = Session::default();
    let keys = "zzmagrhx";
    for n in (1..=keys.len()).chain((4..keys.len()).rev()) {
        let result = session.compose(&ENGINE, &keys[..n], "", true);
        if n == 4 {
            assert_eq!(result.text(0), "走吗");
        } else if n == keys.len() {
            assert_eq!(result.text(0), "走马观花");
        }
    }
    session.set_dictionary([("zzma".into(), "走马".into())]);
    assert_eq!(session.compose(&ENGINE, "zzma", "", true).text(0), "走马");
}

#[test]
fn short_questions_compete_with_continuations_and_preserve_complete_words() {
    let mut session = Session::default();
    for (context, keys, expected) in [
        ("在", "ma", "吗"),
        ("在", "me", "么"),
        ("", "zdma", "在吗"),
        ("", "hcba", "好吧"),
        ("", "hcya", "好呀"),
        ("", "hdba", "海拔"),
        ("", "gcya", "高压"),
        ("是", "ma", "吗"),
        ("行", "ma", "吗"),
        ("对", "ma", "吗"),
        ("来", "ma", "吗"),
        ("真", "ma", "吗"),
        ("人", "ne", "呢"),
        ("好", "aa", "啊"),
        ("你在", "ma", "吗"),
        ("他在", "ma", "吗"),
        ("能配置shift上屏", "ma", "吗"),
        ("在", "malu", "马路"),
        ("在", "mauh", "马上"),
        ("验证", "ma", "码"),
        ("密", "ma", "码"),
        ("代", "ma", "码"),
        ("白", "ma", "马"),
        ("跑", "ma", "马"),
        ("黑", "ma", "马"),
        ("条", "ma", "码"),
        ("老", "ma", "妈"),
        ("都", "ba", "把"),
        ("人", "ma", "吗"),
        ("这件衣服的", "iima", "尺码"),
        ("", "muma", "木马"),
        ("", "lama", "喇嘛"),
        ("妈", "ma", "妈"),
        ("", "hcma", "号码"),
        ("", "ma", "马"),
        ("在。", "ma", "马"),
        ("长", "ua", "沙"),
        ("是", "bw", "被"),
    ] {
        for correct in [false, true] {
            let result = session.compose(&ENGINE, keys, context, correct);
            assert_eq!(
                result.text(0),
                expected,
                "{context} + {keys}, correct={correct}"
            );
        }
    }
    // Several dictionary completions compete here. A second frequency
    // bonus for one of them would push the question beyond the third slot.
    for correct in [false, true] {
        let result = session.compose(&ENGINE, "ma", "大", correct);
        assert!(result.rank("吗").is_some_and(|rank| rank <= 3));
    }
    session.set_dictionary([("ma".into(), "嘛".into())]);
    assert_eq!(session.compose(&ENGINE, "ma", "在", true).text(0), "嘛");
}

#[test]
fn collocations_are_independent_of_where_the_user_commits() {
    let mut session = Session::default();
    for (context, keys, goal) in [
        ("", "niuoua", "你说啥"),
        ("你", "uoua", "说啥"),
        ("你说", "ua", "啥"),
        ("干点", "ua", "啥"),
        ("今天中午想吃", "ua", "啥"),
        ("到了", "mw", "没"),
        ("水", "vybw", "准备"),
        ("看到", "uayu", "鲨鱼"),
        ("看到。", "ua", "沙"),
        ("", "ua", "沙"),
    ] {
        for correct in [false, true] {
            let r = session.compose(&ENGINE, keys, context, correct);
            assert_eq!(r.text(0), goal, "{context} + {keys}, correct={correct}");
            assert_eq!(r.items[0].parts.concat(), keys);
            assert_eq!(r.items[0].syllables.len(), goal.chars().count());
            assert_eq!(r.items.iter().filter(|c| c.text == goal).count(), 1);
        }
    }
    session.remember("ua", "沙");
    assert_eq!(session.compose(&ENGINE, "ua", "你说", true).text(0), "沙");
    session.set_dictionary([("ua".into(), "莎".into())]);
    assert_eq!(session.compose(&ENGINE, "ua", "你说", true).text(0), "莎");
}

#[test]
fn dictionary_continuations_use_the_whole_committed_prefix_and_only_the_typed_tail() {
    let mut session = Session::default();
    for (before, keys, expected) in [
        ("床前", "mkytgl", "明月光"),
        ("君不见黄河之水", "tmuhld", "天上来"),
        ("东亚传统", "vjbu", "占卜"),
    ] {
        let result = session.compose(&ENGINE, keys, before, false);
        assert_eq!(result.text(0), expected, "{before} + {keys}");
        assert_eq!(result.items[0].syllables.len(), expected.chars().count());
        assert_eq!(result.items[0].parts.concat(), keys);
        assert_eq!(
            result
                .items
                .iter()
                .filter(|row| row.text == expected)
                .count(),
            1
        );
    }
    assert!(
        session
            .compose(&ENGINE, "gx", "也傍桑阴学种", false)
            .rank("瓜")
            .is_some_and(|rank| rank <= 3)
    );
    session.set_dictionary([("igzirj".into(), "程自然".into())]);
    assert_eq!(
        session.compose(&ENGINE, "igzirj", "习惯", false).text(0),
        "程自然"
    );
}

#[test]
fn final_particles_use_only_the_current_clause_and_respect_personal_entries() {
    let mut session = Session::default();
    for (before, expected) in [("", "把"), ("试试", "吧"), ("试试。", "把"), ("试试", "吧")]
    {
        assert_eq!(
            session.compose(&ENGINE, "ba", before, false).text(0),
            expected,
            "{before}"
        );
    }
    session.set_dictionary([("uiuiba".into(), "试试把".into())]);
    assert_eq!(
        session.compose(&ENGINE, "uiuiba", "", false).text(0),
        "试试把"
    );
}

#[test]
fn combining_phrases_does_not_invent_an_english_suffix() {
    for (keys, expected) in [
        ("uujuku", "数据库"),
        ("vybwhcleme", "准备好了么"),
        ("uujukuvybwhcleme", "数据库准备好了么"),
        ("coleme", "错了么"),
        ("fhxlcoleme", "方向错了么"),
        ("womffhxlcoleme", "我们方向错了么"),
        ("njdcwomffhxlcoleme", "难道我们方向错了么"),
        ("fhxlcolema", "方向错了吗"),
        ("ninscoleme", "你弄错了么"),
        ("uiysgithub", "使用GitHub"),
        ("uiysopenai", "使用OpenAI"),
    ] {
        check_first(keys, expected);
        let mut session = Session::default();
        for n in 1..keys.len() {
            session.compose(&ENGINE, &keys[..n], "", false);
        }
        assert_eq!(
            session.compose(&ENGINE, keys, "", false).text(0),
            expected,
            "{keys}"
        );
    }
}

#[test]
fn repeated_word_survives_a_shared_conversational_ending() {
    for (keys, expected) in [
        ("uiuingysma", "试试能用吗"),
        ("uiuingys", "试试能用"),
        ("kjkjngysme", "看看能用么"),
        ("uiuivgmk", "事实证明"),
        ("uiuifhan", "实施方案"),
        ("uiuiggxb", "实时更新"),
        ("uiuiceui", "实时测试"),
    ] {
        check_first(keys, expected);
    }
}

#[test]
fn clause_end_competes_with_short_english_without_losing_the_spelling() {
    for (keys, expected) in [
        ("buhvtnvgme", "不会调整么"),
        ("keyitnvgme", "可以调整么"),
        ("buhvggxbme", "不会更新么"),
        ("buhvtnvgma", "不会调整吗"),
        ("buhvtnvgne", "不会调整呢"),
        ("qkuiysgo", "请使用Go"),
        ("qkuiystv", "请使用TV"),
        ("uiysai", "使用AI"),
        ("ysgittijn", "用Git提交"),
    ] {
        check_first(keys, expected);
    }
}

#[test]
fn clause_end_is_reconsidered_when_typing_continues() {
    use xhim_core::{Choice, Preedit};
    let mut edit = Preedit::default();
    let mut session = Session::default();
    for (keys, goal) in [
        ("buhvtnvgme", "不会调整么"),
        ("buhvtnvgmessage", "不会调整message"),
        ("buhvtnvgme", "不会调整么"),
    ] {
        edit.sync(keys, keys.len()..keys.len());
        let result = session.compose_edit(&ENGINE, &edit, "", false);
        assert_eq!(result.text(0), goal);
        if keys.ends_with("me") {
            let choices = ENGINE.choices(&edit, &result);
            let page: Vec<_> = choices
                .iter()
                .take(5)
                .filter_map(|c| match c.target {
                    Choice::Whole(i) => Some(result.items[i].text.as_str()),
                    Choice::Prefix(_) => None,
                })
                .collect();
            assert!(
                page.iter().any(|s| s.eq_ignore_ascii_case("不会调整me")),
                "{page:?}"
            );
            for text in ["不会调整Me", "不会调整ME"] {
                assert!(result.rank(text).is_some());
            }
        }
    }
}

#[test]
fn personal_words_compose_at_any_word_boundary_without_changing_the_model() {
    let mut session = Session::default();
    let plain = session.compose(&ENGINE, "xkheuurufa", "", false);
    session.set_dictionary([("xkhe".into(), "行鹤".into())]);
    assert_eq!(session.compose(&ENGINE, "xkhe", "", false).text(0), "行鹤");
    for (keys, text) in [
        ("xkheuurufa", "行鹤输入法"),
        ("woysxkheuurufa", "我用行鹤输入法"),
        ("woysxkhe", "我用行鹤"),
        ("xkhexkhe", "行鹤行鹤"),
        ("nihc,xkheuurufa!", "你好，行鹤输入法！"),
    ] {
        let c = session.compose(&ENGINE, keys, "", false);
        assert_eq!(c.text(0), text, "{keys}");
        assert_eq!(c.parts(0).concat(), keys);
        assert_eq!(
            c.items.iter().filter(|r| r.text == c.items[0].text).count(),
            1
        );
    }
    let c = session.compose(&ENGINE, "xkheuurufa", "", false);
    assert_eq!(c.parts(0), ["xkhe", "uurufa"]);
    assert_eq!(
        c.syllables(0).collect::<Vec<_>>(),
        [0..2, 2..4, 4..6, 6..8, 8..10]
    );
    assert_eq!(
        Session::default().compose(&ENGINE, "xkheuurufa", "", false),
        plain
    );
    session.set_dictionary([]);
    assert_eq!(session.compose(&ENGINE, "xkheuurufa", "", false), plain);
}

#[test]
fn repeated_personal_characters_respect_whole_words_and_explicit_pins() {
    let mut session = Session::default();
    session.set_dictionary([
        ("en".into(), "嗯".into()),
        ("ba".into(), "吧".into()),
        ("co".into(), "错".into()),
        ("xh".into(), "行鹤".into()),
    ]);
    for (keys, expected) in [
        ("enen", "嗯嗯"),
        ("enenen", "嗯嗯嗯"),
        ("enen,enen", "嗯嗯，嗯嗯"),
    ] {
        let r = session.compose(&ENGINE, keys, "", true);
        assert_eq!(r.text(0), expected, "{keys}");
        assert_eq!(r.parts(0).concat(), keys);
        assert_eq!(
            r.items.iter().filter(|x| x.text == r.items[0].text).count(),
            1
        );
    }
    for (keys, expected) in [("baba", "吧吧"), ("coco", "错错")] {
        let plain = Session::default().compose(&ENGINE, keys, "", true);
        let r = session.compose(&ENGINE, keys, "", true);
        assert_eq!(r.text(0), plain.text(0), "{keys}");
        assert_eq!(r.rank(expected), Some(2));
    }
    for keys in ["enwo", "enwoen", "enen.com", "ENEN", "xhxh"] {
        let plain = Session::default().compose(&ENGINE, keys, "", true);
        assert_eq!(
            session.compose(&ENGINE, keys, "", true).items,
            plain.items,
            "{keys}"
        );
    }
    session.set_dictionary([("en".into(), "嗯".into()), ("enen".into(), "恩恩".into())]);
    let r = session.compose(&ENGINE, "enen", "", true);
    assert_eq!(r.text(0), "恩恩");
    assert_eq!(
        r.custom_word(&xhim_core::Choice::Whole(0)),
        Some(("enen", "恩恩"))
    );
}

#[test]
fn personal_words_respect_aliases_literals_and_overlapping_entries() {
    let mut session = Session::default();
    session.set_dictionary([
        ("xh".into(), "行鹤".into()),
        ("code".into(), "代码".into()),
        ("xk".into(), "行".into()),
        ("xkhe".into(), "行鹤".into()),
        ("xkheuu".into(), "星河书".into()),
        ("xkheuurufa".into(), "整码首选".into()),
    ]);
    for (code, expected) in [
        ("xh", "行鹤"),
        ("XH", "行鹤"),
        ("code", "代码"),
        ("xk", "行"),
        ("xkhe", "行鹤"),
        ("xkheuu", "星河书"),
        ("xkheuurufa", "整码首选"),
        ("woysxkheuu", "我用星河书"),
        ("xkheuurufa,code", "整码首选，代码"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, code, "", false).text(0),
            expected,
            "{code}"
        );
    }
    let mut plain = Session::default();
    // Single characters can be picked separately, without altering the sentence.
    let code = "xkuurufa";
    let edit = &mut xhim_core::Preedit::default();
    edit.sync(code, code.len()..code.len());
    let r = session.compose_edit(&ENGINE, edit, "", false);
    assert_eq!(r.items, plain.compose(&ENGINE, code, "", false).items);
    assert!(
        ENGINE
            .choices(edit, &r)
            .iter()
            .take(5)
            .any(|choice| r.custom_word(&choice.target) == Some(("xk", "行")))
    );
    for code in [
        "xhcode",
        "codeuurufa",
        "XKHEcode",
        "woxk,he",
        "xkhe.com",
        "https://xkhe.com",
    ] {
        let baseline = plain.compose(&ENGINE, code, "", false);
        assert_eq!(
            session.compose(&ENGINE, code, "", false),
            baseline,
            "{code}"
        );
    }
}

#[test]
fn personal_words_preserve_english_segments_and_raw_spelling() {
    let mut session = Session::default();
    session.set_dictionary([("xkhe".into(), "行鹤".into())]);
    for (code, expected, spans) in [
        ("xkheGitHub", "行鹤GitHub", [0..2, 2..4]),
        ("GitHubxkhe", "GitHub行鹤", [6..8, 8..10]),
    ] {
        let c = session.compose(&ENGINE, code, "", false);
        assert_eq!(c.text(0), expected, "{code}");
        assert_eq!(c.syllables(0).collect::<Vec<_>>(), spans);
        assert_eq!(c.parts(0).concat(), code);
        assert!(c.items.iter().any(|r| r.text == code));
    }
}

#[test]
fn personal_english_completions_merge_predictions_without_expanding_aliases() {
    let mut session = Session::default();
    session.set_dictionary([
        ("python".into(), "Python".into()),
        ("pythia".into(), "Pythia".into()),
        ("pythalias".into(), "Another".into()),
        ("pythcn".into(), "中文".into()),
    ]);
    let mut plain = Session::default();
    for keys in ["py", "pyth.com", "a@pyth.cn"] {
        assert_eq!(
            session.compose(&ENGINE, keys, "", true),
            plain.compose(&ENGINE, keys, "", true)
        );
    }
    let baseline = plain.compose(&ENGINE, "pyth", "", true);
    assert!(baseline.rank("Python").is_some());
    let result = session.compose(&ENGINE, "pyth", "", true);
    assert_eq!(result.text(0), baseline.text(0));
    for word in ["Pythia", "Python"] {
        let i = result.rank(word).unwrap() - 1;
        assert!(i < 3);
        assert_eq!(result.items[i].kind, "custom_completion");
        assert_eq!(result.parts(i).concat(), "pyth");
        assert_eq!(result.items.iter().filter(|r| r.text == word).count(), 1);
    }
    assert!(result.rank("Another").is_none() && result.rank("中文").is_none());

    // An exact shortcut takes precedence even if it has the same output.
    session.set_dictionary([
        ("pyth".into(), "Python".into()),
        ("python".into(), "Python".into()),
    ]);
    let result = session.compose(&ENGINE, "pyth", "", true);
    assert_eq!(
        result.custom_word(&xhim_core::Choice::Whole(0)),
        Some(("pyth", "Python"))
    );
    assert_eq!(
        result.items.iter().filter(|r| r.text == "Python").count(),
        1
    );
}

#[test]
fn chinese_punctuation_and_quotes_follow_the_current_document() {
    use xhim_core::ChinesePunctuation;
    let mut marks = ChinesePunctuation::default();
    let typed: String = ",.:;!?()[]<>\\^_$\"''\""
        .chars()
        .map(|ch| marks.convert(ch).unwrap())
        .collect();
    assert_eq!(typed, "，。：；！？（）【】《》、……——￥“‘’”");
    assert_eq!(marks.convert('@'), None);
    let mut s = Session::default();
    for (ctx, raw, expected) in [
        ("她说：“", "nihc!\"", "你好！”"),
        ("她说：“你好！”", "\"uijp\"", "“世界”"),
        ("上一行“\n", "\"nihc\"", "“你好”"),
        ("", "3.14,12:30,1,000!", "3.14，12:30，1,000！"),
        ("", "user_name,a@b.cn!", "user_name，a@b.cn！"),
    ] {
        assert_eq!(s.compose(&ENGINE, raw, ctx, false).text(0), expected);
    }
}

fn query(keys: &str) -> Vec<Candidate> {
    ENGINE.query(keys, "", QueryOptions::default())
}

#[test]
fn adjacent_word_recovery_preserves_readings_and_surrounding_text() {
    let mixed = query("niysexcelzoufme");
    assert_eq!(mixed[0].text, "你用Excel做什么");
    assert_eq!(mixed[0].syllables, [0..2, 2..4, 9..11, 11..13, 13..15]);
    assert_eq!(query("hvfuyzjm")[0].parts, ["hvfu", "yzjm"]);
    for (keys, expected) in [
        ("zuqqdvvh", "足球队长"),
        ("dvvhmkdj", "队长名单"),
        ("qkuilu", "青石路"),
        ("kjkjhvyianpdyzbmhxma", "看看会议安排有变化吗"),
        ("bhwojmiayixxjpkzqrxm", "帮我检查一下接口权限"),
        ("qkqtbcnideykysigxummuzcsrf", "请确保你的应用程序免受CSRF"),
    ] {
        check_first(keys, expected);
    }
    assert!(
        query("xluiyyxkshellmklk")[0]
            .text
            .eq_ignore_ascii_case("像是运行shell命令")
    );
}

#[test]
fn recovered_word_prefix_is_selectable_and_respects_personal_words() {
    use xhim_core::{Choice, Preedit};
    let mut edit = Preedit::default();
    let mut session = Session::default();
    // The sentence and the standalone prefix favor different homophones.
    let code = "hvfuyzjm";
    for end in 1..=code.len() {
        edit.sync(&code[..end], end..end);
        session.compose_edit(&ENGINE, &edit, "", false);
    }
    let result = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(result.text(0), "回复邮件");
    let choices = ENGINE.choices(&edit, &result);
    let mut prefixes = Vec::new();
    for item in choices.iter().take(10) {
        if let Choice::Prefix(p) = &item.target {
            prefixes.push(p);
        }
    }
    for word in ["回复", "恢复"] {
        assert_eq!(prefixes.iter().filter(|p| p.text == word).count(), 1);
    }
    let prefix = prefixes.into_iter().find(|p| p.text == "回复").unwrap();
    assert!(edit.lock_prefix(&result, prefix));
    let rest = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(rest.code, "yzjm");
    assert_eq!(rest.text(0), "回复邮件");
    assert!(edit.undo_prefix(4));
    session.set_dictionary([(code.into(), "恢复邮件".into())]);
    assert_eq!(
        session.compose_edit(&ENGINE, &edit, "", false).text(0),
        "恢复邮件"
    );
    session.set_dictionary([("hvfu".into(), "恢复".into())]);
    assert_eq!(
        session.compose_edit(&ENGINE, &edit, "", false).text(0),
        "恢复邮件"
    );
}

#[test]
fn syllables_follow_the_candidate_path_independently_of_word_parts() {
    let rows = query("uurufa");
    assert_eq!(rows[0].parts, ["uurufa"]);
    assert_eq!(rows[0].syllables, [0..2, 2..4, 4..6]);
    assert_eq!(query("uuruf")[0].syllables, [0..2, 2..4, 4..5]);
    assert_eq!(query("urf")[0].syllables, [0..1, 1..2, 2..3]);
    assert_eq!(query("ysgittijn")[0].syllables, [0..2, 5..7, 7..9]);
    assert_eq!(query("aidamoxk")[0].syllables, [2..4, 4..6, 6..8]);
    assert_eq!(query("code")[0].syllables, [0..2, 2..4]);
    let code = query("code");
    assert!(
        code.iter()
            .find(|r| r.text == "code")
            .unwrap()
            .syllables
            .is_empty()
    );
    let mixed = query("nihc,https://example.com,uurufa");
    assert_eq!(mixed[0].syllables, [0..2, 2..4, 25..27, 27..29, 29..31]);
    assert!(mixed.last().unwrap().syllables.is_empty());
}

#[test]
fn spoken_phrases_survive_early_pruning_and_competing_word_boundaries() {
    for (keys, phrase) in [
        ("qisiwo", "气死我"),
        ("qisiwola", "气死我啦"),
        ("qisiwole", "气死我了"),
        ("qisiwomfla", "气死我们啦"),
        ("qisitamfla", "气死他们啦"),
        ("xnsinimfla", "笑死你们啦"),
        ("xnsiwola", "笑死我啦"),
        ("lwsiwola", "累死我啦"),
        ("xnsinila", "笑死你啦"),
        ("xbkunila", "辛苦你啦"),
        ("vfuiqisiwola", "真是气死我啦"),
        ("wulnsiwola", "无聊死我啦"),
    ] {
        check_first(keys, phrase);
        let rows = query(keys);
        assert_eq!(rows[0].syllables.len() * 2, keys.len());
    }
}

#[test]
fn speech_evidence_respects_spelling_context_and_explicit_words() {
    for (keys, phrase) in [
        ("tesila", "特斯拉"),
        ("manila", "马尼拉"),
        ("niqisiwomale", "你气死我妈了"),
    ] {
        check_first(keys, phrase);
    }
    let baba = query("nauiwoba");
    assert!(matches!(baba[0].text.as_str(), "那是我爸" | "那是我吧"));
    assert!(baba.iter().take(3).any(|row| row.text == "那是我爸"));
    assert!(matches!(
        query("woxltale")[0].text.as_str(),
        "我想他了" | "我想她了"
    ));
    let mut session = Session::default();
    for (before, keys, expected) in [
        ("真是", "qisiwola", "气死我啦"),
        ("气死", "wola", "我啦"),
        ("气死我", "la", "啦"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, before, false).text(0),
            expected
        );
    }
    assert!(
        session
            .compose(&ENGINE, "wola", "你在前面推后面", false)
            .rank("我拉")
            .is_some_and(|rank| rank <= 2)
    );
    session.set_dictionary([("qisiwola".into(), "奇斯沃拉".into())]);
    assert_eq!(
        session.compose(&ENGINE, "qisiwola", "", false).text(0),
        "奇斯沃拉"
    );
}

fn check_first(keys: &str, goal: &str) {
    let rows = query(keys);
    assert_eq!(rows[0].text, goal, "{keys}");
    let mut seen = HashSet::new();
    for row in &rows {
        assert!(row.cost.is_finite() && seen.insert(&row.text), "{keys}");
        assert_eq!(row.parts.concat(), keys);
    }
    assert!(
        rows.iter().any(|r| r.text == keys),
        "{keys} missing literal fallback"
    );
}

#[test]
fn conversational_endings_preserve_readings_and_continued_words() {
    for (keys, goal) in [
        ("keyime", "可以么"),
        ("keyima", "可以吗"),
        ("ngysme", "能用么"),
        ("ngysma", "能用吗"),
        ("xitsbwff", "系统备份"),
        ("wfhxbwjk", "文化背景"),
    ] {
        check_first(keys, goal);
    }
}

#[test]
fn sentence_ranking_preserves_words_spelling_and_personal_choices() {
    for (keys, goal) in [
        ("woqujpni", "我去接你"),
        ("xmbuysdgwo", "先不用等我"),
        ("kkdidclema", "快递到了吗"),
        ("lmjpyidakd", "连接已打开"),
        ("ldkjkjvexpietd", "来看看这些车胎"),
        ("doxkbuyibizibi", "多行不义必自毙"),
        ("womfuiuiba", "我们试试吧"),
        ("womfuiuibavegenagold", "我们试试把这个拿过来"),
    ] {
        check_first(keys, goal);
    }
    let code = "tahdmwhvwodexb";
    let default = query(code)[0].text.clone();
    assert!(matches!(
        default.as_str(),
        "他还没回我的信" | "她还没回我的信"
    ));
    let mut session = Session::default();
    let other = "他还没回我的心";
    assert!(query(code).iter().take(5).any(|row| row.text == other));
    session.set_dictionary([(code.into(), other.into())]);
    assert_eq!(session.compose(&ENGINE, code, "", false).text(0), other);
    session.set_dictionary([]);
    assert_eq!(session.compose(&ENGINE, code, "", false).text(0), default);
}

#[test]
fn character_review_respects_phrases_language_boundaries_and_pins() {
    assert!(matches!(
        query("tayijkysjblesoyzdeqm")[0].text.as_str(),
        "他已经用尽了所有的钱" | "她已经用尽了所有的钱"
    ));
    for (keys, goal) in [
        ("httpgrxmhx", "HTTP管线化"),
        ("lizsugzocizoqu", "李宗盛作词作曲"),
        ("nmqkrfdzxihrlqxkle", "年轻人都喜欢流行乐"),
    ] {
        check_first(keys, goal);
    }
    let mut session = Session::default();
    let key = "httpgrxmhx";
    session.set_dictionary([(key.into(), "HTTP管线划".into())]);
    assert_eq!(
        session.compose(&ENGINE, key, "", false).text(0),
        "HTTP管线划"
    );
    session.set_dictionary([]);
    assert_eq!(
        session.compose(&ENGINE, key, "", false).text(0),
        "HTTP管线化"
    );
}

#[test]
fn unseen_names_are_aligned_and_reachable_in_mixed_input() {
    let explicit = query("faybLuffy");
    assert_eq!(explicit[0].text, "发音Luffy");
    assert!(explicit.iter().any(|r| r.text == "faybLuffy"));
    check_first("PWABuilderuuxk", "PWABuilder属性");
    check_first("woyspyTorch", "我用pyTorch");
    for (keys, text, syllables) in [
        ("faybluffy", "发音Luffy", vec![0..2, 2..4]),
        ("croisetiubj", "Croiset出版", vec![7..9, 9..11]),
        (
            "deboxdzyibwqklihz",
            "的box都已被清理后",
            vec![0..2, 5..7, 7..9, 9..11, 11..13, 13..15, 15..17],
        ),
    ] {
        check_first(keys, text);
        assert!(ENGINE.reachable(keys, text));
        assert!(ENGINE.in_shortlist(keys, text, QueryOptions::default()));
        assert_eq!(query(keys)[0].syllables, syllables);
        let mut session = Session::default();
        for n in 1..=keys.len() {
            session.compose(&ENGINE, &keys[..n], "", false);
        }
        assert_eq!(session.compose(&ENGINE, keys, "", false).text(0), text);
        let shorter = &keys[..keys.len() - 1];
        assert_eq!(
            session.compose(&ENGINE, shorter, "", false).text(0),
            query(shorter)[0].text
        );
    }
}

#[test]
fn mixed_terms_use_neighboring_words_without_overriding_homophones() {
    use xhim_core::{Choice, Preedit};
    for (keys, goal) in [
        ("veuiwodeid", "这是我的ID"),
        ("ysaiugigppt", "用AI生成PPT"),
        ("xylmaixuycgpu", "训练AI需要GPU"),
        ("uiysgittijnui", "使用Git提交时"),
        ("dakdteamshvyi", "打开Teams会议"),
        ("uiysonedrivetsbu", "使用OneDrive同步"),
    ] {
        check_first(keys, goal);
    }
    let mut edit = Preedit::default();
    edit.sync("ysreactxpui", 11..11);
    let react = Session::default().compose_edit(&ENGINE, &edit, "", false);
    assert!(
        ENGINE
            .choices(&edit, &react)
            .iter()
            .take(5)
            .any(|choice| matches!(choice.target, Choice::Whole(i) if react.items[i].text == "用React写UI")),
        "用React写UI must stay on the first page of actual menu choices"
    );
    let like_ai = query("woxihrai");
    assert!(matches!(like_ai[0].text.as_str(), "我喜欢AI" | "我喜欢爱"));
    assert!(like_ai.iter().take(5).any(|row| row.text == "我喜欢AI"));
}

#[test]
fn mixed_numbers_keep_identifiers_and_literal_fallbacks() {
    for (keys, goal) in [
        ("xxwu3dmkdhv", "下午3点开会"),
        ("vetddmncyz16gbnwcy", "这台电脑有16GB内存"),
        ("viiifcitx5lema", "支持Fcitx5了吗"),
        ("uzjiviii5gma", "手机支持5G吗"),
        ("user2026", "user2026"),
        ("foo123bar", "foo123bar"),
        ("wifi6", "WiFi6"),
    ] {
        check_first(keys, goal);
    }
}

#[test]
fn standalone_pair_scoring_preserves_english_spellings() {
    use xhim_core::Preedit;
    for keys in ["make", "like", "live", "keys", "cell", "days"] {
        let mut edit = Preedit::default();
        edit.sync(keys, 4..4);
        let result = Session::default().compose_edit(&ENGINE, &edit, "", false);
        assert!(
            result
                .items
                .iter()
                .any(|item| item.text.eq_ignore_ascii_case(keys)),
            "{keys}"
        );
    }
}

#[test]
fn supported_homophones_share_the_first_page_with_the_matching_initial() {
    use xhim_core::{Choice, Preedit};

    let mut edit = Preedit::default();
    edit.sync("uiys", 4..4);
    let result = Session::default().compose_edit(&ENGINE, &edit, "", false);
    let choices = ENGINE.choices(&edit, &result);
    let page: Vec<_> = choices
        .iter()
        .take(5)
        .map(|choice| match &choice.target {
            Choice::Whole(i) => result.items[*i].text.as_str(),
            Choice::Prefix(prefix) => prefix.text.as_str(),
        })
        .collect();
    assert_eq!(page[0], "使用");
    assert!(page.contains(&"使"));
    assert!(page.contains(&"试用"));
}

#[test]
fn complete_expressions_survive_pruning_and_personal_words_stay_first() {
    use xhim_core::{Choice, Preedit};
    for (keys, goal) in [
        ("xigrigzirj", "习惯成自然"),
        ("wjuikdtznj", "万事开头难"),
        ("kkdcvjlrma", "快刀斩乱麻"),
    ] {
        check_first(keys, goal);
    }
    assert!(
        query("wfguervixb")
            .iter()
            .take(2)
            .any(|row| row.text == "温故而知新")
    );

    let keys = "xigrigzirj";
    let mut session = Session::default();
    let extended = format!("{keys}le");
    for n in 1..=extended.len() {
        session.compose(&ENGINE, &extended[..n], "", false);
    }
    assert_eq!(
        session.compose(&ENGINE, keys, "", false).text(0),
        "习惯成自然"
    );
    session.set_dictionary([(keys.to_owned(), "习惯称自然".into())]);
    let mut edit = Preedit::default();
    edit.sync(keys, keys.len()..keys.len());
    let result = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(result.text(0), "习惯称自然");
    assert!(ENGINE.choices(&edit, &result).iter().take(5).any(
        |choice| matches!(choice.target, Choice::Whole(i) if result.items[i].text == "习惯成自然")
    ));
}

#[test]
fn common_words_zero_initials_and_identifiers() {
    for (keys, goal) in [
        ("xnheulpb", "小鹤双拼"),
        ("nihc", "你好"),
        ("nihcuijp", "你好世界"),
        ("woaini", "我爱你"),
        ("uurufa", "输入法"),
        ("ciku", "词库"),
        ("hehe", "呵呵"),
        ("aoye", "熬夜"),
        ("vfhj", "震撼"),
        ("pgrf", "烹饪"),
        ("pgji", "抨击"),
        ("wwxb", "微信"),
        ("wwbo", "微博"),
        ("ucde", "少的"),
        ("nccj", "脑残"),
        ("tcdi", "陶笛"),
        ("srli", "算力"),
        ("qyln", "群聊"),
        ("djmu", "弹幕"),
        ("yulj", "预览"),
        ("isqk", "重庆"),
        ("ybhh", "银行"),
        ("ah", "昂"),
        ("an", "安"),
        ("czde", "凑的"),
        ("ysgittijn", "用Git提交"),
        ("woysaixpddma", "我用AI写代码"),
        ("woysgpt4xpddma", "我用GPT4写代码"),
        ("woxlxtxipythonbmig", "我想学习Python编程"),
        ("github", "GitHub"),
        ("fooBar", "fooBar"),
        ("APIv2", "APIv2"),
    ] {
        check_first(keys, goal);
    }
    assert!(query("nh").iter().take(2).any(|row| row.text == "你好"));
}

#[test]
fn acronym_survives_pruning_without_forcing_homophones() {
    for ctx in ["", "你好", "双拼", "我用AI写代码", "使用"] {
        let c = Session::default().compose(&ENGINE, "aidamoxk", ctx, false);
        assert_eq!(c.text(0), "AI大模型", "{ctx}");
        assert_eq!(c.items[0].kind, "exact");
        assert_eq!(c.parts(0), ["ai", "damoxk"]);
    }
    for (keys, goal) in [
        ("AIdamoxk", "AI大模型"),
        ("aidamoxkxylm", "AI大模型训练"),
        ("aidayuyjmoxk", "AI大语言模型"),
        ("woysaidamoxk", "我用AI大模型"),
        ("uiysaidamoxk", "使用AI大模型"),
        ("aimoxk", "AI模型"),
        ("aidayzxi", "爱打游戏"),
        ("woaidahd", "我爱大海"),
        ("woaidazirj", "我爱大自然"),
    ] {
        check_first(keys, goal);
    }
}

#[test]
fn context_and_complete_paths() {
    let mut s = Session::default();
    for (ctx, word) in [("我", "爱"), ("生成式", "AI"), ("我，生成式", "AI")] {
        assert_eq!(s.compose(&ENGINE, "ai", ctx, false).text(0), word);
        assert_eq!(
            ENGINE.query("ai", ctx, QueryOptions::default())[0].text,
            word
        );
    }
    let bare = query("code");
    assert_eq!(bare[0].text, "错的");
    assert_eq!(bare[1].text, "code");
    assert_eq!(s.compose(&ENGINE, "code", "编写", false).text(0), "code");
    assert!(query("woyscode")[0].text.eq_ignore_ascii_case("我用code"));
    assert_eq!(query("Code")[0].text, "Code");
    assert_eq!(query("ysgittijn")[0].parts, ["ys", "git", "tijn"]);
    for keys in [
        "xnheulpb",
        "ysgittijn",
        "woaini",
        "nihc",
        "github",
        "hh",
        "woysaixpddma",
        "uuruf",
    ] {
        for r in ENGINE.query(
            keys,
            "",
            QueryOptions {
                partial: false,
                ..Default::default()
            },
        ) {
            assert_eq!(r.parts.concat(), keys);
            assert!(matches!(r.kind, "exact" | "raw"));
        }
    }
    assert!(ENGINE.reachable("aidamoxk", "ai大模型"));
    assert!(!ENGINE.reachable("nihc", "重庆"));
    assert!(ENGINE.in_shortlist("aidamoxk", "ai大模型", QueryOptions::default()));
    assert!(!ENGINE.in_shortlist("nihc", "重庆", QueryOptions::default()));
    assert!(!ENGINE.in_shortlist("", "", QueryOptions::default()));
}

#[test]
fn complete_identifier_boundaries() {
    for (keys, text, parts) in [
        (
            "filterunitsuuxk",
            "filterUnits属性",
            vec!["filterunits", "uuxk"],
        ),
        (
            "timeremainingfhfa",
            "timeRemaining方法",
            vec!["timeremaining", "fhfa"],
        ),
        ("scrollwidth", "scrollWidth", vec!["scrollwidth"]),
    ] {
        let first = &query(keys)[0];
        assert_eq!(first.text, text, "{keys}");
        assert_eq!(first.parts, parts);
        assert_eq!(first.kind, "exact");
    }
}

#[test]
fn case_hints_explicit_case_and_session_preference() {
    for (keys, text) in [
        ("originbntz", "Origin标头"),
        ("originuuxk", "origin属性"),
        ("mapfhfa", "map方法"),
        ("mapdvxl", "Map对象"),
        ("Mapfhfa", "Map方法"),
        ("iduuxk", "id属性"),
        ("IDuuxk", "ID属性"),
    ] {
        check_first(keys, text);
    }
    let mut s = Session::default();
    assert_eq!(
        s.compose(&ENGINE, "origin", "发送", false).text(0),
        "Origin"
    );
    assert!(
        s.compose(&ENGINE, "origin", "", false)
            .text(0)
            .eq_ignore_ascii_case("origin")
    );
    let default_fetch = s.compose(&ENGINE, "fetch", "", false).text(0);
    assert!(default_fetch.eq_ignore_ascii_case("fetch"));
    let other_fetch = if default_fetch == "fetch" {
        "Fetch"
    } else {
        "fetch"
    };
    s.remember("fetch", other_fetch);
    assert_eq!(s.compose(&ENGINE, "fetch", "", false).text(0), other_fetch);
    assert_eq!(query("fetch")[0].text, default_fetch);
}

#[test]
fn repeated_identifiers_change_case_together() {
    check_first("webheweb", "Web和Web");
    let rows = query("webheweb");
    assert!(rows.iter().any(|r| r.text == "web和web"));
    assert!(
        !rows
            .iter()
            .any(|r| matches!(r.text.as_str(), "web和Web" | "Web和web"))
    );
}

#[test]
fn mixed_variables_and_acronyms_respect_candidate_boundaries() {
    check_first("cnvrwwb", "cn转为b");
    assert!(query("cnvrwwid")[0].text.eq_ignore_ascii_case("cn转为ID"));
    let rows = query("ceuigrc");
    assert_eq!(rows[0].text, "测试观测");
    let alt = rows.iter().take(5).find(|r| r.text == "测试GRC").unwrap();
    assert_eq!(alt.kind, "exact");
    assert_eq!(alt.parts.concat(), "ceuigrc");
    assert_eq!(alt.syllables, [0..2, 2..4]);
}

#[test]
fn mixed_spelling_variants_keep_syllables_and_repeated_names() {
    let code = "refererbntz";
    let rows = query(code);
    assert_eq!(rows[0].text, "Referer标头");
    let raw = rows
        .iter()
        .take(5)
        .find(|r| r.text == "referer标头")
        .unwrap();
    assert_eq!(raw.syllables, rows[0].syllables);
    assert_eq!(raw.parts, rows[0].parts);
    let repeated = query("refererhereferer");
    assert!(repeated.iter().any(|r| r.text == "referer和referer"));
    assert!(!repeated.iter().any(|r| r.text == "referer和Referer"));
    let unknown = query("mehrerauxqdcyr");
    assert_eq!(unknown[0].text, "Mehrerau修道院");
    assert!(unknown.iter().any(|r| r.text == "mehrerau修道院"));
    check_first("ReFeRerbntz", "ReFeRer标头");
}

#[test]
fn full_length_paths_keep_the_last_syllable_and_all_segment_boundaries() {
    let raw = "nihc".repeat(16);
    let rows = query(&raw);
    assert_eq!(rows[0].syllables.last(), Some(&(62..64)));
    for row in rows {
        assert_eq!(row.parts.concat(), raw);
        assert!(row.syllables.iter().all(|span| span.end <= 64));
    }
}

#[test]
fn training_path_precedes_case_restoration_and_reranking() {
    let rows = ENGINE.training_candidates("fetch").unwrap();
    assert_eq!(
        rows.iter()
            .filter(|(w, _)| w.eq_ignore_ascii_case("fetch"))
            .count(),
        1
    );
    assert!(
        rows.iter()
            .all(|(_, f)| f.len() == 10 && f.iter().all(|v| v.is_finite()))
    );
    assert!(ENGINE.training_candidates("非法").is_err());
    let neural = Engine::load_for(Path::new(MODEL), Mode::Neural).unwrap();
    assert_eq!(rows, neural.training_candidates("fetch").unwrap());
    let dictionary = Engine::load_for(MODEL, Mode::Dictionary).unwrap();
    assert!(dictionary.training_candidates("fetch").is_err());
    assert_eq!(
        dictionary.query("nihc", "", Default::default())[0].text,
        "你好"
    );
}

#[test]
fn exact_readings_are_reviewed_before_competing_with_corrections() {
    let mut session = Session::default();
    for (keys, word, neighbor) in [("hcba", "好吧", "海拔"), ("hcya", "好呀", "高压")] {
        let result = session.compose(&ENGINE, keys, "", true);
        assert_eq!(result.text(0), word, "{keys}");
        assert_eq!(result.items[0].kind, "exact");
        assert!(
            result
                .items
                .iter()
                .any(|r| r.text == neighbor && r.kind == "correct"),
            "{keys} lost {neighbor}"
        );
        let exact = session.compose(&ENGINE, keys, "", false);
        assert_eq!(exact.text(0), word, "{keys}");
        assert!(exact.items.iter().all(|r| r.kind != "correct"));
    }
}

#[test]
fn crowded_homophones_leave_corrected_words_reachable() {
    let mut session = Session::default();
    for (keys, first, neighbor, limit, spelling) in [
        ("jijx", "几家", "计划", 5, "jihx"),
        ("vghc", "正好", "账号", 10, "vhhc"),
    ] {
        for correct in [false, true, false] {
            let r = session.compose(&ENGINE, keys, "", correct);
            assert_eq!(r.text(0), first);
            assert_eq!(r.items[0].kind, "exact");
            if correct {
                let position = r.rank(neighbor).unwrap();
                assert!(position <= limit, "{keys} {neighbor} #{position}");
                assert_eq!(r.items[position - 1].kind, "correct");
            } else {
                assert!(r.rank(neighbor).is_none());
            }
            let exact = session.compose(&ENGINE, spelling, "", correct);
            assert_eq!(exact.text(0), neighbor);
            assert_eq!(exact.items[0].kind, "exact");
        }
    }
}

#[test]
fn stronger_readings_keep_alternate_spellings_and_personal_priority() {
    let mut session = Session::default();
    for (keys, first, other) in [
        ("bubw", "不被", "不背"),
        ("buyk", "不应", "不赢"),
        ("nadm", "那点", "哪点"),
        ("yiwo", "以我", "依我"),
        ("glde", "广德", "光的"),
    ] {
        for correct in [true, false] {
            let r = session.compose(&ENGINE, keys, "", correct);
            assert_eq!(r.text(0), first, "{keys}");
            assert_eq!(r.text(1), other, "{keys}");
        }
    }
    session.set_dictionary([("bubw".into(), "不背".into())]);
    assert_eq!(session.compose(&ENGINE, "bubw", "", true).text(0), "不背");
}

#[test]
fn pair_calibration_preserves_neighbor_corrections() {
    for (mistyped, keys, word) in [
        ("iijm", "uijm", "时间"),
        ("xnzd", "xmzd", "现在"),
        ("rrjn", "rrjm", "软件"),
        ("ievi", "uevi", "设置"),
        ("uuku", "uuju", "数据"),
    ] {
        let mut session = Session::default();
        let result = session.compose(&ENGINE, mistyped, "", true);
        assert_eq!(result.text(0), word, "{mistyped}");
        assert_eq!(result.items[0].kind, "correct");
        assert!(
            session
                .compose(&ENGINE, mistyped, "", false)
                .rank(word)
                .is_none()
        );
        let result = session.compose(&ENGINE, keys, "", true);
        assert_eq!(result.text(0), word, "{keys}");
        assert_eq!(result.items[0].kind, "exact");
    }
}

#[test]
fn partial_completion_and_optional_correction() {
    for (code, word, kind) in [
        ("uuruf", "输入法", "partial"),
        ("pyth", "Python", "predict"),
    ] {
        assert!(query(code).iter().any(|p| p.text == word && p.kind == kind));
    }
    let mut s = Session::default();
    assert!(
        s.compose(&ENGINE, "nihv", "", true)
            .items
            .iter()
            .any(|p| p.text == "你好" && p.kind == "correct")
    );
    assert!(s.compose(&ENGINE, "nihv", "", false).rank("你好").is_none());
}

#[test]
fn literal_fallback_paging_and_session_isolation() {
    assert!(query("").is_empty());
    for k in [
        "newName_2.0",
        &"x".repeat(90),
        "aaa",
        "<div>",
        "aB",
        "ai",
        "键盘",
    ] {
        assert!(query(k).iter().any(|r| r.text == k));
    }
    let mut s = Session::default();
    let yi = s.compose(&ENGINE, "yi", "", false);
    assert!(yi.items.len() > 100);
    let last = &yi.items.last().unwrap().text;
    s.remember("yi", last);
    assert_eq!(s.compose(&ENGINE, "yi", "", false).text(0), *last);
    s.set_dictionary([("XH".into(), "行鹤".into())]);
    assert_eq!(
        s.compose(&ENGINE, "xh,yi!", "", false).text(0),
        format!("行鹤，{last}！")
    );
    assert_ne!(
        Session::default().compose(&ENGINE, "yi", "", false).text(0),
        *last
    );
}

#[test]
fn whole_paragraphs_and_punctuation() {
    for (keys, text) in [
        ("nihc,aidamoxk!", "你好，AI大模型！"),
        (
            "nihc，woysaixpddma。jbtmtmqizfmeyh?",
            "你好，我用AI写代码。今天天气怎么样？",
        ),
        ("nihc.uijp;woaini!", "你好。世界；我爱你！"),
        (
            r#"nihc:"aidamoxk"(aivingti)..."#,
            "你好：“AI大模型”（AI智能体）……",
        ),
        ("『nihc』、[uijp]?!", "『你好』、【世界】？！"),
        ("...?!", "……？！"),
        (
            "你好，uijp。🙂\r\nysgittijn!",
            "你好，世界。🙂\r\n用Git提交！",
        ),
        ("nihc,🙂\r\nuijp.", "你好，🙂\r\n世界。"),
    ] {
        check_first(keys, text);
    }
    check_first(
        &("nihc, ".repeat(20) + "woaini."),
        &("你好， ".repeat(20) + "我爱你。"),
    );
    check_first(&"nihcuijp".repeat(12), &"你好世界".repeat(12));
}

#[test]
fn numbers_times_versions_and_links() {
    for (keys, goal) in [
        ("nihc:3.14,12:30.", "你好：3.14，12:30。"),
        ("woysgpt4.5xpddma!", "我用GPT4.5写代码！"),
        ("nihc(newName_2.0);uijp!", "你好（newName_2.0）；世界！"),
        (
            "nihc,https://example.com/a?q=0.5。a@b.cn!",
            "你好，https://example.com/a?q=0.5。a@b.cn！",
        ),
    ] {
        check_first(keys, goal);
    }
}

#[test]
fn final_alternatives_preserve_surrounding_text() {
    let mut s = Session::default();
    s.set_dictionary([("xh".into(), "行鹤".into())]);
    s.remember("ai", "AI");
    let c = s.compose(&ENGINE, "xh,nihc;ai!", "", false);
    assert_eq!(c.prefix, "行鹤，你好；");
    assert_eq!(c.code, "ai");
    assert_eq!(c.items[0].text, "AI");
    assert_eq!(c.suffix, "！");
    assert!(
        s.compose(&ENGINE, "xh,code!", "", false)
            .rank("行鹤，code！")
            .is_some()
    );
    assert_eq!(
        s.compose(&ENGINE, "xh,ai!", "", false).text(0),
        "行鹤，AI！"
    );
}

#[test]
fn completed_clauses_are_reused_and_edits_invalidate_cache() {
    let mut s = Session::default();
    let first = s.compose(&ENGINE, "nihc,", "", false);
    let next = s.compose(&ENGINE, "nihc,ai", "", false);
    assert_eq!(next.prefix, "你好，");
    assert!(Arc::strong_count(&first.items) > 1);
    assert_eq!(s.compose(&ENGINE, "uijp,ai", "", false).prefix, "世界，");
    assert_eq!(Arc::strong_count(&first.items), 1);
    assert!(
        s.compose(&ENGINE, "uijp,nihv!", "", false)
            .rank("世界，你好！")
            .is_none()
    );
    let fixed = s.compose(&ENGINE, "uijp,nihv!", "", true);
    assert!(fixed.rank("世界，你好！").is_some());
    assert!(s.compose(&ENGINE, "", "", false).items.is_empty());
    assert_eq!(Arc::strong_count(&fixed.items), 1);
}

#[test]
fn typing_and_backspacing_match_fresh_decode() {
    let mut session = Session::default();
    for text in [
        "nihc,aidamoxk!",
        "mapfhfa;webheweb?",
        "woaini,3.14!",
        "APIv2",
        "newName_2.0",
        "jbtmtmqizfmeyh",
        "scrollwidth",
    ] {
        for i in (0..=text.len()).chain((0..text.len()).rev()) {
            let keys = &text[..i];
            let cached = session.compose(&ENGINE, keys, "", false);
            assert_eq!(
                cached,
                Session::default().compose(&ENGINE, keys, "", false),
                "{keys}"
            );
            for i in 0..cached.items.len() {
                assert_eq!(cached.parts(i).concat(), keys);
                assert_eq!(cached.rank(&cached.text(i)), Some(i + 1));
            }
        }
    }
}

#[test]
fn assessment_and_desktop_share_top_ten() {
    for keys in [
        "ai",
        "code",
        "woaini",
        "aidamoxk",
        "webheweb",
        "filterunitsuuxk",
        "mapfhfa",
        "xnheulpb",
    ] {
        let normal = query(keys);
        let expanded = ENGINE.query(
            keys,
            "",
            QueryOptions {
                limit: 32,
                ..Default::default()
            },
        );
        let desktop = Session::default().compose(&ENGINE, keys, "", false);
        // A short list can exhaust all supported readings before ten.
        // A larger limit must never change that list or fill it with guesses.
        let top = |items: &[Candidate]| items.iter().take(10).cloned().collect::<Vec<_>>();
        assert!(!normal.is_empty());
        assert_eq!(top(&normal), top(&expanded), "{keys}");
        assert_eq!(top(&normal), top(&desktop.items), "{keys}");
    }
}

#[test]
fn punctuated_history_only_applies_within_the_current_line() {
    let mut session = Session::default();
    for (keys, history, expected) in [
        ("tsui", "我和", "同事"),
        ("hvfu", "请尽快", "回复"),
        ("hvfu", "从备份中", "恢复"),
        ("tsui", "同事说可以，", "同事"),
        ("tsui", "同事说可以，\n", "同时"),
        ("hvfu", "等待回复，", "回复"),
        ("hvfu", "等待回复，\r\n", "恢复"),
        ("hvfu", "已经恢复，", "恢复"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, history, false).text(0),
            expected,
            "{history:?}"
        );
    }
    assert!(
        session
            .compose(&ENGINE, "tsui", "请大家", false)
            .rank("同时")
            .is_some_and(|rank| rank <= 2)
    );
    session.set_dictionary([("hvfu".into(), "恢复".into())]);
    assert_eq!(
        session
            .compose(&ENGINE, "hvfu", "等待回复，", false)
            .text(0),
        "恢复"
    );
}

#[test]
fn sentence_boundaries_reset_mentions_without_removing_homophones() {
    let mut session = Session::default();
    for (keys, prefix, mentioned, fresh) in [
        ("tsui", "同事下班了", "同事", "同时"),
        ("hvfu", "我收到了你的回复", "回复", "恢复"),
        ("jiui", "请及时反馈", "及时", "即使"),
        ("yijm", "这是一件事", "一件", "意见"),
        ("jilu", "运动员刚打破纪录", "纪录", "记录"),
    ] {
        for suffix in ["，", ",", "；", "：", ", ", "3.14，", "v1.2，", "foo.js，"] {
            let context = format!("{prefix}{suffix}");
            let result = session.compose(&ENGINE, keys, &context, false);
            if keys == "jilu" && suffix == "foo.js，" {
                assert!(
                    result.rank(mentioned).is_some_and(|rank| rank <= 2),
                    "{context:?}"
                );
            } else {
                assert_eq!(result.text(0), mentioned, "{context:?}");
            }
        }
        for suffix in ["。", "！", "？", ".", "!", "?", "？！", ".  "] {
            let context = format!("{prefix}{suffix}");
            let result = session.compose(&ENGINE, keys, &context, false);
            assert_eq!(result.text(0), fresh, "{context:?}");
            assert!(
                result.items.iter().take(5).any(|c| c.text == mentioned),
                "{context:?}"
            );
        }
        let after_clause = format!("{prefix}。过一会，");
        assert_eq!(
            session.compose(&ENGINE, keys, &after_clause, false).text(0),
            session.compose(&ENGINE, keys, "过一会，", false).text(0),
            "{after_clause:?}"
        );
    }
    for (keys, expected) in [
        (",tsui", "，同事"),
        (".tsui", "。同时"),
        (",tsui", "，同事"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, "同事下班了", false).text(0),
            expected
        );
    }
    for keys in ["ciku", "tsui", "ma", "code", "GitHub"] {
        let query = |prefix| ENGINE.query(keys, prefix, QueryOptions::default());
        assert_eq!(query("同事说好。   "), query(""), "{keys}");
    }
}

#[test]
fn typing_and_deleting_the_right_context_reconsiders_the_prefix() {
    let mut session = Session::default();
    for (start, initial, end, changed, alternative, expected) in [
        (
            "tsui",
            "同时",
            "mfdzldle",
            "同事们都来了",
            "dakd",
            "同时打开",
        ),
        ("hvfu", "恢复", "xnxi", "回复消息", "xits", "恢复系统"),
    ] {
        let mut keys = String::new();
        for key in start.chars() {
            keys.push(key);
            session.compose(&ENGINE, &keys, "", false);
        }
        for suffix in [end, alternative] {
            assert_eq!(session.compose(&ENGINE, &keys, "", false).text(0), initial);
            for ch in suffix.chars() {
                keys.push(ch);
                session.compose(&ENGINE, &keys, "", false);
            }
            assert_eq!(
                session.compose(&ENGINE, &keys, "", false).text(0),
                if suffix == end { changed } else { expected }
            );
            while keys.len() > start.len() {
                keys.pop();
                session.compose(&ENGINE, &keys, "", false);
            }
            assert_eq!(session.compose(&ENGINE, &keys, "", false).text(0), initial);
        }
    }
}

#[test]
fn short_identifiers_compete_with_syllables_in_context() {
    for (keys, text) in [
        ("vegeuixbdebug", "这个是新的bug"),
        ("wouizouiuejide", "我是做UI设计的"),
        ("uizujmueji", "UI组件设计"),
        ("dhnijlllgeuuzixljxui", "当你将两个数字相加时"),
        ("vegefhanyijkokle", "这个方案已经OK了"),
        ("vegeapifjhvjson", "这个API返回JSON"),
        ("qkbapngvrhrigjpg", "请把PNG转换成JPG"),
        ("yzwftikeyilmxiit", "有问题可以联系IT"),
        ("duqujsonwfjmui", "读取JSON文件时"),
        ("wjdmzdlmxi", "晚点再联系"),
    ] {
        let mut session = Session::default();
        for i in 1..keys.len() {
            session.compose(&ENGINE, &keys[..i], "", false);
        }
        assert_eq!(
            session.compose(&ENGINE, keys, "", false).text(0),
            text,
            "{keys}"
        );
    }
}

#[test]
fn final_particle_survives_reranking_but_not_a_continued_word() {
    let mut session = Session::default();
    for (keys, text) in [
        ("wwuaya", "为啥呀"),
        ("zfmehdngrfyizuheya", "怎么还能任意组合呀"),
        ("githubngysya", "GitHub能用呀"),
        ("wwufmeveyhya", "为什么这样呀"),
        ("wwufmeveyhyaso", "为什么这样压缩"),
        ("wwufmeveyhya", "为什么这样呀"),
        ("yavz", "亚洲"),
        ("yajy", "亚军"),
        ("dsnjya", "东南亚"),
        ("aodaliya", "澳大利亚"),
        ("sjya", "三亚"),
    ] {
        assert_eq!(session.compose(&ENGINE, keys, "", false).text(0), text);
    }
    for (context, expected) in [("在三", "亚"), ("东南", "亚"), ("澳大利", "亚"), ("", "亚")]
    {
        assert_eq!(
            session.compose(&ENGINE, "ya", context, false).text(0),
            expected
        );
    }
    assert!(
        session
            .compose(&ENGINE, "ya", "我想要一颗", false)
            .rank("牙")
            .is_some_and(|rank| rank <= 2)
    );
}

#[test]
fn short_abbreviations_do_not_crowd_out_two_key_continuations() {
    use xhim_core::{Choice, Preedit};
    let mut edit = Preedit::default();
    edit.sync("ma", 2..2);
    for context in ["好", "在", "是"] {
        let result = Session::default().compose_edit(&ENGINE, &edit, context, false);
        let page: Vec<&str> = ENGINE
            .choices(&edit, &result)
            .into_iter()
            .take(5)
            .filter_map(|choice| match choice.target {
                Choice::Whole(i) => Some(result.items[i].text.as_str()),
                Choice::Prefix(_) => None,
            })
            .collect();
        assert!(
            matches!(page.first().copied(), Some("吗" | "嘛")),
            "{context} + ma: {page:?}"
        );
        for word in ["吗", "嘛"] {
            assert!(
                page.contains(&word),
                "{context} + ma missing {word}: {page:?}"
            );
        }
    }
    assert_eq!(query("urf")[0].text, "输入法");
    assert_eq!(
        query("woceuixxldbigithubuhmmdegghcys")[0].text,
        "我测试下来比GitHub上面的更好用"
    );
    let after_hello = Session::default().compose(&ENGINE, "code", "你好，", false);
    assert_eq!(after_hello.text(0), "错的");
    assert_eq!(after_hello.text(1), "code");
}

#[test]
fn whole_alternatives_need_support_beyond_individual_syllables() {
    for (code, goal) in [
        ("kkdidj", "快递单"),
        ("ngbung", "能不能"),
        ("uzhodivi", "收货地址"),
    ] {
        let rows = ENGINE.query(
            code,
            "",
            QueryOptions {
                limit: 64,
                ..Default::default()
            },
        );
        assert_eq!(rows[0].text, goal);
    }
    assert!(matches!(
        query("hedvvhmu")[0].text.as_str(),
        "核对账目" | "核对帐目"
    ));
    let raw = "fsenfusehukfbseakufugbe";
    let rows = query(raw);
    assert!(rows.iter().any(|r| r.text == raw));
}

#[test]
fn particles_exclude_unsupported_endings_but_allow_explicit_choices() {
    for keys in ["wwufmeveyhya", "zfmehdngrfyizuheya", "keyiya"] {
        let rows = ENGINE.query(
            keys,
            "",
            QueryOptions {
                limit: 64,
                ..Default::default()
            },
        );
        assert!(rows[0].text.ends_with('呀'), "{keys}");
    }
    let mut session = Session::default();
    session.set_dictionary([("wwufmeveyhya".into(), "为什么这样压".into())]);
    assert_eq!(
        session.compose(&ENGINE, "wwufmeveyhya", "", false).text(0),
        "为什么这样压"
    );
    for (code, word) in [("yaso", "压缩"), ("ya", "压"), ("ya", "亚")] {
        assert!(query(code).iter().any(|v| v.text == word));
    }
}
