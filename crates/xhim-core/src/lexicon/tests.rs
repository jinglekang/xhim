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
fn long_expressions_use_the_dictionary_limit_and_match_at_word_boundaries() {
    let data = r#"{"cn":{"qxsiyijliyuvxldslq":[["恰似一江春水向东流",15.0]]},
        "en":{},"variants":{},"pinned":[],"caseHints":{},
        "technical":{"terms":{},"forms":{},"clues":{}}}"#;
    let lex = Lexicon::read(data.as_bytes()).unwrap();
    let line = "qxsiyijliyuvxldslq";
    assert_eq!(lex.max_cn_keys, line.len());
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
