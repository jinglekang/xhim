use super::*;

impl Workbench {
    pub(super) fn editor(&mut self, ui: &mut Ui<'_>, compact: bool) {
        let open = ui.is_dialog_open("keys") || ui.is_dialog_open("word");
        if !open && ui.take_key(Key::F5) {
            self.refresh(true);
        }
        let mut force = false;
        ui.row()
            .w_fill()
            .h(28)
            .items_center()
            .gap(12)
            .children(|ui| {
                ui.text("按键输入").text_size(16).font_semibold();
                ui.text(format!("{} / 4096", self.keys.chars().count()))
                    .text_sm()
                    .tabular_nums(true)
                    .muted();
                ui.spacer();
                if ui
                    .checkbox(&mut self.correct, "邻键纠错")
                    .tooltip("允许整词出现一次相邻键误触")
                    .changed()
                {
                    self.focus_code = true;
                }
                force = ui
                    .checkbox(&mut self.use_personal, "个人偏好")
                    .tooltip("使用本机自定义词和词频。分析中的改选仅本次有效")
                    .changed();
                self.focus_code |= force;
            });
        let mut choose = None;
        let mut raw = false;
        let mut page_change = 0;
        let mut send = false;
        let shortcuts = self.code_focused && !open && ui.input().preedit.is_empty();
        let toggle_lock = shortcuts && ui.take_key(Key::F2);
        let unlock = toggle_lock && ui.input().shift;
        let lock = toggle_lock && !unlock;
        if !open && ui.input().command && ui.take_key(Key::Enter) {
            send = true;
        }
        if shortcuts {
            if !ui.input().shift && ui.take_key(Key::Enter) {
                raw = true;
            }
            if ui.take_key(Key::PageDown) {
                page_change = 1;
            }
            if ui.take_key(Key::PageUp) {
                page_change = -1;
            }
            if ui.take_key(Key::Escape) {
                if self.keys.is_empty() {
                    ui.minimize_window();
                } else {
                    self.keys.clear();
                }
            }
            if self.keys.is_empty() && ui.take_key(Key::Backspace) {
                let mut range = self.selection.clone();
                if range.is_empty() {
                    range.start = self.draft[..range.start]
                        .char_indices()
                        .next_back()
                        .map_or(0, |(i, _)| i);
                }
                self.selection = range.start..range.start;
                self.draft.replace_range(range, "");
                self.move_draft = true;
            }
        }
        let before = self.keys.clone();
        let input = ui
            .textarea(&mut self.keys)
            .w_fill()
            .h(if compact { 66 } else { 86 })
            .mono()
            .large()
            .max_length(4096)
            .placeholder("输入双拼或英文，例如 nihc,aidamoxk!")
            .aria_label("按键输入")
            .response();
        if std::mem::take(&mut self.focus_code) {
            ui.focus(&input);
        }
        let move_to_end = std::mem::take(&mut self.move_to_end);
        if move_to_end {
            ui.select_text(&input, self.keys.len()..self.keys.len());
        }
        self.code_focused = input.focused();
        // CPUI delivers printable keys as text. Do not turn digits inside a paste into picks.
        if shortcuts
            && input.changed()
            && !input.pasted()
            && !ui.input().shift
            && !ui.input().command
            && !before.is_empty()
            && self.valid_selection()
        {
            match ui.input().text.as_str() {
                " " => choose = Some(0),
                "1" | "2" | "3" | "4" | "5" if !self.literal_digits => {
                    choose = Some((ui.input().text.as_bytes()[0] - b'1') as usize)
                }
                "-" => page_change = -1,
                "=" => page_change = 1,
                _ => {}
            }
            if choose.is_some() || page_change != 0 {
                self.keys = before;
                ui.select_text(&input, self.edit.selection());
                ui.request_repaint();
            }
        }
        if !move_to_end
            && choose.is_none()
            && page_change == 0
            && let Some(selection) = ui.text_selection(&input)
        {
            self.update_selection(selection.range());
        }
        self.refresh(force);
        if page_change != 0 {
            self.page = self
                .page
                .saturating_add_signed(page_change)
                .min(self.result.items.len().saturating_sub(1) / PAGE);
        }
        if raw {
            self.insert(None);
        }
        if let Some(i) = choose {
            self.pick(self.page * PAGE + i);
        }
        let preview = self.result.text(self.page * PAGE);
        let locks = self.edit.locked().len();
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.text("整段预览").text_size(16).font_semibold();
            if locks > 0 {
                let words = self
                    .edit
                    .locked()
                    .take(5)
                    .map(|(_, row)| row.text.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                if ui
                    .button(format!("解锁 {locks} 处"))
                    .small()
                    .ghost()
                    .tooltip(format!("已锁定 {words}\n取消全部锁定  Shift + F2"))
                    .clicked()
                    || unlock
                {
                    self.edit.unlock_all();
                    self.resume_typing();
                    ui.request_repaint();
                }
            } else if self.local_pick() {
                ui.text("局部改选").text_color(RED).text_sm();
            }
            ui.spacer();
            if icon(ui, Icon::Copy, "复制整段预览", !preview.is_empty()) {
                ui.copy_text(&preview);
                ui.toast("已复制预览").success();
            }
            if ui
                .button("锁定")
                .small()
                .outline()
                .disabled(self.result.code.is_empty() || !self.valid_selection())
                .tooltip("保留当前页第一项，继续输入  F2")
                .clicked()
                || lock
            {
                self.lock_choice(self.page * PAGE);
                ui.request_repaint();
            }
            if ui
                .button("确认到编辑区")
                .icon(Icon::ReturnKey)
                .small()
                .primary()
                .disabled(preview.is_empty())
                .tooltip("将整段预览写入编辑区")
                .clicked()
            {
                self.insert(Some(self.page * PAGE));
                ui.request_repaint();
            }
        });
        ui.column()
            .w_fill()
            .h(if compact { 67 } else { 90 })
            .gap(7)
            .children(|ui| {
                if preview.is_empty() {
                    ui.text("候选结果会随输入实时更新").muted().text_size(16);
                    ui.text("移动光标改分句，选中按键改词，末尾空格确认整段。")
                        .muted()
                        .text_sm();
                } else {
                    ui.scroll()
                        .w_fill()
                        .max_h(if compact { 36 } else { 58 })
                        .stick_to_end()
                        .children(|ui| {
                            ui.text(&preview)
                                .text_size(22)
                                .font_medium()
                                .w_fill()
                                .selectable();
                        });
                    let parts = visible_parts(&self.result.parts(self.page * PAGE));
                    ui.scroll().w_fill().h(23).stick_to_end().children(|ui| {
                        ui.text(&parts).w_fill().mono().muted().selectable();
                    });
                }
            });
        ui.row().w_fill().h(1).bg(LINE).children(|_| {});
        ui.row()
            .w_fill()
            .items_center()
            .h(22)
            .gap(12)
            .children(|ui| {
                ui.text("预期结果").font_semibold();
                ui.spacer();
                if !self.expected.is_empty() && self.last.is_some() {
                    let rank = self.result.rank(&self.expected);
                    let label = if locks > 0 {
                        format!("锁定后 · {}", rank_label(rank))
                    } else if self.local_pick() {
                        format!("局部 · {}", rank_label(rank))
                    } else {
                        rank_label(rank)
                    };
                    ui.text(label)
                        .font_semibold()
                        .text_color(if rank.is_some_and(|r| r <= 5) {
                            GREEN
                        } else {
                            RED
                        });
                } else {
                    ui.text("区分大小写和标点").text_sm().muted();
                }
            });
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            if ui
                .textarea(&mut self.expected)
                .h(if compact { 48 } else { 56 })
                .w_fill()
                .max_length(32767)
                .aria_label("整段预期结果")
                .placeholder("填入正确的整段文字，或右键选择候选")
                .changed()
            {
                ui.request_repaint();
            }
            let enabled = !self.keys.is_empty()
                && !self.expected.is_empty()
                && !self.use_personal
                && self.batch.is_none();
            if ui
                .button("保存错例")
                .icon(Icon::Bookmark)
                .outline()
                .disabled(!enabled)
                .tooltip(if self.use_personal {
                    "请先关闭个人偏好"
                } else {
                    "保存原始按键的独立结果，复测不含局部改选及锁定"
                })
                .clicked()
            {
                note(ui, self.save_case(), "已保存到错例库");
            }
        });
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            ui.text("编辑区").font_semibold();
            ui.text("光标前的文字作为上文").muted().text_sm();
            ui.spacer();
            if icon(ui, Icon::Copy, "复制编辑区", !self.draft.is_empty()) {
                ui.copy_text(&self.draft);
                ui.toast("已复制编辑区").success();
            }
            if icon(ui, Icon::Trash, "清空编辑区", !self.draft.is_empty()) {
                self.clear_draft();
                self.focus_code = true;
                ui.request_repaint();
            }
        });
        let draft = ui
            .textarea(&mut self.draft)
            .w_fill()
            .h_fill()
            .max_length(32767)
            .aria_label("编辑区")
            .placeholder("可直接编辑，或在这里输入上文")
            .response();
        if std::mem::take(&mut self.move_draft) {
            ui.select_text(&draft, self.selection.clone());
        } else if let Some(selection) = ui.text_selection(&draft) {
            self.selection = selection.range();
        }
        if self.selection.end > self.draft.len()
            || !self.draft.is_char_boundary(self.selection.start)
            || !self.draft.is_char_boundary(self.selection.end)
        {
            self.selection = self.draft.len()..self.draft.len();
        }
        if draft.changed() || draft.focused() {
            self.refresh(false);
        }
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if button(ui, Icon::RotateCcw, "重置测试") {
                self.load_probe(Probe::default(), String::new());
                ui.request_repaint();
            }
            if ui
                .checkbox(&mut self.literal_digits, "数字直输")
                .tooltip("按 1–5 直接输入数字，改用鼠标选词")
                .changed()
            {
                self.focus_code = true;
                ui.request_repaint();
            }
            ui.spacer();
            #[cfg(windows)]
            {
                send |= ui
                    .button("回填原窗口")
                    .icon(Icon::Send)
                    .small()
                    .outline()
                    .disabled(self.target.is_none())
                    .tooltip("在目标窗口按 Ctrl + Alt + 空格唤出，Ctrl + Enter 回填")
                    .clicked();
                if send {
                    self.send(ui);
                }
            }
        });
    }
}
