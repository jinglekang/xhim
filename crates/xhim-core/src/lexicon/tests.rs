use super::*;
use std::sync::LazyLock;

static LEX: LazyLock<Lexicon> =
    LazyLock::new(|| Lexicon::read(&std::fs::read("../../model/lexicon.json").unwrap()).unwrap());

#[test]
fn spelling_variants_and_hints_preserve_keys() {
    for (key, forms) in &LEX.variants {
        let mut seen = HashSet::from([&LEX.en[key].0]);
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
        let (keys, entries) = LEX
            .cn
            .iter()
            .find(|(keys, rows)| keys.len() == length && rows.len() > limit)
            .unwrap();
        assert_eq!(LEX.chinese_edges(keys), &entries[..limit]);
    }
    assert!(LEX.chinese_edges("abc").is_empty());
    assert!(LEX.chinese_edges("1234").is_empty());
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
        "en":{},"variants":{},"pinned":[],"caseHints":{},
        "technical":{"terms":{},"forms":{},"clues":{}}}"#;
    let lex = Lexicon::read(data.as_bytes()).unwrap();
    assert!(lex.reading_conflict("qkdj", '青', '石'));
    assert!(!lex.reading_conflict("qkui", '青', '石'));
    assert!(!lex.reading_conflict("qkdj", '青', '单'));
    assert!(!lex.reading_conflict("qkd", '青', '石'));
    assert!(!lex.reading_conflict("icyh", '朝', '阳'));
    assert!(!lex.reading_conflict("vcyh", '朝', '阳'));
    assert!(!lex.reading_conflict("tshh", '同', '行'));
    assert!(!lex.reading_conflict("tsxk", '同', '行'));
    assert_eq!(lex.conflicts.len(), 1);
    assert_eq!(lex.unique_reading('行'), None);
    assert_eq!(lex.unique_reading('青'), Some("qk"));
    assert_eq!(lex.completions("青", "ui")[0].tail, "石");
    assert!(lex.completions("青", "dj").is_empty());
    assert_eq!(lex.completions("北京朝", "yhqu")[0].tail, "阳区");
}

#[test]
fn long_expressions_use_the_dictionary_limit_and_match_at_word_boundaries() {
    let data = r#"{"cn":{"qxsiyijliyuvxldslq":[["恰似一江春水向东流",15.0]]},
        "en":{},"variants":{},"pinned":[],"caseHints":{},
        "technical":{"terms":{},"forms":{},"clues":{}}}"#;
    let lex = Lexicon::read(data.as_bytes()).unwrap();
    let line = "qxsiyijliyuvxldslq";
    assert_eq!(lex.max_cn_keys, line.len());
    let context = "问君能有几多愁，恰似一江春水";
    assert_eq!(lex.completions(context, "xldslq")[0].tail, "向东流");
    assert_eq!(lex.completions(context, "xlds")[0].tail, "向东");
    assert!(lex.completions("另有一江春水", "xldslq").is_empty());
    assert!(lex.completions(context, "xkds").is_empty());
    assert_eq!(lex.chinese_edges(line)[0].0, "恰似一江春水向东流");
    let keys = format!("ui{line}ma");
    assert!(
        lex.edges(&keys, &keys, 2, false, false, true)
            .iter()
            .any(|edge| edge.kind == "zh"
                && edge.to == 2 + line.len()
                && edge.word == "恰似一江春水向东流")
    );
    assert!(lex.chinese_edges(&line[..line.len() - 2]).is_empty());
}

#[test]
fn chinese_words_consume_two_keys_per_character() {
    assert!(!LEX.cn.is_empty());
    let broken = r#"{"cn":{"ni":[["你好",1]]},"en":{},"variants":{},"pinned":[],"caseHints":{},"technical":{"terms":{},"forms":{},"clues":{}}}"#;
    assert!(Lexicon::read(broken.as_bytes()).is_err());
}

#[test]
fn rejects_truncated_dictionary() {
    let bytes = std::fs::read("../../model/lexicon.json").unwrap();
    assert!(Lexicon::read(&bytes[..bytes.len() / 2]).is_err());
}
