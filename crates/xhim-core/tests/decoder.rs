use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, LazyLock},
};
use xhim_core::{Candidate, Engine, Mode, QueryOptions, Session};

const MODEL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../model");
static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::load(MODEL).unwrap());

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
            (
                "",
                "wwufmewodeuixmzdwufauiysle",
                "为什么我的UI现在无法使用了",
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
        ("", "uide", "是的"),
        ("好。", "uide", "是的"),
        ("这样", "uide", "使得"),
        ("", "mdke", "迈克"),
        ("", "lude", "录得"),
        ("", "wwxberwwma", "微信二维码"),
        ("", "wwxblntmkl", "微信聊天框"),
        ("", "wozdyswwxbuurufa", "我在用微信输入法"),
        ("我在用", "wwxbuurufa", "微信输入法"),
        ("专门", "wwxbuurufa", "为新输入法"),
        ("", "wwxbijpb", "为新产品"),
        ("", "wobuxihriayebuxihrkafw", "我不喜欢茶也不喜欢咖啡"),
        ("", "faugveuiuimmbulnde", "发生这事是免不了的"),
        ("", "lydyxisilujiih", "伦敦希斯路机场"),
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
        assert!(!choices.iter().take(5).any(
            |choice| matches!(choice.target, Choice::Whole(i) if result.items[i].text == "维新输入法")
        ));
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
        ("下次", "zd", "再"),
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
    session.set_dictionary([("kj".into(), "刊".into())]);
    assert_eq!(session.compose(&ENGINE, "kj", "等等", false).text(0), "刊");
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
        ("", "lwma", "累吗"),
        ("", "hdba", "海拔"),
        ("", "gcya", "高压"),
        ("是", "ma", "吗"),
        ("行", "ma", "吗"),
        ("对", "ma", "吗"),
        ("好", "ma", "吗"),
        ("你在", "ma", "吗"),
        ("他在", "ma", "吗"),
        ("能配置shift上屏", "ma", "吗"),
        ("在", "malu", "马路"),
        ("在", "mauh", "马上"),
        ("验证", "ma", "码"),
        ("密", "ma", "码"),
        ("代", "ma", "码"),
        ("白", "ma", "马"),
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
    session.set_dictionary([("ma".into(), "嘛".into())]);
    assert_eq!(session.compose(&ENGINE, "ma", "在", true).text(0), "嘛");
}

