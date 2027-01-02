mod baseline;
pub use baseline::baseline;
mod context;
mod continuation;
mod frequent;
mod stages;
pub use context::{colloquial_coverage, context_coverage, continuation_coverage, daily_coverage};
pub use continuation::paired_coverage;
pub use frequent::frequent_words;

use crate::metrics::{
    Comparison, Counts, Diagnostics, Mismatch, RUNTIME, Ranks, Reference, Scores, compare, validate,
};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, time::Instant};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use xhim_core::{Engine, Mode, QueryOptions};

type Samples = IndexMap<String, Vec<(Option<String>, String)>>;

#[derive(Default)]
struct Results {
    scores: IndexMap<String, Scores>,
    stages: stages::Report,
    total: Counts,
    ranks: Ranks,
    diagnostics: IndexMap<String, Diagnostics>,
    errors: IndexMap<String, Vec<Value>>,
}

fn fingerprint() -> Result<String> {
    let mut hash = Sha256::new();
    // Use the source compiled into this build. Normalize line endings across checkouts.
    for source in [
        include_str!("../../xhim-model/src/lib.rs"),
        include_str!("../../xhim-model/src/transformer.rs"),
        include_str!("../../xhim-model/src/transformer/cache.rs"),
        include_str!("../../xhim-model/src/transformer/quantized.rs"),
        include_str!("../../xhim-core/src/sentence.rs"),
        include_str!("../../xhim-model/src/phonetic.rs"),
        include_str!("../../xhim-model/src/grammar.rs"),
        include_str!("../../xhim-model/src/gru.rs"),
        include_str!("../../xhim-model/src/keys.rs"),
        include_str!("../../xhim-model/src/review.rs"),
        include_str!("../../xhim-core/src/lib.rs"),
        include_str!("../../xhim-core/src/lexicon.rs"),
        include_str!("../../xhim-core/src/lexicon/index.rs"),
        include_str!("../../xhim-core/src/language.rs"),
        include_str!("../../xhim-core/src/language/technical.rs"),
        include_str!("../../xhim-core/src/ranking.rs"),
        include_str!("../../xhim-core/src/ranking/collocations.rs"),
        include_str!("../../xhim-core/src/ranking/short.rs"),
        include_str!("../../xhim-core/src/frequency.rs"),
        include_str!("../../xhim-core/src/compose.rs"),
        include_str!("../../xhim-core/src/compose/preedit.rs"),
        include_str!("../../xhim-core/src/compose/choices.rs"),
    ] {
        hash.update(source.replace("\r\n", "\n"));
    }
    for file in [
        "model/lm.int8.safetensors",
        "model/lexicon.bin",
        "model/rank.json",
    ] {
        hash.update(file);
        let mut input = fs::File::open(file).with_context(|| file)?;
        std::io::copy(&mut input, &mut hash).with_context(|| file)?;
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn device() -> String {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if let Some(brand) = raw_cpuid::CpuId::new().get_processor_brand_string() {
        return brand.as_str().trim().into();
    }
    std::env::consts::ARCH.into()
}

impl Results {
    fn measure(
        engine: &Engine,
        data: &Samples,
        options: QueryOptions,
        diagnose: bool,
        export_errors: bool,
    ) -> Result<Self> {
        let mut out = Results::default();
        for (group, rows) in data {
            let mut counts = Counts::default();
            let mut errors = vec![];
            let mut diag = Diagnostics::default();
            for (index, (keys, goal)) in rows.iter().enumerate() {
                let Some(keys) = keys.as_deref().filter(|s| !s.is_empty()) else {
                    counts.ranks.push(0);
                    counts.unencoded += 1;
                    continue;
                };
                let trace = export_errors
                    .then(|| engine.query_stages(keys, "", options))
                    .flatten();
                let (candidates, pool_hit) = if let Some(trace) = trace {
                    out.stages.record(group, &trace, goal);
                    let hit = trace.shortlist.iter().any(|t| t.eq_ignore_ascii_case(goal));
                    (trace.output, Some(hit))
                } else {
                    (engine.query(keys, "", options), None)
                };
                validate(keys, &candidates).with_context(|| format!("{group}[{index}]"))?;
                let hits: Vec<_> = candidates
                    .iter()
                    .take(options.limit)
                    .map(|r| r.text.as_str())
                    .collect();
                let (rank, folded) = counts.record(&hits, goal);
                if !diagnose {
                    continue;
                }
                let Some(cause) = diag.classify(rank, folded, || engine.reachable(keys, goal))
                else {
                    continue;
                };
                let mismatch = Mismatch::between(keys, goal, &candidates[0])
                    .with_context(|| format!("{group}[{index}]"))?;
                *diag.first.entry(mismatch).or_default() += 1;
                let pruned = cause == "outside32"
                    && !keys.eq_ignore_ascii_case(goal)
                    && !pool_hit.unwrap_or_else(|| engine.in_shortlist(keys, goal, options));
                diag.pruned += usize::from(pruned);
                if export_errors {
                    errors.push(json!({
                        "index":index, "keys":keys, "goal":goal, "cause":cause,
                        "firstMismatch":mismatch, "pruned":pruned,
                        "rank":(rank!=0).then_some(rank), "foldedRank":(folded!=0).then_some(folded),
                        "firstParts": candidates[0].parts, "top5": &hits[..hits.len().min(5)]
                    }));
                }
            }
            out.scores.insert(group.clone(), counts.scores()?);
            out.total.add(&counts);
            if diagnose {
                let failures =
                    diag.rank2to5 + diag.rank6to32 + diag.casing + diag.outside32 + diag.no_path;
                ensure!(
                    diag.first.values().sum::<usize>() == failures
                        && failures
                            + counts.unencoded
                            + counts.ranks.iter().filter(|&&r| r == 1).count()
                            == rows.len(),
                    "{group} 错例与样本总数不符"
                );
                out.diagnostics.insert(group.clone(), diag);
                out.ranks.insert(group.clone(), counts.ranks);
                if export_errors {
                    out.errors.insert(group.clone(), errors);
                }
            }
        }
        Ok(out)
    }
}

fn benchmark(data: &Samples, query: impl Fn(&str) -> Vec<xhim_core::Candidate>) -> Result<Value> {
    measure(data, |_, prefix| {
        let timer = Instant::now();
        let candidates = query(prefix);
        let elapsed = timer.elapsed();
        validate(prefix, &candidates)?;
        Ok(elapsed)
    })
}

fn interactive(engine: &Engine, data: &Samples) -> Result<Value> {
    let mut session = xhim_core::Session::default();
    let mut edit = xhim_core::Preedit::default();
    measure(data, |i, prefix| {
        if i == 0 {
            session.clear_cache();
            edit = xhim_core::Preedit::default();
        }
        let timer = Instant::now();
        ensure!(edit.replace(i..i, &prefix[i..]), "Invalid benchmark edit");
        let result = session.compose_edit(engine, &edit, "", true);
        std::hint::black_box(engine.choices(&edit, &result));
        let elapsed = timer.elapsed();
        validate(prefix, &result.items)?;
        Ok(elapsed)
    })
}

fn measure(
    data: &Samples,
    mut query: impl FnMut(usize, &str) -> Result<std::time::Duration>,
) -> Result<Value> {
    let mut times = Vec::new();
    for rows in data.values() {
        for (keys, _) in rows.iter().take(80) {
            let Some(keys) = keys else { continue };
            for (i, ch) in keys.char_indices() {
                let prefix = &keys[..i + ch.len_utf8()];
                times.push(query(i, prefix)?.as_secs_f64() * 1000.);
            }
        }
    }
    ensure!(!times.is_empty(), "没有可测的按键");
    times.sort_unstable_by(f64::total_cmp);
    let at = |q: usize| (times[times.len() * q / 100] * 1e3).round() / 1e3;
    Ok(json!({"keys":times.len(),"p50":at(50),"p95":at(95),"p99":at(99)}))
}

fn show_scores(group: &str, s: &Scores) {
    println!(
        "{group:<10} {:>5}  {:>7.2}%  {:>7.2}%  {:>7.2}%  {:>7.2}%  {:.5}",
        s.n, s.top1, s.top5, s.top10, s.case_insensitive, s.mrr10
    );
}

fn show_changes(label: &str, diff: &Comparison) {
    println!("{label}（首选 / 前五 / 前十，每项为百分点变化、新增、丢失）");
    for (group, changes) in &diff.changes {
        print!("{group:<10}");
        for c in changes.values() {
            print!(
                "   {:+6.2}  +{:<3} -{:<3}",
                c.delta_points, c.gained, c.lost
            );
        }
        println!();
    }
    if !diff.regressions.is_empty() {
        eprintln!("下降项 {}", diff.regressions.join(", "));
    }
}

fn write_report(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    fs::write(path, bytes)?;
    Ok(())
}

/// Training-set coverage is separate from held-out accuracy and the last published release.
pub fn word_coverage(dataset: &str) -> Result<Value> {
    let title = match dataset {
        "word" => "短词",
        "domain" => "分领域",
        _ => anyhow::bail!("未知词库评测集"),
    };
    let buf = fs::read(format!("data/processed/{dataset}_keys.json"))?;
    let data: Samples = serde_json::from_slice(&buf)?;
    let engine = Engine::load("model")?;
    let result = Results::measure(&engine, &data, QueryOptions::default(), false, false)?;
    let overall = result.total.scores()?;
    println!("公开词库{title}覆盖（不计入独立评测）");
    println!("              样本     首选      前五      前十     忽略大小写   MRR@10");
    for (group, scores) in &result.scores {
        show_scores(group, scores);
    }
    show_scores("words", &overall);
    Ok(json!({"keysSha256":format!("{:x}", Sha256::digest(&buf)),
              "groups":result.scores, "overall":overall}))
}

pub fn evaluate(split: &str, sweep: bool, checks: Option<&Value>) -> Result<bool> {
    ensure!(matches!(split, "dev" | "test"), "请选择 dev 或 test");
    let file = format!("data/processed/{split}_keys.json");
    let buf = fs::read(&file).with_context(|| file)?;
    let data: Samples = serde_json::from_slice(&buf)?;
    ensure!(
        data.keys()
            .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')),
        "无效评测组名"
    );
    if sweep {
        let engine = Engine::load("model")?;
        for blend in [0.4, 0.6, 0.8, 0.95] {
            let options = QueryOptions {
                blend,
                ..Default::default()
            };
            let result = Results::measure(&engine, &data, options, false, false)?;
            println!(
                "{}",
                json!({"blend":blend,"groups":result.scores,"overall":result.total.scores()?})
            );
        }
        return Ok(true);
    }

    let keys_hash = format!("{:x}", Sha256::digest(&buf));
    let version = fingerprint()?;
    let reports = Path::new("data/reports");
    fs::create_dir_all(reports)?;
    let base = baseline::Baseline::load(split)?;
    println!("{split} 版本 {}", &version[..12]);
    let mut summary = json!({"device":device(), "runtime":RUNTIME, "split":split,
        "created":OffsetDateTime::now_utc().format(&Rfc3339)?,
        "keysSha256":keys_hash,"version":version,"overall":{}});
    if let Some(checks) = checks {
        summary["checks"] = checks.clone();
    }

    for (name, mode) in [("dictionary", Mode::Dictionary), ("neural", Mode::Neural)] {
        let engine = Engine::load_for("model", mode)?;
        let result = Results::measure(&engine, &data, QueryOptions::default(), false, false)?;
        summary[name] = json!(result.scores);
        summary["overall"][name] = json!(result.total.scores()?);
    }
    let engine = Engine::load("model")?;
    let options = QueryOptions {
        limit: 32,
        ..Default::default()
    };
    let result = Results::measure(&engine, &data, options, true, split == "dev")?;
    let overall = result.total.scores()?;
    summary["model"] = json!(engine.fingerprint);
    summary["ranked"] = json!(result.scores);
    summary["overall"]["ranked"] = json!(overall);
    summary["diagnostics"] = json!(result.diagnostics);
    if split == "dev" {
        summary["stages"] = json!(result.stages);
    }
    summary["ranks"] = json!(result.ranks);
    summary["warmMs"] = benchmark(&data, |keys| {
        engine.query(keys, "", QueryOptions::default())
    })?;
    summary["interactiveMs"] = interactive(&engine, &data)?;
    println!(
        "会话逐键耗时（含邻键纠错和候选菜单，ms） {}",
        summary["interactiveMs"]
    );
    println!("              样本     首选      前五      前十     忽略大小写   MRR@10");
    for (group, scores) in &result.scores {
        show_scores(group, scores);
    }
    show_scores("overall", &overall);
    if split == "dev" {
        result.stages.show();
    }

    println!("首选错误      同音节   中英边界   大小写   非完整  │ 其中剪枝   无路径");
    for (group, diag) in &result.diagnostics {
        let n = |kind| diag.first.get(&kind).copied().unwrap_or_default();
        println!(
            "{group:<12} {:>5} {:>9} {:>8} {:>8}  │ {:>8} {:>8}",
            n(Mismatch::SameSyllables),
            n(Mismatch::LanguageBoundary),
            n(Mismatch::CaseOnly),
            n(Mismatch::NonExact),
            diag.pruned,
            diag.no_path
        );
    }

    let passed = base.report(&result.ranks, &mut summary)?;
    for (group, mut errors) in result.errors {
        for error in &mut errors {
            let i = error["index"].as_u64().context("缺少错例序号")? as usize;
            if let Some(rank) = base.rank(&keys_hash, &group, i) {
                error["baselineRank"] = json!(rank);
            }
        }
        write_report(&reports.join(format!("errors-{group}.json")), &errors)?;
    }
    println!("预热逐键耗时（ms） {}", summary["warmMs"]);
    write_report(&reports.join(format!("{split}.json")), &summary)?;
    Ok(passed)
}
