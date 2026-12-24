mod candidates;
mod editor;
mod library;
mod words;
use super::*;
use cpui::{Color, CursorIcon, FillRule, IconName as Icon, Key, Path, Sizing, Theme};
pub(super) use words::WordManager;

const RED: Color = Color::hex(0xab372d);
const PALE: Color = Color::hex(0xfbece8);
const SOFT: Color = Color::hex(0xf7f8fa);
const LINE: Color = Color::hex(0xe1e4e8);
const MUTED: Color = Color::hex(0x596575);
const INK: Color = Color::hex(0x1b2636);
const GREEN: Color = Color::hex(0x137453);

pub fn theme() -> Theme {
    Theme {
        foreground: INK,
        muted_foreground: MUTED,
        muted: Color::hex(0xeff1f4),
        border: LINE,
        border_strong: Color::hex(0xc5cbd4),
        success: GREEN,
        ring: RED.alpha(0.27),
        ..Theme::light().with_accent(RED).with_radius(6)
    }
}
fn brand(ui: &mut Ui<'_>) {
    ui.canvas(38, 34).paint(|p| {
        for (shape, c) in [
            (&[(0., 9.), (17., 14.), (22., 25.)][..], RED),
            (&[(8., 0.), (24., 12.), (22., 24.)], Color::hex(0xd75240)),
            (&[(11., 28.), (21., 26.), (18., 23.)], Color::hex(0x812b26)),
            (
                &[(23., 25.), (26., 10.), (32., 5.), (38., 10.), (32., 9.)],
                INK,
            ),
        ] {
            let mut path = Path::new();
            path.move_to(shape[0].0, shape[0].1);
            for &(x, y) in &shape[1..] {
                path.line_to(x, y);
            }
            path.close();
            p.fill_path(&path, FillRule::NonZero, c);
        }
    });
    ui.text("行鹤").text_size(21).font_bold();
    ui.text("XHIM").text_size(14).font_semibold().muted();
}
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
        let compact = ui.window_size().1 < 658.;
        if !self.notice.is_empty() {
            ui.toast(std::mem::take(&mut self.notice)).warning();
        }
        ui.column().fill().children(|ui| {
            ui.row()
                .w_fill()
                .h(if compact { 54 } else { 66 })
                .px(22)
                .items_center()
                .gap(9)
                .children(|ui| {
                    brand(ui);
                    ui.column().w(20).children(|_| {});
                    if ui.segmented(&mut self.tab).children(|tabs| {
                        tabs.item(0, "实时测试").icon(Icon::Keyboard);
                        tabs.item(2, "自定义词")
                            .icon(Icon::KeyValue)
                            .badge(self.store.words.len());
                        tabs.item(1, "错例库")
                            .icon(Icon::Bookmark)
                            .badge(self.store.cases.len());
                    }) {
                        self.focus_code = self.tab == 0;
                        ui.request_repaint();
                    }
                    ui.spacer();
                    if self.tab == 0 && button(ui, Icon::Plus, "添加词条") {
                        self.quick_add_word(ui);
                    }
                    if button(ui, Icon::Keyboard, "快捷键") {
                        ui.open_dialog("keys");
                    }
                    if icon(ui, Icon::PanelBottomCollapsed, "最小化测试台", true) {
                        ui.minimize_window();
                    }
                });
            ui.row().w_fill().h(1).bg(LINE).children(|_| {});
            if self.tab == 0 {
                ui.row().fill().children(|ui| {
                    ui.column()
                        .w(Sizing::Percent(0.54))
                        .h_fill()
                        .px(24)
                        .py(if compact { 12 } else { 20 })
                        .gap(if compact { 9 } else { 14 })
                        .children(|ui| self.editor(ui, compact));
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
            } else if self.tab == 1 {
                self.library(ui);
            } else {
                self.word_list(ui);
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
                    if self.tab == 0 {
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
                    } else {
                        ui.text("仅保存在此电脑").muted().text_sm();
                    }
                });
        });
        self.dialogs(ui);
    }

    fn dialogs(&mut self, ui: &mut Ui<'_>) {
        ui.dialog("keys").title("键盘操作").children(|ui| {
            ui.column().w(390).gap(14).children(|ui| {
                for (key, label) in [
                    ("空格 / 1–5", "末尾确认整段，改选时锁定"),
                    ("F2 / Shift + F2", "锁定当前项 / 全部解锁"),
                    ("- / = 或 PageUp / PageDown", "切换候选页"),
                    ("Enter", "按原文写入编辑区"),
                    ("Shift + 空格 / Enter", "输入空格 / 换行"),
                    ("Esc", "清码，再按最小化"),
                    ("F5", "清除分句缓存并重算"),
                    ("Ctrl + Alt + 空格", "从目标窗口唤出测试台"),
                    ("Ctrl + Enter", "确认并回填目标窗口"),
                ] {
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(key).font_medium();
                        ui.spacer();
                        ui.text(label).muted();
                    });
                }
                if ui.button("关闭").w_fill().outline().clicked() {
                    ui.close_dialog("keys");
                }
            });
        });
        self.word_dialogs(ui);
        if ui
            .alert_dialog("delete", "删除这条错例？")
            .description("仅移除本机错例，不影响词库和模型。")
            .cancel("取消")
            .confirm("删除")
            .danger()
            .confirmed()
            && let Some(index) = self.pending_case.take()
        {
            note(ui, self.store.remove(index), "错例已移除");
            self.results.clear();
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
