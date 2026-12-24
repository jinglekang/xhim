use super::*;

impl Workbench {
    pub(super) fn library(&mut self, ui: &mut Ui<'_>) {
        let busy = self.batch.is_some();
        let empty = self.store.cases.is_empty();
        let mut load = None;
        ui.column().fill().p(24).gap(16).children(|ui| {
            ui.row().w_fill().items_center().gap(14).children(|ui| {
                ui.text("错例复测").text_size(18).font_semibold();
                if !self.results.is_empty() {
                    ui.text(cases::summary(&self.results))
                        .tabular_nums(true)
                        .text_sm();
                }
                ui.spacer();
                if ui
                    .button("全部复测")
                    .primary()
                    .icon(Icon::Play)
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
                    ui.text("候选分析时填入预期结果，点击“保存错例”即可在这里复测。")
                        .muted();
                    if ui.button("返回候选分析").outline().clicked() {
                        self.tab = Tab::Analysis;
                        self.focus_code = true;
                        ui.request_repaint();
                    }
                });
                return;
            }
            ui.text("复测使用保存的上文和纠错设置，关闭个人偏好。原始名次始终保留。")
                .muted();
            ui.row()
                .w_fill()
                .px(14)
                .py(10)
                .bg(SOFT)
                .gap(12)
                .children(|ui| {
                    ui.text("按键 / 预期结果")
                        .w(Sizing::Percent(0.32))
                        .text_sm()
                        .muted();
                    ui.text("原始名次").w(110).text_sm().muted();
                    ui.text("复测名次").w(110).text_sm().muted();
                    ui.text("首选结果").w_fill().text_sm().muted();
                    ui.text("操作").w(104).text_sm().muted();
                });
            ui.scroll().fill().children(|ui| {
                for (i, c) in self.store.cases.iter().enumerate() {
                    let now = self.results.get(i);
                    ui.row()
                        .w_fill()
                        .px(14)
                        .py(11)
                        .gap(12)
                        .items_center()
                        .children(|ui| {
                            ui.column().w(Sizing::Percent(0.32)).gap(5).children(|ui| {
                                ui.text(&c.input.keys)
                                    .w_fill()
                                    .truncate()
                                    .mono()
                                    .tooltip(format!(
                                        "上文  {}\n邻键纠错  {}",
                                        c.input.context,
                                        if c.input.correct { "开" } else { "关" }
                                    ));
                                ui.text(&c.expected)
                                    .w_fill()
                                    .truncate()
                                    .font_semibold()
                                    .tooltip(&c.expected);
                            });
                            ui.text(rank_label(c.original.rank))
                                .w(110)
                                .muted()
                                .tooltip(format!(
                                    "原始模型  {}\n原始首选  {}",
                                    c.original.model, c.original.first
                                ));
                            ui.text(now.map_or("待复测".into(), |x| rank_label(x.rank)))
                                .w(110)
                                .text_color(match now {
                                    None => MUTED,
                                    Some(o) if o.rank == Some(1) => GREEN,
                                    _ => RED,
                                });
                            let first = &now.unwrap_or(&c.original).first;
                            ui.text(first).w_fill().truncate().tooltip(first);
                            ui.row().w(104).gap(6).items_center().children(|ui| {
                                if ui.button("载入").outline().small().clicked() {
                                    load = Some(i);
                                }
                                if icon(ui, Icon::Trash, "删除错例", !busy) {
                                    self.pending_case = Some(i);
                                    ui.open_dialog("delete");
                                }
                            });
                        });
                    ui.row().w_fill().h(1).bg(LINE).children(|_| {});
                }
            });
        });
        if let Some(i) = load {
            let c = &self.store.cases[i];
            if self.draft.is_empty() && self.keys.is_empty() {
                self.load_probe(c.input.clone(), c.expected.clone());
            } else {
                self.pending_case = Some(i);
                ui.open_dialog("replace");
            }
            ui.request_repaint();
        }
    }
}
