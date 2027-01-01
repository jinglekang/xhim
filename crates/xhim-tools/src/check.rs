use crate::{eval::evaluate, metrics::percent};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{env, path::Path, process::Command};

fn check_data() -> Result<()> {
    super::check_model(Path::new("."))?;
    let venv = if cfg!(windows) {
        ".venv/Scripts/python.exe"
    } else {
        ".venv/bin/python"
    };
    let python = if Path::new(venv).is_file() {
        venv
    } else {
        "python"
    };
    let status = Command::new(python)
        .env("PYTHONUTF8", "1")
        .env_remove("PYTHONOPTIMIZE")
        .arg("tests/check_data.py")
        .status()
        .context("请按 docs/TRAINING.md 准备 Python 训练环境")?;
    ensure!(status.success(), "语料或数据隔离检查未通过");
    Ok(())
}

// Stable libtest emits one summary per test binary, including empty doc-test suites.
// Fail closed if the format changes or no tests were run.
fn counts(stdout: &str) -> Result<Value> {
    let (mut passed, mut failed, mut skipped) = (0u64, 0u64, 0u64);
    for line in stdout.lines().filter(|s| s.starts_with("test result: ")) {
        let read = |name: &str| -> Result<u64> {
            let (head, _) = line.split_once(name).context("无法解析 Rust 测试结果")?;
            Ok(head
                .split_whitespace()
                .next_back()
                .context("缺少测试计数")?
                .parse()?)
        };
        passed += read(" passed;")?;
        failed += read(" failed;")?;
        skipped += read(" ignored;")?;
    }
    let tests = passed + failed + skipped;
    ensure!(tests > 0, "未找到自动化测试");
    Ok(
        json!({"tests":tests,"passed":passed,"failed":failed,"skipped":skipped,
        "cancelled":0,"todo":0,"passRate":percent(passed as i64,tests as usize)}),
    )
}

pub fn run(dev_only: bool, strict: bool) -> Result<()> {
    check_data()?;
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "test",
            "--workspace",
            "--locked",
            "--profile",
            "workbench",
            "--no-fail-fast",
            "--color",
            "never",
            "--",
            "--format",
            "terse",
        ])
        .output()
        .context("无法启动 Rust 测试")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        eprint!("{stdout}{}", String::from_utf8_lossy(&output.stderr));
    }
    let mut checks = counts(&stdout)?;
    let success = output.status.success() && checks["passed"] == checks["tests"];
    ensure!(
        output.status.success() || checks["failed"] != 0,
        "Rust 构建或测试进程异常退出"
    );
    println!(
        "自动化测试 {}/{}  {}%",
        checks["passed"], checks["tests"], checks["passRate"]
    );
    checks["editing"] = crate::replay::run()?;
    checks["context"] = crate::eval::context_coverage()?;
    checks["continuation"] = crate::eval::continuation_coverage()?;
    checks["paired"] = crate::eval::paired_coverage()?;
    checks["daily"] = crate::eval::daily_coverage()?;
    checks["frequentWords"] = crate::eval::frequent_words()?;
    checks["wordCoverage"] = crate::eval::word_coverage("word")?;
    checks["domainCoverage"] = crate::eval::word_coverage("domain")?;
    let mut passed_baseline = evaluate("dev", false, Some(&checks))?;
    if !dev_only {
        passed_baseline &= evaluate("test", false, Some(&checks))?;
    }
    ensure!(success, "自动化测试未全部通过");
    ensure!(
        !strict || passed_baseline,
        "未通过上一个正式发布版的基线检查"
    );
    Ok(())
}

#[test]
fn combines_suites_and_rejects_missing_counts() {
    let log = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n\
             test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out;";
    let summary = counts(log).unwrap();
    assert_eq!(summary["tests"], 6);
    assert_eq!(summary["failed"], 1);
    assert_eq!(summary["skipped"], 1);
    assert_eq!(summary["passRate"], 66.67);
    assert!(counts("").is_err());
    assert!(counts("test result: unknown").is_err());
}
