use crate::palette::{LINE, SOFT};
use cpui::{App, IconName, Key, Ui};

pub const SHORTCUTS_SIZE: (u32, u32) = (476, 528);
pub const ABOUT_SIZE: (u32, u32) = (440, 232);

pub struct Shortcuts;
pub struct About;

fn footer(ui: &mut Ui<'_>, leading: impl FnOnce(&mut Ui<'_>)) {
    ui.row().w_fill().h(1).bg(LINE).children(|_| {});
    ui.row()
        .w_fill()
        .h(60)
        .px(20)
        .items_center()
        .bg(SOFT)
        .children(|ui| {
            leading(ui);
            ui.spacer();
            if ui.button("关闭").primary().w(78).clicked() || ui.key_pressed(Key::Escape) {
                ui.request_close();
            }
        });
}

fn group(ui: &mut Ui<'_>, title: &str, rows: &[(&str, &[&str])]) {
    ui.column().w_fill().gap(7).children(|ui| {
        ui.text(title).text_size(16).font_semibold();
        for &(action, keys) in rows {
            ui.row().w_fill().items_center().gap(5).children(|ui| {
                ui.text(action);
                ui.spacer();
                for key in keys {
                    ui.kbd(key);
                }
            });
        }
    });
}

impl App for Shortcuts {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().children(|ui| {
            ui.column().fill().px(24).py(18).gap(16).children(|ui| {
                group(
                    ui,
                    "输入与上屏",
                    &[
                        ("切换中英文", &["单按 Shift", "Ctrl + 空格"]),
                        ("确认高亮候选", &["空格"]),
                        ("按原始按键上屏", &["Enter"]),
                        ("取消组合", &["Esc"]),
                    ],
                );
                group(
                    ui,
                    "选择候选",
                    &[
                        ("按编号选词，第 10 项按 0", &["1–9", "0"]),
                        ("上一个 / 下一个", &["↑", "↓"]),
                        ("上一页 / 下一页", &["PageUp", "PageDown", "−", "="]),
                        ("本次组合切换数字直输", &["F3"]),
                    ],
                );
                group(
                    ui,
                    "编辑组合",
                    &[
                        ("移动光标，按住 Shift 可选中", &["←", "→", "Home", "End"]),
                        ("撤销上一步选词或向前删除", &["Backspace"]),
                        ("向后删除", &["Delete"]),
                        ("锁定候选 / 解除锁定", &["F2", "Shift + F2"]),
                    ],
                );
            });
            footer(ui, |ui| {
                ui.text("小键盘始终直接输入数字。").text_size(13).muted();
            });
        });
    }
}

impl App for About {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().children(|ui| {
            ui.column().fill().px(24).py(22).gap(16).children(|ui| {
                ui.row().w_fill().items_center().gap(14).children(|ui| {
                    ui.column().gap(4).children(|ui| {
                        ui.text("行鹤输入法").text_size(22).font_bold();
                        ui.text("小鹤双拼 · 中英混打 · 本地运行").muted();
                    });
                    ui.spacer();
                    ui.text(concat!("v", env!("CARGO_PKG_VERSION"))).muted();
                });
                ui.row().w_fill().h(1).bg(LINE).children(|_| {});
                ui.column().gap(6).children(|ui| {
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("在中文模式下输入");
                        ui.kbd("xhimver");
                    });
                    ui.text("查看当前应用加载的输入法版本和模型指纹。").muted();
                });
            });
            footer(ui, |ui| {
                if ui
                    .button("复制项目地址")
                    .icon(IconName::Copy)
                    .ghost()
                    .clicked()
                {
                    ui.copy_text("https://github.com/jinglekang/xhim");
                    ui.toast("已复制项目地址").success();
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen};

    fn check_window(mut app: impl App, (width, height): (u32, u32), expected: &[&str]) {
        let mut ctx = Context::new(crate::palette::theme());
        let mut screen = Offscreen::new(width as f32, height as f32, 1.).unwrap();
        for _ in 0..2 {
            ctx.frame(&mut screen, &mut app);
        }
        let tree = ctx.accessibility();
        for label in expected {
            let node = tree
                .nodes
                .iter()
                .map(|(_, node)| node)
                .find(|node| node.label() == Some(label) || node.value() == Some(label))
                .unwrap_or_else(|| panic!("missing {label}"));
            let rect = node.bounds().unwrap();
            assert!(
                rect.x0 >= 0.
                    && rect.x1 <= width as f64
                    && rect.y0 >= 0.
                    && rect.y1 <= height as f64,
                "clipped {label}"
            );
        }
        ctx.input.push_key(Key::Escape);
        assert!(ctx.frame(&mut screen, &mut app).request_close);
    }

    #[test]
    fn keyboard_reference_includes_number_selection_and_editing() {
        check_window(
            Shortcuts,
            SHORTCUTS_SIZE,
            &["Ctrl + 空格", "0", "PageDown", "F3", "Shift + F2", "关闭"],
        );
    }

    #[test]
    fn about_shows_the_product_version() {
        check_window(
            About,
            ABOUT_SIZE,
            &[
                "行鹤输入法",
                concat!("v", env!("CARGO_PKG_VERSION")),
                "xhimver",
                "复制项目地址",
                "关闭",
            ],
        );
    }
}
