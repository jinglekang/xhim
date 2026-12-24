use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use std::{fs, path::Path};
use xhim_core::{Engine, Features, Mode};

// Candidates are already in cost order. Keep the cheapest spelling of each
// distinct answer and never label a different capitalization as a negative.
fn group(rows: Vec<(String, Features)>, target: &str) -> Option<Vec<Features>> {
    let mut unique = IndexMap::new();
    for (text, features) in rows {
        unique.entry(text.to_ascii_lowercase()).or_insert(features);
    }
    let positive = unique.shift_remove(&target.to_ascii_lowercase())?;
    if unique.is_empty() {
        return None;
    }
    Some(
        std::iter::once(positive)
            .chain(unique.into_values().take(15))
            .collect(),
    )
}

pub fn collect(pairs: &Path, output: &Path) -> Result<()> {
    let engine = Engine::load_for("model", Mode::Neural)?;
    let samples: Vec<(String, String)> =
        serde_json::from_slice(&fs::read(pairs).with_context(|| pairs.display().to_string())?)?;
    let mut groups = Vec::new();
    for (keys, target) in &samples {
        let rows = engine.training_candidates(keys)?;
        if let Some(group) = group(rows, target) {
            ensure!(
                group.iter().flatten().all(|x| x.is_finite()),
                "排序特征包含无效数值"
            );
            groups.push(group);
        }
    }
    ensure!(!groups.is_empty(), "没有可用的排序样本");
    fs::write(output, serde_json::to_vec(&groups)?)?;
    println!(
        "排序样本 {}/{}  {}",
        groups.len(),
        samples.len(),
        output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positives_are_first_and_case_variants_are_not_negatives() {
        let rows = vec![
            ("a".into(), [1.; 10]),
            ("ai".into(), [2.; 10]),
            ("AI".into(), [3.; 10]),
            ("A".into(), [4.; 10]),
            ("爱".into(), [5.; 10]),
        ];
        assert_eq!(
            group(rows.clone(), "AI").unwrap(),
            vec![[2.; 10], [1.; 10], [5.; 10]]
        );
        assert!(group(rows, "missing").is_none());
        assert!(group(vec![("API".into(), [0.; 10])], "api").is_none());
        let many = (0..32).map(|i| (i.to_string(), [i as f64; 10])).collect();
        let selected = group(many, "31").unwrap();
        assert_eq!(selected.len(), 16);
        assert_eq!(selected[0], [31.; 10]);
        assert_eq!(selected[15], [14.; 10]);
    }
}
