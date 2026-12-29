mod check;
mod corpus;
mod eval;
mod features;
mod metrics;
#[cfg(any(windows, target_os = "linux"))]
mod package;
mod replay;

use anyhow::{Context, Result, bail, ensure};
use pico_args::Arguments;
use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};
use xhim_core::{Engine, Mode, QueryOptions};

const HELP: &str = "\
cargo xhim query [按键] [上文] [--correct] [--lexicon | --no-rank]
cargo xhim corpus
cargo xhim features [按键样本.json] [输出特征.json]
cargo xhim eval dev|test [--sweep]
cargo xhim eval words|frequent|context|continuation|daily
cargo xhim replay
cargo xhim check [--dev | --strict]
cargo xhim fetch-model
cargo xhim package  (Windows MSI / Ubuntu .deb / Arch Linux .pkg.tar.zst)";

const MODEL_FILES: [&str; 3] = ["lm.int8.safetensors", "lexicon.json", "rank.json"];

fn check_model(root: &Path) -> Result<()> {
    let total = check_model_size(root)?;
    Engine::load(root.join("model")).context("部署模型无法按原始格式加载")?;
    println!(
        "部署模型合计 {total} 字节（{:.2} MB，相对 50 MB 目标 {:+} 字节）",
        total as f64 / 1_000_000.,
        i128::from(total) - 50_000_000
    );
    Ok(())
}

fn check_model_size(root: &Path) -> Result<u64> {
    let mut total = 0u64;
    for name in MODEL_FILES {
        let file = root.join("model").join(name);
        let metadata = file
            .metadata()
            .with_context(|| format!("无法读取 {}", file.display()))?;
        ensure!(
            metadata.is_file() && metadata.len() > 0,
            "模型文件无效 {name}"
        );
        total = total
            .checked_add(metadata.len())
            .context("模型文件大小总和溢出")?;
    }
    Ok(total)
}

fn main() -> Result<()> {
    let mut args = Arguments::from_env();
    if args.contains(["-h", "--help"]) {
        println!("{HELP}");
        return Ok(());
    }
    let command = args.subcommand()?;
    match command.as_deref() {
        Some("query") => query(args),
        Some("corpus") => {
            finish(args)?;
            corpus::run()
        }
        Some("features") => {
            let pairs = args
                .opt_free_from_str::<PathBuf>()?
                .unwrap_or_else(|| "data/processed/pairs.json".into());
            let output = args
                .opt_free_from_str::<PathBuf>()?
                .unwrap_or_else(|| "data/processed/features.json".into());
            finish(args)?;
            features::collect(&pairs, &output)
        }
        Some("eval") => {
            let sweep = args.contains("--sweep");
            let split = args.free_from_str::<String>()?;
            finish(args)?;
            if split == "context" && !sweep {
                eval::context_coverage()?;
            } else if split == "continuation" && !sweep {
                eval::continuation_coverage()?;
            } else if split == "daily" && !sweep {
                eval::daily_coverage()?;
            } else if split == "frequent" && !sweep {
                eval::frequent_words()?;
            } else if split == "words" && !sweep {
                eval::word_coverage("word")?;
                eval::word_coverage("domain")?;
            } else {
                eval::evaluate(&split, sweep, None)?;
            }
            Ok(())
        }
        Some("replay") => {
            finish(args)?;
            replay::run()?;
            Ok(())
        }
        #[cfg(any(windows, target_os = "linux"))]
        Some("fetch-model") => {
            finish(args)?;
            package::fetch_model()
        }
        Some("package") => {
            finish(args)?;
            #[cfg(any(windows, target_os = "linux"))]
            return package::run();
            #[cfg(not(any(windows, target_os = "linux")))]
            bail!("请在 Windows x64 或 Linux 上构建安装包")
        }
        Some("check") => {
            let dev = args.contains("--dev");
            let strict = args.contains("--strict");
            finish(args)?;
            ensure!(!(dev && strict), "--strict 需要同时评测开发集与独立测试集");
            check::run(dev, strict)
        }
        _ => bail!("{HELP}"),
    }
}

fn finish(args: Arguments) -> Result<()> {
    let rest = args.finish();
    ensure!(rest.is_empty(), "无法识别参数 {rest:?}\n{HELP}");
    Ok(())
}

fn query(mut args: Arguments) -> Result<()> {
    let mode = if args.contains("--lexicon") {
        Mode::Dictionary
    } else if args.contains("--no-rank") {
        Mode::Neural
    } else {
        Mode::Ranked
    };
    let options = QueryOptions {
        correct: args.contains("--correct"),
        ..Default::default()
    };
    let keys = args.opt_free_from_str::<String>()?;
    let context = args.opt_free_from_str::<String>()?.unwrap_or_default();
    finish(args)?;
    let engine = Engine::load_for("model", mode)?;
    let show = |keys: &str, context: &str| {
        for (i, row) in engine.query(keys, context, options).iter().enumerate() {
            println!(
                "{}\t{}\t{}\t{}",
                i + 1,
                row.text,
                row.parts.join(" · "),
                row.kind
            );
        }
    };
    if let Some(keys) = keys {
        show(&keys, &context);
    } else {
        let mut lines = io::stdin().lock().lines();
        loop {
            print!("XHIM > ");
            io::stdout().flush()?;
            let Some(line) = lines.next().transpose()? else {
                break;
            };
            if line.trim() == "/q" {
                break;
            }
            let (keys, context) = line
                .trim()
                .split_once(char::is_whitespace)
                .unwrap_or((line.trim(), ""));
            show(keys, context.trim());
        }
    }
    Ok(())
}
