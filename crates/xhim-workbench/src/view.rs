mod candidates;
mod editor;
mod library;
use super::*;
use crate::palette::*;
use cpui::{Color, CursorIcon, IconName as Icon, Key, Sizing};
const PALE: Color = Color::hex(0xfbece8);

fn button(ui: &mut Ui<'_>, icon: Icon, label: &str) -> bool {
    ui.button(label).icon(icon).ghost().small().clicked()
}
fn icon(ui: &mut Ui<'_>, kind: Icon, label: &str, enabled: bool) -> bool {
    ui.button(label)
        .icon(kind)
        .icon_only()
        .tooltip(label)
        .small()
        .ghost()
        .disabled(!enabled)
        .clicked()
}
fn note(ui: &mut Ui<'_>, result: Result<()>, text: &str) {
    match result {
        Ok(()) => {
            ui.toast(text).success();
        }
        Err(e) => {
            ui.toast(e).danger();
        }
    }
    ui.request_repaint();
}
fn clickable(ui: &mut Ui<'_>, row: &cpui::Response) -> bool {
    if row.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    row.clicked()
}
fn rank_label(rank: Option<usize>) -> String {
    match rank {
        None => "未命中".into(),
        Some(1) => "首选命中".into(),
        Some(n) if n <= 5 => format!("前五 · 第 {n} 名"),
        Some(n) => format!("第 {n} 名"),
    }
}
fn kind(label: &str) -> &'static str {
    match label {
        "raw" => "原文",
        "short" => "简拼",
        "predict" => "补全",
        "partial" => "半码",
        "custom" => "自定义",
        "custom_completion" => "个人补全",
        "personal" => "个人词",
        "correct" => "纠错",
        _ => "精确",
    }
}
fn visible_parts(parts: &[String]) -> String {
    parts
        .join(" · ")
        .replace('\n', "↵")
        .replace('\r', "")
        .replace('\t', "⇥")
}
impl Workbench {
    pub fn draw(&mut self, ui: &mut Ui<'_>) {
        #[cfg(windows)]
        if let Some(saved) = self.trial.word_update() {
            // Trial input shares this index. An explicit SQLite refresh here
            // would put a busy writer back on the UI thread.
            self.update_words(self.store.personal.words());
            if !saved {
                self.notice = "自定义词未能更新，请检查本机词库".into();
            }
        }
        let (width, height) = ui.window_size();
        if let Some(screen) = ui.window_monitor() {
            let area = screen.work_area;
            if width > area.w + 0.5 || height > area.h + 0.5 {
                ui.set_window_size(width.min(area.w), height.min(area.h));
            }
        }
        let compact = height < 658.;
        if !self.notice.is_empty() {
            ui.toast(std::mem::take(&mut self.notice)).warning();
        }
        #[cfg(windows)]
        let mut menu_open = false;
        #[cfg(not(windows))]
        let menu_open = false;
        window::title_bar(ui, TITLE, |ui| {
            ui.spacer();
            if ui.segmented(&mut self.tab).children(|tabs| {
                tabs.item(Tab::Analysis, "候选分析").icon(Icon::Search);
                #[cfg(windows)]
                tabs.item(Tab::Typing, "输入体验").icon(Icon::Keyboard);
                tabs.item(Tab::Cases, "错例库")
                    .icon(Icon::Bookmark)
                    .badge(self.store.cases.len());
            }) {
                if self.tab == Tab::Analysis && self.use_personal {
                    self.reload_words();
                }
                self.focus_code = self.tab == Tab::Analysis;
                ui.request_repaint();
            }
            ui.spacer();
            #[cfg(windows)]
            {
                menu_open = xhim_settings::menu(ui);
                ui.column().w(1).h(16).bg(LINE).children(|_| {});
            }
        });
        ui.column().fill().children(|ui| {
            #[cfg(windows)]
            if self.tab != Tab::Typing || menu_open {
                self.trial.hide();
            }
            if self.tab == Tab::Analysis {
                ui.row().fill().children(|ui| {
                    ui.column()
                        .w(Sizing::Percent(0.54))
                        .h_fill()
                        .px(24)
                        .py(if compact { 12 } else { 20 })
                        .gap(if compact { 9 } else { 14 })
                        .children(|ui| self.editor(ui, compact, menu_open));
                    ui.column().w(1).h_fill().bg(LINE).children(|_| {});
                    ui.column()
                        .fill()
                        .p(if compact { 16 } else { 22 })
                        .gap(12)
                        .bg(SOFT)
                        .children(|ui| {
                            if self.keys.is_empty() {
                                self.examples(ui);
                            } else {
                                self.candidates(ui);
                            }
                        });
                });
            } else if self.tab == Tab::Cases {
                self.library(ui);
            } else {
                #[cfg(windows)]
                self.try_input(ui, menu_open);
            }
            ui.row().w_fill().h(1).bg(LINE).children(|_| {});
            ui.row()
                .w_fill()
                .h(40)
                .px(22)
                .items_center()
                .gap(10)
                .children(|ui| {
                    ui.column()
                        .size(8, 8)
                        .rounded_full()
                        .bg(GREEN)
                        .children(|_| {});
                    ui.text("本地模型").text_sm().font_medium();
                    ui.text(format!("INT8  ·  {}", self.engine.fingerprint))
                        .text_sm()
                        .mono()
                        .muted()
                        .tooltip("三个运行文件的联合指纹");
                    if icon(
                        ui,
                        Icon::Refresh,
                        "重新加载模型与词典",
                        self.batch.is_none(),
                    ) {
                        note(ui, self.reload(), "模型和词典已重新加载");
                    }
                    ui.spacer();
                    if self.tab == Tab::Analysis {
                        ui.text("小鹤双拼  ·  中英混打").muted().text_sm();
                        ui.text(if self.use_personal {
                            "个人偏好开启"
                        } else {
                            "独立测试"
                        })
                        .text_sm()
                        .text_color(if self.use_personal {
                            RED
                        } else {
                            MUTED
                        });
                    } else if self.tab == Tab::Typing {
                        ui.text("改选会调频，分步组词和英文词可自动保存到本机")
                            .muted()
                            .text_sm();
                    } else {
                        ui.text("仅保存在此电脑").muted().text_sm();
                    }
                });
        });
        self.dialogs(ui);
    }

