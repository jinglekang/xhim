use super::*;
use serde_json::json;

#[test]
fn cutoffs_and_unencoded_examples() {
    let counts = Counts {
        ranks: vec![1, 5, 10, 11, 0],
        folded: 2,
        unencoded: 1,
    };
    assert_eq!(
        json!(counts.scores().unwrap()),
        json!({
            "n":5,"top1":20.,"top5":40.,"top10":60.,"caseInsensitive":40.,"unencoded":1,"mrr10":0.26
        })
    );
    assert!(Counts::default().scores().is_err());
    assert_eq!(percent(553, 800), 69.13);
}

#[test]
fn weighted_totals_use_all_rows_but_only_top_ten_ranks() {
    let words: Vec<_> = (1..=32).map(|i| format!("text{i}")).collect();
    let hits: Vec<_> = words.iter().map(String::as_str).collect();
    let (mut a, mut b) = (Counts::default(), Counts::default());
    let mut diag = Diagnostics::default();
    a.record(&hits, "text1");
    for goal in [
        "text5", "text6", "text10", "text11", "text32", "TEXT1", "abc", "other",
    ] {
        let (rank, folded) = b.record(&hits, goal);
        diag.classify(rank, folded, || goal == "abc");
    }
    b.unencoded += 1;
    b.ranks.push(0);
    assert_eq!(b.ranks, [5, 6, 10, 0, 0, 0, 0, 0, 0]);
    assert_eq!(
        json!(diag),
        json!({"rank2to5":1,"rank6to32":4,"casing":1,"outside32":1,"noPath":1,"first":{},"pruned":0})
    );
    assert_eq!(a.scores().unwrap().top1, 100.);
    assert_eq!(b.scores().unwrap().top1, 0.);
    a.add(&b);
    let s = a.scores().unwrap();
    assert_eq!(
        (s.top1, s.top5, s.top10, s.case_insensitive, s.unencoded),
        (10., 20., 40., 20., 1)
    );
}

#[test]
fn distinguish_aligned_readings_from_shifted_english_spans() {
    let mut first = Candidate {
        text: "AI大模行".into(),
        parts: vec!["ai".into(), "damoxk".into()],
        syllables: vec![2..4, 4..6, 6..8],
        kind: "exact",
        cost: 1.,
    };
    let diff = |row: &Candidate| Mismatch::between("aidamoxk", "AI大模型", row).unwrap();
    assert_eq!(diff(&first), Mismatch::SameSyllables);
    first.text = "ai大模型".into();
    assert_eq!(diff(&first), Mismatch::CaseOnly);
    first.text = "爱da模型".into();
    first.syllables[0] = 0..2;
    assert_eq!(diff(&first), Mismatch::LanguageBoundary);
    assert!(Mismatch::between("aidamo", "AI大模型", &first).is_err());
    assert!(Mismatch::between("bidamoxk", "AI大模型", &first).is_err());
    first.kind = "partial";
    assert_eq!(diff(&first), Mismatch::NonExact);
}

#[test]
fn diagnosis_prefers_exact_rank_over_case_and_reachability() {
    let mut d = Diagnostics::default();
    assert_eq!(d.classify(1, 1, || panic!()), None);
    assert_eq!(d.classify(2, 1, || panic!()), Some("rank2to5"));
    assert_eq!(d.classify(32, 1, || panic!()), Some("rank6to32"));
    assert_eq!(d.classify(0, 2, || panic!()), Some("casing"));
    assert_eq!(d.classify(0, 0, || true), Some("outside32"));
    assert_eq!(d.classify(0, 0, || false), Some("noPath"));
}

#[test]
fn ties_show_churn_and_overall_gains_do_not_mask_group_regressions() {
    let mut old: Reference = serde_json::from_value(json!({
        "runtime":"rust","version":"old","keysSha256":"a","ranks":{"mix":[1,5,6,10],"zh":[0,0]}
    }))
    .unwrap();
    let now: Ranks = serde_json::from_value(json!({"mix":[2,1,6,0],"zh":[5,10]})).unwrap();
    let diff = compare(&now, "a", &old).unwrap().unwrap();
    assert_eq!(
        diff.changes["mix"]["top1"],
        Change {
            gained: 1,
            lost: 1,
            delta_points: 0.
        }
    );
    assert_eq!(
        diff.changes["mix"]["top10"],
        Change {
            gained: 0,
            lost: 1,
            delta_points: -25.
        }
    );
    assert_eq!(
        diff.changes["overall"]["top10"],
        Change {
            gained: 2,
            lost: 1,
            delta_points: 16.67
        }
    );
    assert_eq!(diff.regressions, ["mix.top10"]);
    assert!(compare(&now, "b", &old).unwrap().is_none());
    old.ranks["mix"].clear();
    assert!(compare(&now, "a", &old).is_err());
    old.ranks.shift_remove("mix");
    assert!(compare(&now, "a", &old).is_err());
}

#[test]
fn comparison_requires_a_versioned_rust_run() {
    for entry in [
        json!({"version":"other","keysSha256":"x","ranks":{}}),
        json!({"runtime":"other","version":"other","keysSha256":"x","ranks":{}}),
        json!({"runtime":"rust","keysSha256":"x","ranks":{}}),
    ] {
        let reference: Reference = serde_json::from_value(entry).unwrap();
        assert!(compare(&Ranks::new(), "x", &reference).unwrap().is_none());
    }
}

#[test]
fn top_five_loss_includes_a_missing_word_but_not_an_existing_miss() {
    let mut result = Comparison::default();
    result
        .add("words", &[6, 0, 5, 0, 0], &[5, 1, 1, 0, 6])
        .unwrap();
    assert_eq!(result.changes["words"]["top5"].lost, 2);
}

#[test]
fn malformed_candidates_are_rejected() {
    let p = Candidate {
        text: "你好".into(),
        parts: vec!["ni".into(), "hc".into()],
        syllables: vec![0..2, 2..4],
        kind: "exact",
        cost: 1.,
    };
    validate("nihc", std::slice::from_ref(&p)).unwrap();
    for rows in [
        vec![],
        vec![p.clone(), p.clone()],
        vec![Candidate {
            text: String::new(),
            ..p.clone()
        }],
        vec![Candidate {
            cost: f64::NAN,
            ..p.clone()
        }],
        vec![Candidate {
            syllables: vec![0..2, 1..3],
            ..p.clone()
        }],
        vec![Candidate {
            syllables: vec![0..2, 3..5],
            ..p.clone()
        }],
        vec![Candidate {
            parts: vec!["ni".into()],
            ..p
        }],
    ] {
        assert!(validate("nihc", &rows).is_err());
    }
}
