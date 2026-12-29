use super::*;

fn outcome(model: &str, rank: Option<usize>) -> Outcome {
    Outcome {
        model: model.into(),
        first: format!("{model}首选"),
        rank,
    }
}

fn case(keys: &str, rank: Option<usize>) -> Case {
    Case {
        input: Probe {
            keys: keys.into(),
            ..Probe::default()
        },
        expected: "预期".into(),
        best: rank.map(|r| outcome("初次", Some(r))),
    }
}

#[test]
fn only_the_best_hit_is_stored_across_replays() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cases.json");
    let mut store = Store::load(dir.path().into())?;
    store.save(case("ma", None))?;
    store.save(case("ai", Some(16)))?;
    let saved: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&path)?)?;
    assert!(saved.iter().all(|row| row.get("original").is_none()));
    assert_eq!(saved[0]["best"]["rank"], 16);
    assert!(saved[1].get("best").is_none());
    assert_eq!(store.cases[0].best_rank(), Some(16));
    assert_eq!(store.cases[1].best_rank(), None);
    assert!(store.cases[0].regressed(&outcome("漏召回", None)));
    assert!(!store.cases[1].regressed(&outcome("仍未命中", None)));

    store.record_results(&[outcome("改进", Some(1)), outcome("改进", Some(8))])?;
    drop(store);
    let updated = fs::read_to_string(&path)?;
    assert!(!updated.contains("初次"));
    assert_eq!(updated.matches("\"model\"").count(), 2);
    let mut store = Store::load(dir.path().into())?;
    assert_eq!(store.cases[0].best_rank(), Some(1));
    assert_eq!(store.cases[1].best_rank(), Some(8));

    let later = [outcome("退步", Some(2)), outcome("再次未命中", None)];
    for (case, result) in store.cases.iter().zip(&later) {
        assert!(case.regressed(result));
    }
    store.record_results(&later)?;
    store.record_results(&[outcome("持平", Some(1)), outcome("再改进", Some(2))])?;
    drop(store);
    let store = Store::load(dir.path().into())?;
    let first = store.cases[0].best.as_ref().unwrap();
    assert_eq!(first.model, "改进");
    assert_eq!(first.first, "改进首选");
    assert_eq!(store.cases[1].best_rank(), Some(2));
    Ok(())
}

#[test]
fn incomplete_or_failed_batches_leave_all_records_intact_and_ties_skip_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::load(dir.path().into())?;
    store.record_results(&[])?;
    store.save(case("ai", Some(5)))?;
    store.save(case("ma", None))?;
    let path = dir.path().join("cases.json");
    let before = fs::read(&path)?;
    assert!(store.record_results(&[outcome("部分", Some(1))]).is_err());

    // Block staging the next write without changing the existing cases file.
    fs::create_dir(path.with_extension(format!("{}.tmp", std::process::id())))?;
    store.record_results(&[outcome("持平", None), outcome("持平", Some(5))])?;
    store.record_results(&[outcome("持平", None), outcome("退步", Some(6))])?;
    let improved = [outcome("改进", Some(1)), outcome("改进", Some(2))];
    assert!(store.record_results(&improved).is_err());
    assert_eq!(store.cases[0].best_rank(), None);
    assert_eq!(store.cases[1].best_rank(), Some(5));
    assert_eq!(fs::read(&path)?, before);
    Ok(())
}
