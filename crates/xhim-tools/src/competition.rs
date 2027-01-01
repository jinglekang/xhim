//! Generate the actual retrieval lists and the four inputs to sentence ranking.
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
    thread,
};
use xhim_core::{Engine, Mode};
use xhim_model::Transformer;

type TrainingGroup = (String, String, String, Vec<(String, f64, usize, usize)>);

// Both steps preserve input order and replace the output only after all workers succeed.
fn write_groups<T: Sync>(
    output: &Path,
    groups: &[T],
    process: impl Fn(&T, &mut Vec<u8>) -> Result<()> + Sync,
) -> Result<()> {
    let temp = tempfile::NamedTempFile::new_in(output.parent().unwrap_or(Path::new(".")))?;
    let mut out = BufWriter::new(temp);
    let threads = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(6);
    let encode = |part: &[T]| -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        for item in part {
            process(item, &mut buf)?;
            buf.push(b'\n');
        }
        Ok(buf)
    };
    for chunk in groups.chunks(1024) {
        thread::scope(|scope| -> Result<()> {
            let jobs: Vec<_> = chunk
                .chunks(chunk.len().div_ceil(threads))
                .map(|part| scope.spawn(move || encode(part)))
                .collect();
            for job in jobs {
                out.write_all(
                    &job.join()
                        .map_err(|_| anyhow::anyhow!("Training worker panicked"))??,
                )?;
            }
            Ok(())
        })?;
    }
    out.flush()?;
    out.into_inner()?.persist(output)?;
    Ok(())
}

pub fn mine(inputs: &Path, output: &Path) -> Result<()> {
    ensure!(inputs != output, "Input and output must differ");
    let engine = Engine::load_for("model", Mode::Retrieval)?;
    let samples: Vec<(String, String, String)> = serde_json::from_slice(&fs::read(inputs)?)?;
    ensure!(!samples.is_empty(), "Missing training queries");
    write_groups(output, &samples, |(keys, ctx, goal), buf| {
        let rows = engine.recall_pool(keys, ctx, xhim_core::SENTENCE_BEAM);
        let readings: Vec<_> = rows
            .iter()
            .map(|r| (&r.text, r.cost, r.parts.len(), r.syllables.len()))
            .collect();
        serde_json::to_writer(buf, &(keys, ctx, goal, readings))?;
        Ok(())
    })?;
    println!("Collected {} training pools", samples.len());
    Ok(())
}

fn bucket(words: &[&str], target: &str, tokens: impl Fn(&str) -> usize) -> &'static str {
    if !words.contains(&target) {
        return "missing";
    }
    let Some(&other) = words.iter().find(|&&text| text != target) else {
        return "unique";
    };
    if [target, other]
        .iter()
        .any(|s| s.bytes().any(|b| b.is_ascii_alphanumeric()))
    {
        "latin"
    } else if tokens(other) != tokens(target) {
        "unequal"
    } else {
        "equal"
    }
}

/// Fit and diagnostic groups have disjoint text hashes and do not enter MMI.
pub fn features(path: &Path, inputs: &Path, output: &Path, width: usize) -> Result<()> {
    ensure!(
        (2..=xhim_core::SENTENCE_BEAM).contains(&width),
        "Invalid width"
    );
    ensure!(
        inputs != output && path != output,
        "Input and output must differ"
    );
    let model = Transformer::from_bytes(&fs::read(path)?)?;
    let mut seen = HashSet::new();
    let mut keep = Vec::new();
    for data in BufReader::new(fs::File::open(inputs)?).lines() {
        let group: TrainingGroup = serde_json::from_str(&data?)?;
        let hash = Sha256::digest(group.2.as_bytes())[0];
        if hash < 52 && seen.insert((group.0.clone(), group.1.clone(), group.2.clone())) {
            keep.push((hash, group));
        }
    }
    write_groups(output, &keep, |(hash, (_, context, target, pool)), buf| {
        let words: Vec<_> = pool.iter().take(width).map(|r| r.0.as_str()).collect();
        let kind = bucket(&words, target, |word| model.token_count(word));
        let rank = words.iter().position(|&s| s == target).map_or(0, |i| i + 1);
        let values = if rank == 0 {
            vec![]
        } else {
            let scores = model.quantized_session().score(context, &words);
            pool.iter()
                .zip(scores)
                .map(|(row, score)| model.features(&row.0, row.1, score))
                .collect()
        };
        serde_json::to_writer(buf, &(hash, kind, rank, values))?;
        Ok(())
    })?;
    println!("{} unique competition groups", keep.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_use_first_competitor_and_model_tokens() {
        // The tokenizer groups the three-character word into a single token.
        let tokens = |s: &str| {
            if s == "输入法" {
                1
            } else {
                s.chars().count()
            }
        };
        assert_eq!(bucket(&[], "输入法", tokens), "missing");
        assert_eq!(bucket(&["AI"], "输入法", tokens), "missing");
        assert_eq!(bucket(&["输入法", "输入法"], "输入法", tokens), "unique");
        assert_eq!(bucket(&["输入法", "字", "AI"], "输入法", tokens), "equal");
        assert_eq!(
            bucket(&["甲乙丙", "输入法", "字"], "输入法", tokens),
            "unequal"
        );
        assert_eq!(bucket(&["甲乙", "A股"], "A股", tokens), "latin");
        assert_eq!(bucket(&["输入法", "第2版"], "输入法", tokens), "latin");
    }

    #[test]
    fn worker_failure_preserves_previous_output() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("output.jsonl");
        fs::write(&path, b"existing")?;
        let result = write_groups(&path, &[1, 2, 3], |&n, buf| {
            ensure!(n != 2, "bad sample");
            buf.push(n);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path)?, b"existing");
        Ok(())
    }
}