#[test]
fn collocations_are_independent_of_where_the_user_commits() {
    let mut session = Session::default();
    for (context, keys, goal) in [
        ("", "kjdcua", "看到啥"),
        ("看", "dcua", "到啥"),
        ("看到", "ua", "啥"),
        ("你刚才看到", "ua", "啥"),
        ("他", "kjdcua", "看到啥"),
        ("", "nighcddcdikjdcua", "你刚才到底看到啥"),
        ("试", "uibw", "试呗"),
        ("试试", "bw", "呗"),
        ("等等", "bw", "呗"),
        ("还有", "ua", "啥"),
        ("干点", "ua", "啥"),
        ("今天中午想吃", "ua", "啥"),
        ("到了", "mw", "没"),
        ("", "nixlxlzajpjt", "你想想咋解决"),
        ("咋", "hvfu", "回复"),
        ("水", "vybw", "准备"),
        ("看到", "uayu", "鲨鱼"),
        ("看到。", "ua", "沙"),
        ("看到，", "ua", "沙"),
        ("", "ua", "沙"),
        ("看到", "ua", "啥"),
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
    assert_eq!(session.compose(&ENGINE, "ua", "看到", true).text(0), "沙");
    session.set_dictionary([("ua".into(), "莎".into())]);
    assert_eq!(session.compose(&ENGINE, "ua", "看到", true).text(0), "莎");
}

#[test]
fn dictionary_continuations_use_the_whole_committed_prefix_and_only_the_typed_tail() {
    let mut session = Session::default();
    for (before, keys, expected) in [
        ("我觉得习惯", "igzirj", "成自然"),
        ("床前", "mkytgl", "明月光"),
        ("君不见黄河之水", "tm", "天"),
        ("君不见黄河之水", "tmuhld", "天上来"),
        ("百足之虫死而不", "jl", "僵"),
        ("也傍桑阴学种", "gx", "瓜"),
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
    session.set_dictionary([("igzirj".into(), "程自然".into())]);
    assert_eq!(
        session.compose(&ENGINE, "igzirj", "习惯", false).text(0),
        "程自然"
    );
}

#[test]
fn final_particles_use_only_the_current_clause_and_respect_personal_entries() {
    let mut session = Session::default();
    for (before, expected) in [
        ("", "把"),
        ("试试", "吧"),
        ("试试。", "把"),
        ("我们", "把"),
        ("试试", "吧"),
    ] {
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
        ("fhxlCole", "方向Cole"),
        ("fhxlColeMe", "方向ColeMe"),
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
        ("uiuingysme", "试试能用么"),
        ("uiuingysma", "试试能用吗"),
        ("uiuingys", "试试能用"),
        ("uiuikeyime", "试试可以么"),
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
        ("keyitijnme", "可以提交么"),
        ("buhvggxbme", "不会更新么"),
        ("buhvtnvgma", "不会调整吗"),
        ("buhvtnvgne", "不会调整呢"),
        ("ykwfddcime", "英文代词me"),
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
            assert!(page.contains(&"不会调整me"), "{page:?}");
            assert_eq!(
                page.iter()
                    .filter(|s| s.eq_ignore_ascii_case("不会调整me"))
                    .count(),
                1,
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
    for (keys, expected) in [
        ("dvvhqkdj", "对账清单"),
        ("dvvhmkxi", "对账明细"),
        ("dvvhjilu", "对账记录"),
        ("gszimkxi", "工资明细"),
        ("cdwudvvh", "财务对账"),
        ("dvvhqkdjhegszimkxi", "对账清单和工资明细"),
        ("gszimkxihedvvhqkdj", "工资明细和对账清单"),
        ("woycdvvhqkdj", "我要对账清单"),
        ("dvvhqkdjfagwwo", "对账清单发给我"),
        ("niysexcelzodvvhqkdjma", "你用Excel做对账清单吗"),
        ("dvvhqkdjycfapdfma", "对账清单要发PDF吗"),
        ("zuqqdvvh", "足球队长"),
        ("dvvhmkdj", "队长名单"),
        ("dvvhqkjx", "队长请假"),
        ("dvvhxmug", "对张先生"),
        ("qkuilu", "青石路"),
        ("kjkjhvyianpdyzbmhxma", "看看会议安排有变化吗"),
        ("bhwojmiayixxjpkzqrxm", "帮我检查一下接口权限"),
        ("dmncisqile", "电脑重启了"),
        ("xluiyyxkshellmklk", "像是运行shell命令"),
        ("qkqtbcnideykysigxummuzcsrf", "请确保你的应用程序免受CSRF"),
    ] {
        check_first(keys, expected);
    }
    let mixed = query("niysexcelzodvvhqkdjma");
    assert_eq!(
        mixed[0].syllables,
        [0..2, 2..4, 9..11, 11..13, 13..15, 15..17, 17..19, 19..21]
    );
    let words = query("dvvhqkdj");
    assert_eq!(words[0].parts, ["dvvh", "qkdj"]);
    assert!(!words.iter().any(|r| r.text.ends_with("青石")));
}

#[test]
fn recovered_word_prefix_is_selectable_and_respects_personal_words() {
    use xhim_core::{Choice, Preedit};
    let mut edit = Preedit::default();
    let mut session = Session::default();
    let code = "dvvhqkdj";
    for end in 1..=code.len() {
        edit.sync(&code[..end], end..end);
        session.compose_edit(&ENGINE, &edit, "", false);
    }
    let result = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(result.text(0), "对账清单");
    let choices = ENGINE.choices(&edit, &result);
    let mut prefixes = Vec::new();
    for item in choices.iter().take(5) {
        match &item.target {
            Choice::Prefix(p) => prefixes.push(p),
            Choice::Whole(i) => assert!(
                !["对长清单", "对张清单", "对章清单", "队长青石"]
                    .contains(&result.text(*i).as_str())
            ),
        }
    }
    for word in ["对账", "队长"] {
        assert_eq!(prefixes.iter().filter(|p| p.text == word).count(), 1);
    }
    let prefix = prefixes.into_iter().find(|p| p.text == "对账").unwrap();
    assert!(edit.lock_prefix(&result, prefix));
    let rest = session.compose_edit(&ENGINE, &edit, "", false);
    assert_eq!(rest.code, "qkdj");
    assert_eq!(rest.text(0), "对账清单");
    assert!(edit.undo_prefix(4));
    session.set_dictionary([(code.into(), "队长清单".into())]);
    assert_eq!(
        session.compose_edit(&ENGINE, &edit, "", false).text(0),
        "队长清单"
    );
    session.set_dictionary([("dvvh".into(), "队长".into())]);
    assert_eq!(
        session.compose_edit(&ENGINE, &edit, "", false).text(0),
        "队长清单"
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
        ("qisiwoya", "气死我呀"),
        ("qisiwomfla", "气死我们啦"),
        ("qisitamfla", "气死他们啦"),
        ("xnsinimfla", "笑死你们啦"),
        ("jisinila", "急死你啦"),
        ("jisiwola", "急死我啦"),
        ("xnsiwola", "笑死我啦"),
        ("lwsiwola", "累死我啦"),
        ("xnsinila", "笑死你啦"),
        ("xbkunila", "辛苦你啦"),
        ("vfuiqisiwola", "真是气死我啦"),
        ("wulnsiwola", "无聊死我啦"),
    ] {
        check_first(keys, phrase);
        let rows = query(keys);
        assert!(rows.iter().all(|r| !r.text.ends_with("斯沃拉")), "{keys}");
        assert_eq!(rows[0].syllables.len() * 2, keys.len());
    }
    assert!(query("jisiwola").iter().any(|r| r.text == "挤死我啦"));
}

#[test]
fn speech_evidence_respects_spelling_context_and_explicit_words() {
    for (keys, phrase) in [
        ("tesila", "特斯拉"),
        ("manila", "马尼拉"),
        ("wohewoma", "我和我妈"),
        ("nauiwoba", "那是我爸"),
        ("woxltama", "我像他吗"),
        ("woxltale", "我想她了"),
        ("niqisiwomale", "你气死我妈了"),
    ] {
        check_first(keys, phrase);
    }
    let mut session = Session::default();
    for (before, keys, expected) in [
        ("真是", "qisiwola", "气死我啦"),
        ("气死", "wola", "我啦"),
        ("气死我", "la", "啦"),
        ("你在前面推后面", "wola", "我拉"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, keys, before, false).text(0),
            expected
        );
    }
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
        ("tahdmwhvwodexb", "他还没回我的信"),
        ("lmjpdcuuxkyeweb", "链接到属性页Web"),
        ("ldkjkjvexpietd", "来看看这些车胎"),
        ("doxkbuyibizibi", "多行不义必自毙"),
        ("womfuiuiba", "我们试试吧"),
        ("womfuiuibavegenagold", "我们试试把这个拿过来"),
    ] {
        check_first(keys, goal);
    }
    let code = "tahdmwhvwodexb";
    let mut session = Session::default();
    let other = "他还没回我的心";
    assert!(query(code).iter().take(5).any(|row| row.text == other));
    session.set_dictionary([(code.into(), other.into())]);
    assert_eq!(session.compose(&ENGINE, code, "", false).text(0), other);
    session.set_dictionary([]);
    assert_eq!(
        session.compose(&ENGINE, code, "", false).text(0),
        "他还没回我的信"
    );
}

#[test]
fn character_review_respects_phrases_language_boundaries_and_pins() {
    for (keys, goal) in [
        ("tayijkysjblesoyzdeqm", "他已经用尽了所有的钱"),
        ("httpgrxmhx", "HTTP管线化"),
        ("erbuxuwebkdfavezoufme", "而不需Web开发者做什么"),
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
    for spelling in ["faybLuffy", "发音Luffy"] {
        assert!(explicit.iter().take(5).any(|r| r.text == spelling));
    }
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
    for (keys, goal) in [
        ("woxihrai", "我喜欢AI"),
        ("veuiwodeid", "这是我的ID"),
        ("ysaiugigppt", "用AI生成PPT"),
        ("xylmaixuycgpu", "训练AI需要GPU"),
        ("ysreactxpui", "用React写UI"),
        ("uiysgittijnui", "使用Git提交时"),
        ("dakdteamshvyi", "打开Teams会议"),
        ("uiysonedrivetsbu", "使用OneDrive同步"),
    ] {
        check_first(keys, goal);
    }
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
    use xhim_core::{Choice, Preedit};
    check_first("site", "site");
    for keys in ["make", "like", "live", "keys", "cell", "days"] {
        let mut edit = Preedit::default();
        edit.sync(keys, 4..4);
        let result = Session::default().compose_edit(&ENGINE, &edit, "", false);
        assert!(
            ENGINE.choices(&edit, &result).iter().take(5).any(
                |choice| matches!(choice.target, Choice::Whole(i) if result.items[i].text == keys)
            ),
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
        ("wfguervixb", "温故而知新"),
        ("xkxkxixkxk", "惺惺惜惺惺"),
        ("dajldsqu", "大江东去"),
        ("xyxymimi", "寻寻觅觅"),
    ] {
        check_first(keys, goal);
    }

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
        ("nh", "你好"),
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
    assert_eq!(query("woyscode")[0].text, "我用code");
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
    assert_eq!(s.compose(&ENGINE, "origin", "", false).text(0), "origin");
    assert_eq!(s.compose(&ENGINE, "fetch", "", false).text(0), "fetch");
    s.remember("fetch", "Fetch");
    assert_eq!(s.compose(&ENGINE, "fetch", "", false).text(0), "Fetch");
    assert_eq!(query("fetch")[0].text, "fetch");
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
    for form in ["mehrerau修道院", "Mehrerau修道院"] {
        assert!(unknown.iter().take(5).any(|r| r.text == form));
    }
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
    for (keys, word, neighbor) in [
        ("hcba", "好吧", "海拔"),
        ("hcya", "好呀", "高压"),
        ("aiwwhv", "爱卫会", "奥委会"),
        ("hsanxm", "红安县", "海岸线"),
        ("djbdui", "蛋白石", "但还是"),
        ("diyixi", "第一席", "第一次"),
    ] {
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
        ("tsui", "请大家", "同时"),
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
            assert_eq!(result.text(0), mentioned, "{context:?}");
        }
        for suffix in ["。", "！", "？", ".", "!", "?", "？！", "。过一会，", ".  "] {
            let context = format!("{prefix}{suffix}");
            let result = session.compose(&ENGINE, keys, &context, false);
            assert_eq!(result.text(0), fresh, "{context:?}");
            assert!(
                result.items.iter().take(5).any(|c| c.text == mentioned),
                "{context:?}"
            );
        }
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
        ("hvfu", "恢复", "xnxi", "回复消息", "uuju", "恢复数据"),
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
        ("rfvgma", "认证码"),
        ("yavz", "亚洲"),
        ("yajy", "亚军"),
        ("dsnjya", "东南亚"),
        ("aodaliya", "澳大利亚"),
        ("sjya", "三亚"),
    ] {
        assert_eq!(session.compose(&ENGINE, keys, "", false).text(0), text);
    }
    for (context, expected) in [
        ("那大模型也不会任意组合", "呀"),
        ("在三", "亚"),
        ("东南", "亚"),
        ("澳大利", "亚"),
        ("我想要一颗", "牙"),
        ("", "亚"),
    ] {
        assert_eq!(
            session.compose(&ENGINE, "ya", context, false).text(0),
            expected
        );
    }
}

#[test]
fn whole_alternatives_need_support_beyond_individual_syllables() {
    for (code, goal, invalid) in [
        (
            "dvvhqkdj",
            "对账清单",
            &[
                "对长清单",
                "对张清单",
                "对章清单",
                "对彰清单",
                "队长青石",
                "队长清单",
            ][..],
        ),
        (
            "dvvhdj",
            "对账单",
            &["队长但", "队长弹", "队长石", "对张丹"],
        ),
        ("kkdidj", "快递单", &["块的石", "快递诞", "块的蛋"]),
        ("ngbung", "能不能", &["能Bun公", "能Bun工"]),
        ("uzhodivi", "收货地址", &[]),
        ("ufpidj", "审批单", &[]),
        ("hedvvhmu", "核对账目", &[]),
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
        for row in rows {
            assert!(!invalid.contains(&row.text.as_str()), "{code}: {row:?}");
        }
    }
    let raw = "fsenfusehukfbseakufugbe";
    let rows = query(raw);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, raw);
}

#[test]
fn particles_exclude_unsupported_endings_but_allow_explicit_choices() {
    for keys in [
        "wwufmeveyhya",
        "zfmehdngrfyizuheya",
        "nadamoxkyebuhvrfyizuheya",
        "keyiya",
    ] {
        let rows = ENGINE.query(
            keys,
            "",
            QueryOptions {
                limit: 64,
                ..Default::default()
            },
        );
        assert!(rows[0].text.ends_with('呀'), "{keys}");
        assert!(
            rows.iter().all(|r| !r.text.ends_with(['亚', '压'])),
            "{keys}: {rows:?}"
        );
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
