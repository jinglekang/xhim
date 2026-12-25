use super::*;

#[derive(Default)]
pub(crate) struct WordManager {
    pub(crate) query: String,
    form: WordForm,
    deleting: Option<String>,
    reveal: Option<String>,
}

#[derive(Default)]
struct WordForm {
    original: Option<String>,
    key: String,
    text: String,
    error: String,
}

const CODE_WIDTH: Sizing = Sizing::Percent(0.30);
const ACTION_WIDTH: i32 = 110;
const ROW_HEIGHT: i32 = 49;

impl WordManager {
    fn row(&mut self, ui: &mut Ui<'_>, key: &str, text: &str, learned: bool) {
        ui.column().w_fill().children(|ui| {
            ui.row()
                .w_fill()
                .h(ROW_HEIGHT - 1)
                .px(14)
                .gap(12)
                .items_center()
                .hover(|s| s.bg(SOFT))
                .children(|ui| {
                    ui.text(key).w(CODE_WIDTH).mono().truncate().tooltip(key);
                    ui.text(text)
                        .w_fill()
                        .font_semibold()
                        .truncate()
                        .tooltip(text);
                    ui.text(if learned { "自动" } else { "手动" })
                        .w(54)
                        .text_sm()
                        .muted();
                    ui.row()
                        .w(ACTION_WIDTH)
                        .gap(8)
                        .items_center()
                        .children(|ui| {
                            if ui.button("编辑").outline().small().clicked() {
                                self.form = WordForm {
                                    original: Some(key.into()),
                                    key: key.into(),
                                    text: text.into(),
                                    error: String::new(),
                                };
                                ui.open_dialog("word");
                            }
                            if icon(ui, Icon::Trash, "删除词条", true) {
                                self.deleting = Some(key.into());
                                ui.open_dialog("delete-word");
                            }
                        });
                });
            ui.row().w_fill().h(1).bg(LINE).children(|_| {});
        });
    }
}

impl Workbench {
    pub(super) fn quick_add_word(&mut self, ui: &mut Ui<'_>) {
        let (key, mut text) = if self.result.code.is_empty() {
            self.last_word.clone()
        } else {
            (
                self.result.code.clone(),
                self.result.items[self.page * PAGE].text.clone(),
            )
        };
        if !self.selection.is_empty() {
            text = self.draft[self.selection.clone()].into();
        }
        self.words.form = WordForm {
            key,
            text,
            ..Default::default()
        };
        ui.open_dialog("word");
    }

