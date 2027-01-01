use std::{collections::HashSet, path::Path, sync::LazyLock};
use xhim_core::{Engine, Mode, QueryOptions};

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    Engine::load_for(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../model"),
        Mode::Retrieval,
    )
    .unwrap()
});

#[test]
fn retrieval_keeps_complete_mixed_spellings() {
    for (raw, goal) in [
        ("aidamoxk", "AI大模型"),
        ("ysgittijn", "用Git提交"),
        ("scrollwidth", "scrollWidth"),
        ("code", "code"),
        ("code", "Code"),
        ("code", "错的"),
        ("AI", "AI"),
    ] {
        let rows = ENGINE.recall_pool(raw, "", 32);
        assert!(
            rows.iter().any(|r| r.text == goal),
            "{raw}: {goal} missing, got {:?}",
            rows.iter().map(|r| &r.text).collect::<Vec<_>>()
        );
    }
}

#[test]
fn retrieval_never_returns_corrections_predictions_or_unrelated_keys() {
    for raw in [
        "a", "ni", "niha", "uiji", "yh", "aidamoxk", "ysgit", "AI12", "uiysgit", "ui", "nihaom",
    ] {
        let stages = ENGINE
            .query_stages(
                raw,
                "我们",
                QueryOptions {
                    partial: false,
                    correct: false,
                    limit: 24,
                    ..Default::default()
                },
            )
            .unwrap();
        let rows = if stages.before.is_empty() {
            stages.output
        } else {
            stages.before
        };
        assert!(!rows.is_empty());
        let mut names = HashSet::new();
        for r in &rows {
            assert!(r.kind == "exact" || (r.kind == "raw" && r.text == raw && rows.len() == 1));
            assert!(names.insert(&r.text));
            assert_eq!(r.parts.concat(), raw);
            assert!(r.cost.is_finite());
            assert!(
                r.syllables
                    .iter()
                    .all(|s| s.len() == 2 && s.end <= raw.len())
            );
            assert_eq!(
                r.text.chars().filter(|c| !c.is_ascii()).count(),
                r.syllables.len()
            );
        }
        assert!(rows.windows(2).all(|w| w[0].cost <= w[1].cost));
    }
    assert!(ENGINE.recall_pool("niha", "", 0).is_empty());
    assert!(
        ENGINE
            .query_stages("ni,ha", "", QueryOptions::default())
            .is_none()
    );
}
