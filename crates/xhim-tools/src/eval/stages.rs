//! Oracle coverage at the actual reranking boundaries of an isolated code.
//! A missing reference stays in the denominator, even when the pool is empty.
use indexmap::IndexMap;
use serde::Serialize;
use xhim_core::QueryStages;

#[derive(Default, Serialize)]
struct Coverage {
    top1: usize,
    top5: usize,
    top16: usize,
    top32: usize,
    all: usize,
}

impl Coverage {
    fn record(&mut self, rank: Option<usize>) {
        if let Some(rank) = rank {
            self.top1 += usize::from(rank == 1);
            self.top5 += usize::from(rank <= 5);
            self.top16 += usize::from(rank <= 16);
            self.top32 += usize::from(rank <= 32);
            self.all += 1;
        }
    }
}

#[derive(Default, Serialize)]
struct Delta {
    gained: usize,
    lost: usize,
}

impl Delta {
    fn record(&mut self, from: Option<usize>, to: Option<usize>) {
        self.gained += usize::from(from != Some(1) && to == Some(1));
        self.lost += usize::from(from == Some(1) && to != Some(1));
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    n: usize,
    before: Coverage,
    after: Coverage,
    finalists: Coverage,
    rerank_top1: Delta,
    downstream_top1: Delta,
    final_top1_missing_before16: usize,
    final_top1_missing_before32: usize,
}

impl Group {
    fn record(&mut self, [before, after, finalists]: [Option<usize>; 3]) {
        self.n += 1;
        self.before.record(before);
        self.after.record(after);
        self.finalists.record(finalists);
        self.rerank_top1.record(before, after);
        self.downstream_top1.record(after, finalists);
        if finalists == Some(1) {
            self.final_top1_missing_before16 += usize::from(before.is_none_or(|r| r > 16));
            self.final_top1_missing_before32 += usize::from(before.is_none_or(|r| r > 32));
        }
    }
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    groups: IndexMap<String, Group>,
    overall: Group,
}

impl Report {
    pub(super) fn record(&mut self, group: &str, stages: &QueryStages, goal: &str) {
        let ranks = [&stages.before, &stages.after, &stages.finalists]
            .map(|rows| rows.iter().position(|c| c.text == goal).map(|i| i + 1));
        self.groups
            .entry(group.to_owned())
            .or_default()
            .record(ranks);
        self.overall.record(ranks);
    }

    pub(super) fn show(&self) {
        let all = &self.overall;
        println!(
            "单段开发集 {} 条，覆盖数     前1   前5  前16  前32  全部   首选新增 / 丢失",
            all.n
        );
        for (name, counts, delta) in [
            ("整句重排前", &all.before, None),
            ("整句重排后", &all.after, Some(&all.rerank_top1)),
            ("最终截断前", &all.finalists, Some(&all.downstream_top1)),
        ] {
            println!(
                "{name}                 {:>4}  {:>4}  {:>4}  {:>4}  {:>4}   {}",
                counts.top1,
                counts.top5,
                counts.top16,
                counts.top32,
                counts.all,
                delta.map_or_else(|| "—".into(), |d| format!("{} / {}", d.gained, d.lost))
            );
        }
        println!(
            "最终首选命中但整句重排前未进前 16 / 32  共 {} / {} 条",
            all.final_top1_missing_before16, all.final_top1_missing_before32
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xhim_core::{Engine, QueryOptions};

    #[test]
    fn observing_stages_preserves_live_ranking_and_context() {
        let engine = Engine::load("../../model").unwrap();
        let options = QueryOptions {
            limit: 5,
            correct: true,
            ..Default::default()
        };
        for (keys, context) in [
            ("zjuibuysgd", "没事，"),
            ("gd", "上文。暂时不用"),
            ("github", ""),
            ("GitHub", ""),
            ("nihv", ""),
            ("100yr", "花了"),
        ] {
            let stages = engine.query_stages(keys, context, options).unwrap();
            assert_eq!(stages.output, engine.query(keys, context, options));
            for rows in [&stages.before, &stages.after] {
                assert!(rows.windows(2).all(|pair| pair[0].cost <= pair[1].cost));
                if !rows.is_empty() {
                    crate::metrics::validate(keys, rows).unwrap();
                }
            }
            let n = stages.finalists.len().min(options.limit);
            assert_eq!(stages.output[..n], stages.finalists[..n]);
        }
        assert!(engine.query_stages("a,b", "", options).is_none());
    }

    #[test]
    fn stage_counts_include_absent_paths_and_compare_the_same_samples() {
        let mut group = Group::default();
        for ranks in [
            [Some(16), Some(2), Some(1)],
            [Some(32), Some(1), Some(2)],
            [None, None, Some(1)],
            [Some(1), Some(33), None],
            [Some(17), Some(5), Some(1)],
            [None; 3],
        ] {
            group.record(ranks);
        }
        assert_eq!(group.n, 6);
        assert_eq!(group.before.top16, 2);
        assert_eq!(group.before.top32, 4);
        assert_eq!(group.after.top5, 3);
        assert_eq!(group.after.top32, 3);
        assert_eq!(group.after.all, 4);
        assert_eq!(group.rerank_top1.gained, 1);
        assert_eq!(group.rerank_top1.lost, 1);
        assert_eq!(group.downstream_top1.gained, 3);
        assert_eq!(group.downstream_top1.lost, 1);
        assert_eq!(group.final_top1_missing_before16, 2);
        assert_eq!(group.final_top1_missing_before32, 1);
    }
}
