use super::*;
use xhim_settings::list::{self, Action};

fn position(rank: Option<usize>) -> String {
    match rank {
        Some(1) => "首选".into(),
        Some(n) => format!("第 {n} 名"),
        None => "未命中".into(),
    }
}

fn comparison(ui: &mut Ui<'_>, case: &Case, now: Option<&Outcome>) {
    let best = case.best_rank();
    if let Some(outcome) = &case.best {
        ui.text(position(best))
            .w(94)
            .tabular_nums(true)
            .tooltip(format!("模型  {}\n首选  {}", outcome.model, outcome.first));
    } else {
        ui.text("未命中").w(94).muted();
    }
    let Some(result) = now else {
        ui.text("待复测").w(134).muted();
        ui.text("—").w_fill().muted();
        return;
    };
    let mut label = position(result.rank);
    let color = if case.regressed(result) {
        if let (Some(best), Some(rank)) = (best, result.rank) {
            label.push_str(&format!("  ↓ {}", rank - best));
        } else {
            label.push_str("  ↓");
        }
        RED
    } else if result.rank == Some(1) {
        GREEN
    } else {
        INK
    };
    ui.text(label)
        .w(134)
        .font_medium()
        .tabular_nums(true)
        .text_color(color);
    ui.text(&result.first)
        .w_fill()
        .truncate()
        .tooltip(&result.first);
}

fn headings(ui: &mut Ui<'_>) {
    ui.row()
        .w_fill()
        .px(14)
        .py(10)
        .gap(12)
        .bg(SOFT)
        .children(|ui| {
            ui.text("预期结果 / 按键")
                .w(Sizing::Percent(0.32))
                .text_sm()
                .muted();
            ui.text("历史最佳")
                .w(94)
                .text_sm()
                .muted()
                .tooltip("只在名次提升时更新，保存在本机");
            ui.text("本次名次")
                .w(134)
                .text_sm()
                .muted()
                .tooltip("红色箭头表示低于历史最佳，数字表示退后的名次");
            ui.text("本次首选").w_fill().text_sm().muted();
            list::heading(ui);
        });
}

impl Workbench {
    pub(super) fn library(&mut self, ui: &mut Ui<'_>) {
        let busy = self.batch.is_some();
        let empty = self.store.cases.is_empty();
        let mut load = None;
        let regressions = self.regressions();
        if regressions == 0 {
            self.only_regressions = false;
        }
        ui.column().fill().p(24).gap(16).children(|ui| {
            ui.row().w_fill().items_center().gap(14).children(|ui| {
                ui.text("错例复测").text_size(18).font_semibold();
                if !self.results.is_empty() {
                    ui.text(cases::summary(&self.results))
                        .tabular_nums(true)
                        .text_sm();
                }
                ui.spacer();
                if regressions > 0 {
                    ui.text(format!("退步 {regressions}"))
                        .text_color(RED)
                        .font_semibold();
                    ui.checkbox(&mut self.only_regressions, "只看退步");
                } else if !self.results.is_empty() {
                    ui.text("无退步").text_color(GREEN).text_sm();
                }
                if ui
                    .button("全部复测")
                    .primary()
                    .icon(Icon::Play)
                    .tooltip("使用保存的上文与纠错选项，关闭个人偏好")
                    .loading(busy)
                    .disabled(empty || busy)
                    .clicked()
                {
                    self.run_cases(ui);
                }
            });
            if empty {
                ui.column().fill().center().gap(14).children(|ui| {
                    ui.icon(Icon::Bookmark).size(32).text_color(MUTED);
                    ui.text("还没有保存错例").font_semibold().text_size(17);
                    ui.text("在候选分析中点击“记录错例”，填入预期结果后保存。")
                        .muted();
                    if ui.button("返回候选分析").outline().clicked() {
                        self.tab = Tab::Analysis;
                        self.focus_code = true;
                        ui.request_repaint();
                    }
                });
                return;
            }
            ui.column().fill().children(|ui| {
                headings(ui);
                ui.scroll().fill().children(|ui| {
                    for (i, c) in self.store.cases.iter().enumerate() {
                        let now = self.results.get(i);
                        if self.only_regressions && !now.is_some_and(|o| c.regressed(o)) {
                            continue;
                        }
                        ui.row()
                            .w_fill()
                            .px(14)
                            .py(10)
                            .gap(12)
                            .items_center()
                            .hover(|s| s.bg(SOFT))
                            .children(|ui| {
                                ui.column().w(Sizing::Percent(0.32)).gap(4).children(|ui| {
                                    ui.text(&c.expected)
                                        .w_fill()
                                        .truncate()
                                        .font_semibold()
                                        .tooltip(&c.expected);
                                    ui.text(&c.input.keys)
                                        .w_fill()
                                        .truncate()
                                        .mono()
                                        .muted()
                                        .text_sm()
                                        .tooltip(format!(
                                            "{}\n上文  {}\n邻键纠错  {}",
                                            c.input.keys,
                                            if c.input.context.is_empty() {
                                                "无"
                                            } else {
                                                &c.input.context
                                            },
                                            if c.input.correct { "开" } else { "关" }
                                        ));
                                });
                                comparison(ui, c, now);
                                match list::actions(
                                    ui,
                                    "载入",
                                    "在候选分析中查看这条错例",
                                    "删除错例",
                                    !busy,
                                ) {
                                    Some(Action::Open) => load = Some(i),
                                    Some(Action::Delete) => {
                                        self.pending_case = Some(i);
                                        ui.open_dialog("delete");
                                    }
                                    None => {}
                                }
                            });
                        ui.row().w_fill().h(1).bg(LINE).children(|_| {});
                    }
                });
            });
        });
        if let Some(i) = load {
            let c = &self.store.cases[i];
            if self.draft.is_empty() && self.keys.is_empty() && self.expected.is_empty() {
                self.load_probe(c.input.clone(), c.expected.clone());
            } else {
                self.pending_case = Some(i);
                ui.open_dialog("replace");
            }
            ui.request_repaint();
        }
    }
}
