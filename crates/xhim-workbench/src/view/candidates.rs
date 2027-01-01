use super::*;

impl Workbench {
    pub(super) fn examples(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().h(28).items_center().children(|ui| {
            ui.text("试打示例").text_size(16).font_semibold();
            ui.spacer();
            ui.text("点击填入按键").muted().text_sm();
        });
        for (label, keys, expected, correct) in [
            ("中英混打", "aidamoxk", "AI大模型", false),
            ("整段标点", "nihc,aidamoxk!", "你好，AI大模型！", false),
            ("程序标识符", "scrollwidth", "scrollWidth", false),
            ("中英歧义", "code", "code", false),
            ("邻键误触", "nihv", "你好", true),
        ] {
            let (_, row) = ui
                .row()
                .w_fill()
                .h_fill()
                .max_h(72)
                .items_center()
                .px(10)
                .gap(12)
                .rounded(6)
                .hover(|s| s.bg(PALE))
                .children_with_response(|ui| {
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text(expected)
                            .text_size(16)
                            .font_medium()
                            .w_fill()
                            .truncate();
                        ui.text(keys).mono().text_sm().muted().w_fill().truncate();
                    });
                    ui.text(label).text_sm().muted();
                    ui.icon(Icon::ArrowUpRight).size(16).text_color(MUTED);
                });
            if clickable(ui, &row) {
                self.keys = keys.into();
                self.correct = correct;
                self.expected = expected.into();
                self.focus_code = true;
                self.move_to_end = true;
                self.refresh(true);
                ui.request_repaint();
            }
        }
        ui.spacer();
        ui.row().w_fill().h(1).bg(LINE).children(|_| {});
        ui.row().w_fill().items_center().gap(12).children(|ui| {
            let pick = if self.literal_digits {
                "鼠标"
            } else {
                "1–5"
            };
            for (key, action) in [("空格", "确认"), (pick, "选词"), ("F5", "重算")] {
                ui.row().items_center().gap(5).children(|ui| {
                    ui.text(key).text_sm().font_medium();
                    ui.text(action).text_sm().muted();
                });
            }
        });
    }

    pub(super) fn candidates(&mut self, ui: &mut Ui<'_>) {
        let count = self.result.items.len();
        ui.row()
            .w_fill()
            .h(28)
            .items_center()
            .gap(9)
            .children(|ui| {
                ui.text("候选排名").text_size(16).font_semibold();
                ui.text(format!("{count} 项")).muted().text_sm();
                ui.spacer();
                ui.icon(Icon::Timer).size(16).text_color(MUTED);
                ui.text(format!("{:.2} ms", self.elapsed.as_secs_f64() * 1000.))
                    .tabular_nums(true)
                    .font_medium()
                    .tooltip("本次整段解码耗时，包含分句缓存，不含界面绘制");
                if icon(ui, Icon::RotateCcw, "清除缓存并重算  F5", true) {
                    self.refresh(true);
                    self.focus_code = true;
                    ui.request_repaint();
                }
            });
        ui.row()
            .w_fill()
            .px(12)
            .gap(10)
            .items_center()
            .children(|ui| {
                ui.text("名次").muted().text_sm().w(36);
                let label = if !self.valid_selection() {
                    "请在同一分句内选词".to_owned()
                } else if self.local_pick() {
                    format!("改选  {}", self.result.code)
                } else {
                    "候选 / 切分".to_owned()
                };
                ui.text(&label)
                    .text_sm()
                    .w_fill()
                    .truncate()
                    .tooltip(&label)
                    .text_color(if self.local_pick() { RED } else { MUTED });
                ui.text("匹配").muted().text_sm().w(48);
                ui.text("代价").muted().text_sm().w(58).tooltip(
                    "同次排序的相对代价，越低越优。原文兜底、补列单字、自定义词置顶和个人补全不计。",
                );
            });
        let mut choice = None;
        for pos in 0..PAGE {
            let n = self.page * PAGE + pos;
            let Some(item) = self.result.items.get(n) else {
                ui.column().h_fill().children(|_| {});
                continue;
            };
            let highlighted = pos == 0;
            let cost = if matches!(item.kind, "raw" | "custom" | "custom_completion")
                || item.cost == 1000.
            {
                "—".into()
            } else {
                format!("{:.2}", item.cost)
            };
            let (_, r) = ui
                .row()
                .w_fill()
                .h_fill()
                .max_h(98)
                .px(12)
                .gap(10)
                .items_center()
                .rounded(6)
                .when(highlighted, |s| s.bg(PALE))
                .hover(|s| s.bg(Color::hex(0xe9edf2)))
                .children_with_response(|ui| {
                    ui.row().w(36).items_center().children(|ui| {
                        ui.text(format!("{:02}", n + 1))
                            .tabular_nums(true)
                            .font_semibold()
                            .text_color(if highlighted { RED } else { MUTED });
                    });
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text(&item.text)
                            .w_fill()
                            .text_size(17)
                            .font_semibold()
                            .text_color(if highlighted { RED } else { INK })
                            .truncate();
                        ui.text(visible_parts(&item.parts))
                            .mono()
                            .text_sm()
                            .w_fill()
                            .truncate()
                            .muted();
                    });
                    ui.text(kind(item.kind)).w(48).text_sm().muted();
                    ui.text(&cost).w(58).tabular_nums(true).text_sm().muted();
                });
            if clickable(ui, &r) {
                choice = Some(n);
            }
            if r.secondary_clicked() {
                self.expected = self.result.text(n);
                self.recording = true;
                ui.request_repaint();
            }
            let action = if self.local_pick() {
                "锁定此处"
            } else {
                "确认整段"
            };
            ui.tooltip(&r, format!("{}\n左键{action}，右键填入整段预期", item.text));
        }
        ui.row().w_fill().h(1).bg(LINE).children(|_| {});
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.text(if self.local_pick() && self.literal_digits {
                "点击锁定    - / = 翻页"
            } else if self.local_pick() {
                "1–5 锁定    - / = 翻页"
            } else if self.literal_digits {
                "点击选词    - / = 翻页"
            } else {
                "1–5 选词    - / = 翻页"
            })
            .text_sm()
            .muted();
            ui.spacer();
            if icon(ui, Icon::ChevronLeft, "上一页", self.page > 0) {
                self.page -= 1;
                self.focus_code = true;
                ui.request_repaint();
            }
            ui.text(format!("{} / {}", self.page + 1, count.div_ceil(PAGE)))
                .tabular_nums(true);
            if icon(
                ui,
                Icon::ChevronRight,
                "下一页",
                (self.page + 1) * PAGE < count,
            ) {
                self.page += 1;
                self.focus_code = true;
                ui.request_repaint();
            }
        });
        if let Some(i) = choice {
            self.pick(i);
            ui.request_repaint();
        }
    }
}