    pub(super) fn word_list(&mut self, ui: &mut Ui<'_>) {
        ui.column().fill().p(24).gap(14).children(|ui| {
            let mut changed = false;
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("自定义词").text_size(18).font_semibold();
                ui.spacer();
                changed = ui
                    .text_input(&mut self.words.query)
                    .w(260)
                    .icon(Icon::Search)
                    .clearable()
                    .aria_label("搜索按键或首选词")
                    .placeholder("搜索按键或首选词")
                    .changed();
                if ui.button("新增词条").icon(Icon::Plus).primary().clicked() {
                    self.words.form = WordForm::default();
                    ui.open_dialog("word");
                }
            });
            let rows = self.store.find_words(&self.words.query);
            let total = self.store.words.entries.len();
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text(if self.use_personal {
                    "个人偏好已开启。整码命中时置顶，双拼词也可连打。"
                } else {
                    "在候选分析中开启“个人偏好”后，首选词会置顶。"
                })
                .muted();
                ui.spacer();
                ui.text(if self.words.query.trim().is_empty() {
                    format!("共 {total} 条")
                } else {
                    format!("找到 {} 条，共 {total} 条", rows.len())
                })
                .tabular_nums(true)
                .muted();
            });
            if rows.is_empty() {
                ui.column().fill().center().gap(12).children(|ui| {
                    if total == 0 {
                        ui.icon(Icon::KeyValue).size(32).text_color(MUTED);
                        ui.text("还没有自定义词").font_semibold().text_size(17);
                        ui.text("点击“新增词条”，或在候选分析中选词后点击“添加词条”。")
                            .muted();
                    } else {
                        ui.icon(Icon::Search).size(32).text_color(MUTED);
                        ui.text("没有匹配的词条").font_semibold().text_size(17);
                        if ui.button("清空搜索").outline().clicked() {
                            self.words.query.clear();
                            ui.request_repaint();
                        }
                    }
                });
                return;
            }
            ui.column().fill().children(|ui| {
                ui.row()
                    .w_fill()
                    .h(36)
                    .items_center()
                    .px(14)
                    .gap(12)
                    .bg(SOFT)
                    .children(|ui| {
                        ui.text("按键").w(CODE_WIDTH).text_sm().muted();
                        ui.text("首选词").w_fill().text_sm().muted();
                        ui.text("来源").w(54).text_sm().muted();
                        ui.text("操作").w(ACTION_WIDTH).text_sm().muted();
                    });
                let list = ui
                    .list(rows.len())
                    .row_height(ROW_HEIGHT)
                    .fill()
                    .row_key(|i| rows[i].0)
                    .show(|ui, i| {
                        let (key, text) = rows[i];
                        self.words
                            .row(ui, key, text, self.store.words.is_learned(key));
                    });
                if changed {
                    ui.scroll_to_row(&list, 0);
                } else if let Some(key) = self.words.reveal.take()
                    && let Some(i) = rows.iter().position(|row| row.0 == key)
                {
                    ui.scroll_to_row(&list, i);
                }
            });
        });
    }

    pub(super) fn reload_words(&mut self) {
        match self.store.reload_words() {
            Ok(true) => self.sync_words(),
            Ok(false) => {}
            Err(e) => self.notice = e.to_string(),
        }
    }

    fn sync_words(&mut self) {
        self.personal
            .set_dictionary(self.store.words.entries.clone());
        if self.use_personal {
            self.refresh(true);
        }
    }

    fn save_word(&mut self) -> Result<()> {
        let form = &self.words.form;
        self.store
            .save_word(form.original.as_deref(), &form.key, &form.text)?;
        let key = form.key.to_ascii_lowercase();
        if !self.words.query.is_empty()
            && !self
                .store
                .find_words(&self.words.query)
                .iter()
                .any(|r| r.0 == key)
        {
            self.words.query.clear();
        }
        self.words.reveal = Some(key);
        self.use_personal = true;
        self.sync_words();
        self.focus_code = self.tab == Tab::Analysis;
        Ok(())
    }

    pub(super) fn word_dialogs(&mut self, ui: &mut Ui<'_>) {
        let editing = self.words.form.original.is_some();
        ui.dialog("word")
            .title(if editing {
                "编辑词条"
            } else {
                "新增词条"
            })
            .children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    let form = &mut self.words.form;
                    ui.text("按键").font_medium();
                    let code = ui
                        .text_input(&mut form.key)
                        .w_fill()
                        .autofocus()
                        .max_length(64)
                        .mono()
                        .aria_label("按键")
                        .placeholder("例如 xhim")
                        .response();
                    ui.text("首选词").font_medium();
                    let word = ui
                        .text_input(&mut form.text)
                        .w_fill()
                        .max_length(128)
                        .aria_label("首选词")
                        .placeholder("例如 行鹤输入法")
                        .response();
                    if code.submitted() {
                        ui.focus(&word);
                    }
                    if code.changed() || word.changed() {
                        form.error.clear();
                    }
                    if !form.error.is_empty() {
                        ui.text(&form.error).w_fill().text_sm().text_color(RED);
                    } else {
                        ui.text("手动保存的首选词不会被自动学习覆盖。")
                            .w_fill()
                            .muted()
                            .text_sm();
                    }
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.spacer();
                        if ui.button("取消").ghost().clicked() {
                            ui.close_dialog("word");
                        }
                        if ui.button("保存").primary().clicked() || word.submitted() {
                            match self.save_word() {
                                Ok(()) => {
                                    ui.close_dialog("word");
                                    ui.toast("词条已保存，个人偏好已开启").success();
                                }
                                Err(e) => self.words.form.error = e.to_string(),
                            }
                            ui.request_repaint();
                        }
                    });
                });
            });
        if let Some(key) = self.words.deleting.as_deref()
            && let Some(text) = self.store.words.entries.get(key)
        {
            let description = format!("按键 {key} 对应的首选词“{text}”将从本机词库移除。");
            if ui
                .alert_dialog("delete-word", "删除这条自定义词？")
                .description(description)
                .cancel("取消")
                .confirm("删除")
                .danger()
                .confirmed()
            {
                match self.store.remove_word(key) {
                    Ok(()) => {
                        self.sync_words();
                        ui.toast("已删除自定义词").success();
                    }
                    Err(e) => {
                        ui.toast(e).danger();
                    }
                }
                self.words.deleting = None;
                ui.request_repaint();
            } else if ui.dialog_dismissed("delete-word") {
                self.words.deleting = None;
            }
        }
    }
}
