use crate::word_list::{WordBook, WordManager};
use cpui::{App, IconName, Key, Ui};
use xhim_core::words::{PersonalError, user_dir};

pub struct Words {
    book: Result<WordBook, PersonalError>,
    manager: WordManager,
    focused: bool,
}

impl Words {
    pub fn load() -> Self {
        Self::new(user_dir().and_then(|root| WordBook::open(&root)))
    }

    fn new(book: Result<WordBook, PersonalError>) -> Self {
        Self {
            book,
            manager: WordManager::default(),
            focused: true,
        }
    }
}

impl App for Words {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let editing = ui.is_dialog_open("word") || ui.is_dialog_open("delete-word");
        if !editing && ui.key_pressed(Key::Escape) {
            ui.request_close();
            return;
        }
        let book = match &mut self.book {
            Ok(book) => book,
            Err(error) => {
                let message = error.to_string();
                ui.column().fill().center().gap(12).children(|ui| {
                    ui.text("无法打开本机词库").font_semibold().text_size(17);
                    ui.text(message).muted();
                    if ui
                        .button("重试")
                        .icon(IconName::Refresh)
                        .outline()
                        .clicked()
                    {
                        *self = Self::load();
                        ui.request_repaint();
                    }
                });
                return;
            }
        };

        // Retain the original snapshot until the editor closes. A concurrent
        // edit must cause a conflict, never overwrite a newer entry on save.
        if !editing {
            if ui.window_focused() && !self.focused && book.personal.refresh().is_err() {
                ui.toast("无法刷新本机词库，请重新打开自定义词。").warning();
            }
            book.words = book.personal.words();
        }
        self.focused = ui.window_focused();
        self.manager.list(ui, book);
        self.manager.dialogs(ui, book);
    }
}

#[cfg(test)]
mod tests;
