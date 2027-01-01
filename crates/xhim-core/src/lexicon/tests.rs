use super::*;
use std::collections::HashSet;

fn compile(data: &[u8]) -> Result<Lexicon> {
    Lexicon::read(&build::compile_lexicon(data)?)
}

static LEX: LazyLock<Lexicon> =
    LazyLock::new(|| Lexicon::read(&std::fs::read("../../model/lexicon.bin").unwrap()).unwrap());

#[test]
fn spelling_variants_and_hints_preserve_keys() {
    for (key, forms) in &LEX.variants {
        let mut seen = HashSet::from([&LEX.spelling(key).unwrap().0]);
        for (word, count) in forms {
            assert_eq!(&word.to_ascii_lowercase(), key);
            assert!(seen.insert(word) && *count > 0.);
        }
    }
    for (key, hints) in &LEX.hints {
        for (cue, word) in hints {
            let chars = cue
                .strip_prefix('_')
                .or_else(|| cue.strip_suffix('_'))
                .unwrap();
            assert!(
                chars.chars().count() == 2 && chars.chars().all(|c| ('一'..='鿿').contains(&c))
            );
            assert!(LEX.variants[key].iter().any(|(w, _)| w == word));
        }
    }
}

#[test]
fn direct_chinese_lookup_respects_the_search_limits() {
    for (length, limit) in [(2, 32), (4, 8)] {
        let (keys, entries) = (0..LEX.cn.len())
            .map(|i| LEX.cn.group(i))
            .find(|(keys, rows)| keys.len() == length && rows.len() > limit)
            .unwrap();
        assert!(LEX.chinese_edges(keys).eq(LEX.words(&entries[..limit])));
    }
    assert!(LEX.chinese_edges("abc").next().is_none());
    assert!(LEX.chinese_edges("1234").next().is_none());
}

#[test]
fn only_unattested_readings_of_known_pairs_conflict() {
    let data = r#"{"cn":{
        "qk":[["青",6.0]],"ui":[["石",7.0],["市",6.0]],"dj":[["石",11.0],["单",6.0]],
        "qkui":[["青石",12.0]],
        "ic":[["朝",7.0]],"vc":[["朝",9.0]],"yh":[["阳",8.0]],"vcyh":[["朝阳",11.0]],
        "bwjkicyhqu":[["北京朝阳区",12.0]],
        "ts":[["同",7.0]],"xk":[["行",6.0]],"hh":[["行",8.0]],
        "tshh":[["同行",7.0]],"tsxk":[["同行",11.0]]},
        "en":{},"variants":{},"pinned":[],"caseHints":{},"aliases":{},"bridges":[],
        "technical":{"terms":{}}}"#;
    let lex = compile(data.as_bytes()).unwrap();
    assert!(lex.reading_conflict("qkdj", '青', '石'));
    assert!(!lex.reading_conflict("qkui", '青', '石'));
    assert!(!lex.reading_conflict("qkdj", '青', '单'));
    assert!(!lex.reading_conflict("qkd", '青', '石'));
    assert!(!lex.reading_conflict("icyh", '朝', '阳'));
    assert!(!lex.reading_conflict("vcyh", '朝', '阳'));
    assert!(!lex.reading_conflict("tshh", '同', '行'));
    assert!(!lex.reading_conflict("tsxk", '同', '行'));
    assert_eq!(lex.conflicts.len(), 1);
    assert_eq!(lex.completions("青", "ui")[0].tail, "石");
    assert!(lex.completions("青", "dj").is_empty());
    assert_eq!(lex.completions("北京朝", "yhqu")[0].tail, "阳区");
}

#[test]
fn long_expressions_use_the_dictionary_limit_and_match_at_word_boundaries() {
    let data = r#"{"cn":{"qxsiyijliyuvxldslq":[["恰似一江春水向东流",15.0]]},
        "en":{},"variants":{},"pinned":[],"caseHints":{},"aliases":{},"bridges":[],
        "technical":{"terms":{}}}"#;
    let lex = compile(data.as_bytes()).unwrap();
    let line = "qxsiyijliyuvxldslq";
    assert_eq!(lex.max_cn_keys, line.len());
    let context = "问君能有几多愁，恰似一江春水";
    assert_eq!(lex.completions(context, "xldslq")[0].tail, "向东流");
    assert_eq!(lex.completions(context, "xlds")[0].tail, "向东");
    assert!(lex.completions("另有一江春水", "xldslq").is_empty());
    assert!(lex.completions(context, "xkds").is_empty());
    assert_eq!(
        lex.chinese_edges(line).next().unwrap().0,
        "恰似一江春水向东流"
    );
    let keys = format!("ui{line}ma");
    assert!(
        lex.edges(&keys, &keys, 2, false, false, true)
            .iter()
            .any(|edge| edge.kind == "zh"
                && edge.to == 2 + line.len()
                && edge.word == "恰似一江春水向东流")
    );
    assert!(lex.chinese_edges(&line[..line.len() - 2]).next().is_none());
}

