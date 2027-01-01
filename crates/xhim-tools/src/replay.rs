use crate::metrics::percent;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use xhim_core::{Engine, Preedit, Session};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    name: String,
    steps: Vec<Step>,
    expected: String,
    #[serde(default)]
    correct: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Step {
    Keys(String),
    Select([usize; 2]),
    Pick(String),
    Backspace,
}

#[derive(Default)]
struct Counts {
    picks: usize,
    changes: usize,
    backspaces: usize,
    rewrites: usize,
}

impl Step {
    fn expand(&self) -> Vec<Self> {
        match self {
            Self::Keys(keys) => keys.chars().map(|c| Self::Keys(c.into())).collect(),
            other => vec![other.clone()],
        }
    }
}

fn play(engine: &Engine, case: &Scenario, counts: &mut Counts) -> Result<()> {
    let mut edit = Preedit::default();
    let mut session = Session::default();
    let mut preview = session.compose_edit(engine, &edit, "", case.correct);
    for step in case.steps.iter().flat_map(Step::expand) {
        let previous: Vec<_> = edit.locked().map(|(r, c)| (r, c.text.clone())).collect();
        let old_len = edit.keys().len();
        let mut affected = edit.selection();
        match step {
            Step::Keys(ch) => {
                ensure!(edit.replace(affected.clone(), &ch), "插入失败");
            }
            Step::Backspace => {
                counts.backspaces += 1;
                if affected.is_empty() {
                    affected.start = edit.keys()[..affected.start]
                        .char_indices()
                        .next_back()
                        .context("开头无法回删")?
                        .0;
                }
                ensure!(edit.replace(affected.clone(), ""), "回删失败");
            }
            Step::Select([start, end]) => {
                ensure!(edit.select(start..end), "选区超出按键或切开字符");
                affected = 0..0;
            }
            Step::Pick(word) => {
                let i = preview
                    .items
                    .iter()
                    .position(|row| row.text == word)
                    .with_context(|| format!("{} 未找到候选 {word}", preview.code))?;
                ensure!(edit.lock(&preview, i), "选词范围不匹配");
                counts.picks += 1;
                counts.changes += usize::from(i != 0);
                affected = preview.active.clone();
                ensure!(
                    edit.locked().any(|(r, c)| r == affected && c.text == word),
                    "锁定未生效"
                );
            }
        }
        preview = session.compose_edit(engine, &edit, "", case.correct);
        ensure!(
            preview.parts(0).concat() == edit.keys(),
            "切分无法还原原始按键"
        );
        // Check unaffected occurrences after every key, not just at final commit.
        let text = preview.text(0);
        for (mut range, word) in previous {
            if range.start >= affected.end {
                let shift = edit.keys().len() as isize - old_len as isize;
                range = range
                    .start
                    .checked_add_signed(shift)
                    .context("锁定位置越界")?
                    ..range
                        .end
                        .checked_add_signed(shift)
                        .context("锁定位置越界")?;
            } else if range.end > affected.start {
                continue;
            }
            if !edit.locked().any(|(r, c)| r == range && c.text == word) || !text.contains(&word) {
                eprintln!(
                    "{}  {range:?} 的 {word} 意外改变，预览 {text}，原始按键 {}",
                    case.name,
                    edit.keys()
                );
                counts.rewrites += 1;
            }
        }
    }
    ensure!(
        preview.text(0) == case.expected,
        "预期 {}，得到 {}",
        case.expected,
        preview.text(0)
    );
    Ok(())
}

pub fn run() -> Result<Value> {
    let engine = Engine::load("model")?;
    let cases: Vec<Scenario> =
        serde_json::from_str(include_str!("../../../tests/cases/editing.json"))?;
    ensure!(!cases.is_empty(), "缺少编辑场景");
    let mut counts = Counts::default();
    let mut correct = 0;
    for case in &cases {
        match play(&engine, case, &mut counts) {
            Ok(()) => correct += 1,
            Err(error) => eprintln!("{}  {error}", case.name),
        }
    }
    let rate = percent(correct as i64, cases.len());
    println!(
        "逐键回放 {correct}/{}  {rate}%  选词 {}  改选 {}  回删 {}  意外改写 {}",
        cases.len(),
        counts.picks,
        counts.changes,
        counts.backspaces,
        counts.rewrites
    );
    ensure!(
        correct == cases.len() && counts.rewrites == 0,
        "编辑回放未通过"
    );
    Ok(
        json!({"cases":cases.len(),"correct":correct,"accuracy":rate,"picks":counts.picks,
        "changes":counts.changes,"backspaces":counts.backspaces,"unexpectedChanges":counts.rewrites}),
    )
}