    #[cfg(windows)]
    fn try_input(&mut self, ui: &mut Ui<'_>, menu_open: bool) {
        ui.column().fill().p(22).gap(14).bg(SOFT).children(|ui| {
            ui.row().w_fill().items_center().gap(14).children(|ui| {
                let chinese = self.trial.chinese();
                ui.text(if chinese {
                    "中文混输"
                } else {
                    "英文直通"
                })
                .text_size(16)
                .font_semibold()
                .text_color(if chinese { RED } else { INK });
                ui.text("Shift 切换中英").text_sm().muted();
                ui.spacer();
                if button(ui, Icon::Trash, "清空") {
                    self.trial.clear();
                }
            });
            ui.column().fill().rounded(8).bg(LINE).p(1).children(|ui| {
                ui.column()
                    .fill()
                    .rounded(7)
                    .bg(Color::hex(0xffffff))
                    .p(18)
                    .children(|ui| {
                        if let Some(error) = &self.trial.error {
                            ui.text(error).text_color(RED);
                            if ui.button("重试").clicked() {
                                self.trial = Default::default();
                            }
                        } else if !menu_open {
                            let rect = ui
                                .canvas(Sizing::Grow(1.), Sizing::Grow(1.))
                                .paint(|_| {})
                                .rect();
                            self.trial.place(ui, rect, &self.engine, &self.store);
                        }
                    });
            });
            ui.row().w_fill().items_center().gap(22).children(|ui| {
                for (key, action) in [
                    ("↑ ↓", "切换候选"),
                    ("空格", "确认"),
                    ("数字键", "选词"),
                    ("Enter", "原样输入"),
                    ("Esc", "取消组合"),
                    ("F3", "数字直输"),
                ] {
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text(key).text_sm().font_medium();
                        ui.text(action).text_sm().muted();
                    });
                }
            });
        });
    }

    fn dialogs(&mut self, ui: &mut Ui<'_>) {
        if ui
            .alert_dialog("delete", "删除这条错例？")
            .description("仅移除本机错例，不影响词库和模型。")
            .cancel("取消")
            .confirm("删除")
            .danger()
            .confirmed()
            && let Some(index) = self.pending_case.take()
        {
            note(ui, self.remove_case(index), "错例已移除");
        }
        if ui
            .alert_dialog("replace", "载入保存的测试？")
            .description("当前按键、编辑区和预期结果将被替换。")
            .cancel("取消")
            .confirm("载入")
            .confirmed()
            && let Some(i) = self.pending_case.take()
        {
            let c = &self.store.cases[i];
            self.load_probe(c.input.clone(), c.expected.clone());
            ui.request_repaint();
        }
    }
}