#[test]
fn chinese_words_consume_two_keys_per_character() {
    assert!(LEX.cn.len() > 0);
    let broken = r#"{"cn":{"ni":[["你好",1]]},"en":{},"variants":{},"pinned":[],"caseHints":{},"aliases":{},"bridges":[],"technical":{"terms":{}}}"#;
    assert!(build::compile_lexicon(broken.as_bytes()).is_err());
}

#[test]
fn rejects_truncated_dictionary() {
    let bytes = std::fs::read("../../model/lexicon.bin").unwrap();
    assert!(Lexicon::read(&bytes[..bytes.len() / 2]).is_err());
}

#[test]
fn supplemental_spellings_and_han_cues_require_complete_boundaries() {
    let mut data = serde_json::json!({
        "cn":{"li":[["里",2.]],"de":[["的",1.]]},
        "en":{"code":["code",100]}, "variants":{}, "caseHints":{}, "pinned":[],
        "aliases":{"hzt":["HZT",8]},
        "bridges":["code"],
        "technical":{"terms":{}}
    });
    let parse = |value: &serde_json::Value| compile(&serde_json::to_vec(value).unwrap());
    let lex = parse(&data).unwrap();
    let has_hzt = |k: &str| {
        lex.edges(k, k, 0, true, false, true)
            .iter()
            .any(|e| e.word == "HZT")
    };
    assert!(has_hzt("hztli"));
    assert!(!has_hzt("hzt"));
    assert!(!has_hzt("hzta"));
    assert!(lex.bridges.contains("code"));
    assert!(!lex.bridges.contains("codes"));
    data["bridges"][0] = "codes".into();
    assert!(parse(&data).is_err());
    data["bridges"] = serde_json::json!([]);
    data["aliases"]["hzt"][0] = "ABC".into();
    assert!(parse(&data).is_err());
}

const SAMPLE: &str = r#"{
    "cn":{"uh":[["上",4.5]],"ua":[["啥",4.5]],"uhbj":[["上班",3.141592653589793]],
          "uayh":[["啥样",3.125]],"uaui":[["啥事",3.125]]},
    "en":{"xyz":["XYZ",1200],"xyl":["XYL",1200]},
    "variants":{},"pinned":[],"caseHints":{},"aliases":{},"bridges":[],
    "technical":{"terms":{}}
}"#;

#[test]
fn compiled_tables_preserve_consistent_costs_and_tie_order() {
    let data = build::compile_lexicon(SAMPLE.as_bytes()).unwrap();
    assert_eq!(data, build::compile_lexicon(SAMPLE.as_bytes()).unwrap());
    let lex = Lexicon::read(&data).unwrap();
    let words = |k: &str| {
        lex.edges(k, k, 0, true, false, true)
            .into_iter()
            .map(|e| e.word)
            .collect::<Vec<_>>()
    };
    assert_eq!(words("u"), ["上", "啥"]);
    assert_eq!(words("xy"), ["XYZ", "XYL"]);
    assert_eq!(words("ub"), ["上班"]);
    assert_eq!(
        lex.chinese_edges("uhbj").next(),
        Some(("上班", std::f64::consts::PI))
    );
    assert_eq!(lex.completions("上", "bj")[0].tail, "班");
}

#[test]
fn invalid_layouts_are_rejected_before_querying() {
    let bytes = build::compile_lexicon(SAMPLE.as_bytes()).unwrap();
    assert!(Lexicon::read(SAMPLE.as_bytes()).is_err());
    assert!(Lexicon::read(&bytes[1..]).is_err());
    let mut changed = bytes.clone();
    changed[HEADER.len() - 1] += 1;
    assert!(Lexicon::read(&changed).is_err());
    changed = bytes.clone();
    changed.push(0);
    assert!(Lexicon::read(&changed).is_err());
    let invalid = |mutate: fn(&mut Lexicon)| {
        let mut lex = Lexicon::read(&bytes).unwrap();
        mutate(&mut lex);
        let bad = postcard::to_extend(&lex, HEADER.to_vec()).unwrap();
        assert!(Lexicon::read(&bad).is_err());
    };
    invalid(|lex| lex.cn.starts[1].0 = u32::MAX);
    invalid(|lex| lex.pool.rows[0].0 = 1);
    invalid(|lex| lex.pool.rows[0].1 = u32::MAX);
    invalid(|lex| lex.pool.costs[0] = f64::NAN);
    invalid(|lex| lex.short.ids[0] = u32::MAX);
    invalid(|lex| lex.endings[&'上'][0].slot = u16::MAX);
    invalid(|lex| lex.endings[&'上'][0].group = u32::MAX);
    invalid(|lex| lex.letters.clear());
}
