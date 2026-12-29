use crate::palette::{LINE, RED, SOFT};
use cpui::{App, IconName, Key, Ui};
use xhim_engine::{
    input::{MAX_PAGE_SIZE, Settings},
    settings,
};

pub struct Panel {
    original: Option<Settings>,
    count: usize,
    correct: bool,
    error: Option<&'static str>,
}

impl Panel {
    pub fn load() -> Self {
        match settings::load() {
            Ok(values) => Self::from(values),
            Err(_) => Self {
                original: None,
                error: Some("无法读取设置。保存将替换原文件。"),
                ..Self::from(Settings::default())
            },
        }
    }

    fn count_hint(&self) -> String {
        let keys = match self.count {
            1 => "按 1 选词".into(),
            10 => "按 1–9 选词，第 10 项按 0".into(),
            n => format!("按 1–{n} 选词"),
        };
        format!("{keys}，按 F3 直接输入数字。")
    }

    fn actions(&mut self, ui: &mut Ui<'_>) {
        if ui
            .button("恢复默认")
            .icon(IconName::Refresh)
            .ghost()
            .clicked()
        {
            let values = Settings::default();
            self.original = None;
            self.count = values.page_size();
            self.correct = values.correct();
            ui.request_repaint();
        }
        ui.spacer();
        if ui.button("取消").outline().w(78).clicked() {
            ui.request_close();
        }
        if ui.button("保存").primary().w(78).clicked() {
            match settings::save_changes(self.original, Settings::new(self.count, self.correct)) {
                Ok(()) => ui.request_close(),
                Err(_) => {
                    self.error = Some("无法保存设置，请检查文件权限后重试。");
                    ui.request_repaint();
                }
            }
        }
    }
}

impl From<Settings> for Panel {
    fn from(values: Settings) -> Self {
        Self {
            original: Some(values),
            count: values.page_size(),
            correct: values.correct(),
            error: None,
        }
    }
}

impl App for Panel {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if ui.key_pressed(Key::Escape) {
            ui.request_close();
        }
        ui.column().fill().children(|ui| {
            ui.column().fill().px(24).py(21).gap(17).children(|ui| {
                ui.column().w_fill().gap(9).children(|ui| {
                    ui.text("每页候选数").text_size(16).font_semibold();
                    ui.segmented(&mut self.count)
                        .w_fill()
                        .aria_label("每页候选数")
                        .children(|group| {
                            for n in 1..=MAX_PAGE_SIZE {
                                group.item(n, n);
                            }
                        });
                    if let Some(message) = self.error {
                        ui.text(message).text_color(RED).text_size(13);
                    } else {
                        ui.text(self.count_hint()).text_size(13).muted();
                    }
                });
                ui.row().w_fill().h(1).bg(LINE).children(|_| {});
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.column().w_fill().gap(5).children(|ui| {
                        ui.text("邻键纠错").text_size(16).font_semibold();
                        ui.text("误按相邻按键时，也能看到纠正后的候选词。")
                            .text_size(13)
                            .muted();
                    });
                    ui.switch(&mut self.correct, "").aria_label("邻键纠错");
                });
            });
            ui.row().w_fill().h(1).bg(LINE).children(|_| {});
            ui.row()
                .w_fill()
                .h(64)
                .px(20)
                .gap(10)
                .items_center()
                .bg(SOFT)
                .children(|ui| self.actions(ui));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen};

    #[test]
    fn all_sizes_correction_and_reset_are_reachable_without_loading_user_data() {
        let mut panel = Panel::from(Settings::default());
        let mut ctx = Context::new(crate::palette::theme());
        let mut screen = Offscreen::new(470., 286., 1.).unwrap();
        let mut click = |panel: &mut Panel, label: &str| {
            for _ in 0..2 {
                ctx.frame(&mut screen, panel);
            }
            let tree = ctx.accessibility();
            let rect = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("missing control {label}"))
                .1
                .bounds()
                .unwrap();
            assert!(rect.x0 >= 0. && rect.x1 <= 470. && rect.y0 >= 0. && rect.y1 <= 286.);
            ctx.input.pointer = Some((
                ((rect.x0 + rect.x1) / 2.) as f32,
                ((rect.y0 + rect.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.frame(&mut screen, panel);
            ctx.input.released = true;
            ctx.frame(&mut screen, panel);
        };
        for size in 1..=10 {
            click(&mut panel, &size.to_string());
            assert_eq!(panel.count, size);
        }
        assert!(panel.count_hint().contains("第 10 项按 0"));
        click(&mut panel, "邻键纠错");
        assert!(!panel.correct);
        panel.error = Some("无法保存设置，请检查文件权限后重试。");
        click(&mut panel, "恢复默认");
        assert!(panel.original.is_none());
        assert_eq!(panel.count, 5);
        assert!(panel.correct);
    }
}
