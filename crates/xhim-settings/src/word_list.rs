//! Local dictionary search, editing and conflict detection.
use crate::list::{self, Action};
use crate::palette::{LINE, MUTED, RED, SOFT};
use anyhow::Result;
use cpui::{IconName as Icon, Sizing, Ui};
use std::{path::Path, sync::Arc};
use xhim_core::words::{Dictionary, Personal, PersonalError};

pub(crate) struct WordBook {
    pub personal: Arc<Personal>,
    pub words: Dictionary,
}

impl WordBook {
    pub fn open(root: &Path) -> Result<Self, PersonalError> {
        let personal = Personal::open(root)?;
        let words = personal.words();
        Ok(Self { personal, words })
    }

    pub fn find_words(&self, query: &str) -> Vec<(&str, &str)> {
        let query = query.trim().to_ascii_lowercase();
        self.words
            .iter()
            .filter(|(key, entry)| {
                query.is_empty()
                    || key.contains(&query)
                    || entry.text.to_ascii_lowercase().contains(&query)
            })
            .map(|(key, entry)| (key, entry.text.as_str()))
            .collect()
    }
    pub fn save_word(
        &mut self,
        original: Option<(&str, &str)>,
        code: &str,
        text: &str,
    ) -> Result<()> {
        self.personal.save(&self.words, original, code, text)?;
        self.words = self.personal.words();
        Ok(())
    }
    pub fn remove_word(&mut self, key: &str, text: &str) -> Result<()> {
        self.personal.remove(&self.words, key, text)?;
        self.words = self.personal.words();
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct WordManager {
    query: String,
    form: WordForm,
    deleting: Option<(String, String)>,
    reveal: Option<(String, String)>,
}

#[derive(Default)]
struct WordForm {
    original: Option<(String, String)>,
    key: String,
    text: String,
    error: String,
}

const CODE_WIDTH: Sizing = Sizing::Percent(0.30);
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
                    match list::actions(ui, "编辑", "编辑按键和词条内容", "删除词条", true)
                    {
                        Some(Action::Open) => {
                            self.form = WordForm {
                                original: Some((key.into(), text.into())),
                                key: key.into(),
                                text: text.into(),
                                error: String::new(),
                            };
                            ui.open_dialog("word");
                        }
                        Some(Action::Delete) => {
                            self.deleting = Some((key.into(), text.into()));
                            ui.open_dialog("delete-word");
                        }
                        None => {}
                    }
                });
            ui.row().w_fill().h(1).bg(LINE).children(|_| {});
        });
    }

    pub fn list(&mut self, ui: &mut Ui<'_>, book: &WordBook) {
        ui.column().fill().p(24).gap(14).children(|ui| {
            let mut changed = false;
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                changed = ui
                    .text_input(&mut self.query)
                    .w_fill()
                    .icon(Icon::Search)
                    .clearable()
                    .aria_label("搜索按键或词条内容")
                    .placeholder("搜索按键或词条内容")
                    .changed();
                if ui.button("新增词条").icon(Icon::Plus).primary().clicked() {
                    self.form = WordForm::default();
                    ui.open_dialog("word");
                }
            });
            let rows = book.find_words(&self.query);
            let total = book.words.iter().count();
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("同一组按键可保存多个词，完整匹配时按词频优先显示。")
                    .muted();
                ui.spacer();
                ui.text(if self.query.trim().is_empty() {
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
                        ui.text("点击“新增词条”，或在输入时分步选字组成新词。")
                            .muted();
                    } else {
                        ui.icon(Icon::Search).size(32).text_color(MUTED);
                        ui.text("没有匹配的词条").font_semibold().text_size(17);
                        if ui.button("清空搜索").outline().clicked() {
                            self.query.clear();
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
                        ui.text("词条内容").w_fill().text_sm().muted();
                        ui.text("来源").w(54).text_sm().muted();
                        list::heading(ui);
                    });
                let list = ui
                    .list(rows.len())
                    .row_height(ROW_HEIGHT)
                    .fill()
                    .row_key(|i| rows[i])
                    .show(|ui, i| {
                        let (key, text) = rows[i];
                        let (_, entry) = book.words.find(key, text).unwrap();
                        self.row(ui, key, text, entry.learned);
                    });
                if changed {
                    ui.scroll_to_row(&list, 0);
                } else if let Some((key, text)) = self.reveal.take()
                    && let Some(i) = rows
                        .iter()
                        .position(|row| *row == (key.as_str(), text.as_str()))
                {
                    ui.scroll_to_row(&list, i);
                }
            });
        });
    }

    fn save_word(&mut self, book: &mut WordBook) -> Result<()> {
        let form = &self.form;
        let original = form
            .original
            .as_ref()
            .map(|(key, text)| (key.as_str(), text.as_str()));
        book.save_word(original, &form.key, &form.text)?;
        let key = form.key.to_ascii_lowercase();
        if !self.query.is_empty()
            && !book
                .find_words(&self.query)
                .contains(&(key.as_str(), form.text.as_str()))
        {
            self.query.clear();
        }
        self.reveal = Some((key, form.text.clone()));
        Ok(())
    }

    pub fn dialogs(&mut self, ui: &mut Ui<'_>, book: &mut WordBook) {
        let editing = self.form.original.is_some();
        ui.dialog("word")
            .title(if editing {
                "编辑词条"
            } else {
                "新增词条"
            })
            .children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    let form = &mut self.form;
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
                    ui.text("词条内容").font_medium();
                    let word = ui
                        .text_input(&mut form.text)
                        .w_fill()
                        .max_length(128)
                        .aria_label("词条内容")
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
                        ui.text("同一组按键可以添加不同的词。")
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
                            match self.save_word(book) {
                                Ok(()) => {
                                    ui.close_dialog("word");
                                    ui.toast("词条已保存").success();
                                }
                                Err(e) => self.form.error = e.to_string(),
                            }
                            ui.request_repaint();
                        }
                    });
                });
            });
        if let Some((key, text)) = self.deleting.as_ref() {
            let description = format!(
                "按键 {} 对应的词条“{}”将从本机词库移除。",
                preview(key),
                preview(text)
            );
            if ui
                .alert_dialog("delete-word", "删除这条自定义词？")
                .description(description)
                .cancel("取消")
                .confirm("删除")
                .danger()
                .confirmed()
            {
                match book.remove_word(key, text) {
                    Ok(()) => {
                        ui.toast("已删除自定义词").success();
                    }
                    Err(e) => {
                        ui.toast(e).danger();
                    }
                }
                self.deleting = None;
                ui.request_repaint();
            } else if ui.dialog_dismissed("delete-word") {
                self.deleting = None;
            }
        }
    }
}

fn preview(text: &str) -> String {
    let mut chars = text.chars();
    let mut s: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        s.push('…');
    }
    s
}
