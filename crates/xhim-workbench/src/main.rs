#![cfg_attr(windows, windows_subsystem = "windows")]
mod cases;
#[cfg(test)]
mod tests;
mod view;
#[cfg(windows)]
mod windows;
use xhim_settings::{palette, window};

use anyhow::{Context as _, Result, ensure};
use cases::{Case, Outcome, Probe, Store};
use cpui::{App, AppControl, Ui, Window};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use xhim_core::{Composition, Engine, Preedit, Session};

const TITLE: &str = "行鹤测试台";
const PAGE: usize = 5;

fn model_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.ancestors()
        .skip(1)
        .take(4)
        .chain(std::env::current_dir().as_deref())
        .map(|p| p.join("model"))
        .find(|p| p.join("lm.int8.safetensors").is_file())
        .context("缺少 model/lm.int8.safetensors，请按 docs/TRAINING.md 准备模型")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Analysis,
    Typing,
    Cases,
}

struct Workbench {
    engine: Arc<Engine>,
    store: Store,
    clean: Session,
    personal: Session,
    use_personal: bool,
    correct: bool,
    literal_digits: bool,
    keys: String,
    edit: Preedit,
    draft: String,
    selection: Range<usize>,
    expected: String,
    recording: bool,
    last: Option<Probe>,
    result: Composition,
    elapsed: Duration,
    page: usize,
    focus_code: bool,
    code_focused: bool,
    move_to_end: bool,
    move_draft: bool,
    tab: Tab,
    results: Vec<Outcome>,
    only_regressions: bool,
    batch: Option<Receiver<Vec<Outcome>>>,
    pending_case: Option<usize>,
    focused: bool,
    #[cfg(windows)]
    settings: xhim_settings::SettingsWindows,
    notice: String,
    #[cfg(windows)]
    hotkey: Option<Receiver<Option<windows::Target>>>,
    #[cfg(windows)]
    target: Option<windows::Target>,
    #[cfg(windows)]
    send_since: Option<Instant>,
    #[cfg(windows)]
    trial: windows::trial::Trial,
}
impl Workbench {
    fn new(engine: Arc<Engine>, store: Store) -> Self {
        let personal = store.personal.session();
        Self {
            engine,
            store,
            personal,
            clean: Session::default(),
            use_personal: false,
            correct: false,
            literal_digits: false,
            keys: String::new(),
            edit: Preedit::default(),
            draft: String::new(),
            selection: 0..0,
            expected: String::new(),
            recording: false,
            last: None,
            result: Composition::default(),
            elapsed: Duration::ZERO,
            page: 0,
            focus_code: true,
            code_focused: false,
            move_to_end: false,
            move_draft: false,
            tab: Tab::Analysis,
            results: vec![],
            only_regressions: false,
            batch: None,
            pending_case: None,
            focused: true,
            #[cfg(windows)]
            settings: Default::default(),
            notice: String::new(),
            #[cfg(windows)]
            hotkey: None,
            #[cfg(windows)]
            target: None,
            #[cfg(windows)]
            send_since: None,
            #[cfg(windows)]
            trial: Default::default(),
        }
    }
    fn update_selection(&mut self, selection: Range<usize>) {
        if (self.edit.keys() != self.keys || self.edit.selection() != selection)
            && self.edit.sync(&self.keys, selection)
        {
            self.last = None;
        }
    }
    fn refresh(&mut self, force: bool) {
        if self.edit.keys() != self.keys {
            self.update_selection(self.keys.len()..self.keys.len());
        }
        if self.keys.is_empty() {
            self.expected.clear();
            self.recording = false;
            self.result = Composition::default();
            self.last = None;
            self.page = 0;
            return;
        }
        let before = &self.draft[..self.selection.start];
        let start = before.char_indices().rev().nth(127).map_or(0, |(i, _)| i);
        let context = &before[start..];
        if !force
            && self.last.as_ref().is_some_and(|q| {
                q.keys == self.keys && q.context == context && q.correct == self.correct
            })
        {
            return;
        }
        let session = if self.use_personal {
            &mut self.personal
        } else {
            &mut self.clean
        };
        if force {
            session.clear_cache();
        }
        let timer = Instant::now();
        self.result = session.compose_edit(&self.engine, &self.edit, context, self.correct);
        self.elapsed = timer.elapsed();
        self.page = 0;
        self.last = Some(Probe {
            keys: self.keys.clone(),
            context: context.into(),
            correct: self.correct,
        });
    }
    fn local_pick(&self) -> bool {
        self.edit.is_local() && !self.result.code.is_empty()
    }
    fn valid_selection(&self) -> bool {
        self.edit.can_target(&self.result)
    }
    fn pick(&mut self, index: usize) {
        if !self.valid_selection() {
            self.notice = "请在同一分句内选词，避免跨过已锁定的词".into();
            return;
        }
        if self.local_pick() {
            self.lock_choice(index);
        } else {
            self.insert(Some(index));
        }
    }
    fn lock_choice(&mut self, index: usize) {
        if !self.edit.lock(&self.result, index) {
            return;
        }
        self.resume_typing();
    }
    fn resume_typing(&mut self) {
        self.focus_code = true;
        self.move_to_end = true;
        self.last = None;
        self.update_selection(self.keys.len()..self.keys.len());
        self.refresh(false);
    }
    fn insert(&mut self, index: Option<usize>) {
        let text = if let Some(i) = index {
            if i >= self.result.items.len() {
                return;
            }
            self.result.text(i)
        } else {
            self.keys.clone()
        };
        if text.is_empty() {
            return;
        }
        if self.draft.chars().count() + text.chars().count()
            - self.draft[self.selection.clone()].chars().count()
            > 32767
        {
            self.notice = "编辑区已满，请先复制并移出部分文字".into();
            return;
        }
        if self.use_personal
            && let Some(i) = index.filter(|&n| n > 0)
        {
            self.personal
                .remember(&self.result.code, &self.result.items[i].text);
        }
        let end = self.selection.start + text.len();
        self.draft.replace_range(self.selection.clone(), &text);
        self.selection = end..end;
        self.move_draft = true;
        self.keys.clear();
        self.focus_code = true;
        self.refresh(false);
    }
    fn clear_draft(&mut self) {
        self.selection = 0..0;
        self.draft.clear();
        self.move_draft = true;
        self.refresh(false);
    }
    fn load_probe(&mut self, input: Probe, expected: String) {
        self.edit = Preedit::default();
        self.keys = input.keys;
        self.draft = input.context;
        self.selection = self.draft.len()..self.draft.len();
        self.move_draft = true;
        self.recording = !expected.is_empty();
        self.expected = expected;
        self.correct = input.correct;
        self.use_personal = false;
        self.focus_code = true;
        self.move_to_end = true;
        self.tab = Tab::Analysis;
        self.refresh(true);
    }
    fn save_case(&mut self) -> Result<()> {
        ensure!(!self.use_personal, "请先关闭个人偏好，以便独立复测");
        ensure!(self.batch.is_none(), "请等待复测完成");
        let input = self.last.clone().context("请先输入按键")?;
        // Saved cases replay raw input, independently of transient selections and locks.
        let outcome = if self.local_pick() || self.edit.locked().len() > 0 {
            let plain = Session::default().compose(
                &self.engine,
                &input.keys,
                &input.context,
                input.correct,
            );
            Outcome::read(&self.engine, &plain, &self.expected)
        } else {
            Outcome::read(&self.engine, &self.result, &self.expected)
        };
        self.store.save(Case {
            input,
            expected: self.expected.clone(),
            best: outcome.rank.is_some().then_some(outcome),
        })?;
        self.results.clear();
        Ok(())
    }
    fn finish_cases(&mut self, rows: Vec<Outcome>) {
        self.batch = None;
        if let Err(e) = self.store.record_results(&rows) {
            self.notice = format!("历史最佳未保存，{e}");
        }
        if rows.len() == self.store.cases.len() {
            self.results = rows;
        }
    }
    fn regressions(&self) -> usize {
        self.store
            .cases
            .iter()
            .zip(&self.results)
            .filter(|(case, result)| case.regressed(result))
            .count()
    }
    fn remove_case(&mut self, index: usize) -> Result<()> {
        ensure!(self.batch.is_none(), "请等待复测完成");
        self.store.remove(index)?;
        if !self.results.is_empty() {
            self.results.remove(index);
        }
        Ok(())
    }
    fn run_cases(&mut self, ui: &mut Ui<'_>) {
        if self.batch.is_some() || self.store.cases.is_empty() {
            return;
        }
        let engine = self.engine.clone();
        let cases = self.store.cases.clone();
        let wake = ui.waker();
        let (tx, rx) = mpsc::channel();
        self.batch = Some(rx);
        self.results.clear();
        std::thread::spawn(move || {
            let _ = tx.send(cases.iter().map(|c| c.run(&engine)).collect());
            wake.wake();
        });
    }
    fn update_words(&mut self, words: xhim_core::words::Dictionary) {
        self.personal.set_words(words);
        if self.use_personal {
            // Recompute once after the editor has restored its text selection.
            self.last = None;
        }
    }

    fn reload_words(&mut self) {
        match self.store.personal.refresh() {
            Ok(words) => self.update_words(words),
            Err(e) => self.notice = e.to_string(),
        }
    }
    fn reload(&mut self) -> Result<()> {
        ensure!(self.batch.is_none(), "请等待复测完成");
        self.engine = Arc::new(Engine::load(model_dir()?)?);
        #[cfg(windows)]
        self.trial.reload(self.engine.clone());
        self.results.clear();
        self.clean.clear_cache();
        self.personal.clear_cache();
        self.refresh(true);
        Ok(())
    }
    #[cfg(windows)]
    fn send(&mut self, ui: &mut Ui<'_>) {
        if self.target.is_none() {
            self.notice = "请先在目标窗口按 Ctrl + Alt + 空格唤出测试台".into();
            return;
        }
        if !self.keys.is_empty() {
            self.insert(Some(self.page * PAGE));
            if !self.keys.is_empty() {
                return;
            }
        }
        if !self.draft.is_empty() {
            self.send_since = Some(Instant::now());
            ui.request_repaint();
        }
    }
    #[cfg(windows)]
    fn finish_send(&mut self, ui: &mut Ui<'_>) {
        if let Some(t) = self.send_since {
            if windows::modifiers() && t.elapsed() < Duration::from_secs(2) {
                ui.request_repaint_after(Duration::from_millis(40));
                return;
            }
            self.send_since = None;
            if self
                .target
                .take()
                .is_some_and(|target| !windows::modifiers() && target.send(&self.draft))
            {
                self.clear_draft();
                ui.minimize_window();
            } else {
                self.notice = "未能完成回填，请核对目标窗口并手动复制".into();
            }
        }
    }
}
impl App for Workbench {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        #[cfg(windows)]
        {
            if ui.window() != Window::MAIN {
                self.settings.draw(ui);
                return;
            }
            windows::icon::main_window(ui);
            self.finish_send(ui);
        }
        #[cfg(windows)]
        let raw = self.code_focused && self.tab == Tab::Analysis;
        if ui.window_focused() && !self.focused && self.tab == Tab::Analysis && self.use_personal {
            self.reload_words();
        }
        self.focused = ui.window_focused();
        window::frame(ui, |ui| self.draw(ui));
        #[cfg(windows)]
        {
            let active = self.code_focused && self.tab == Tab::Analysis;
            if active || raw {
                windows::raw_input(ui, active);
            }
            if active != raw {
                ui.request_repaint();
            }
        }
    }
    fn update(&mut self, app: &mut AppControl<'_>) {
        if !app.windows().contains(&Window::MAIN) {
            app.quit();
            return;
        }
        if let Some(rx) = &self.batch {
            match rx.try_recv() {
                Ok(rows) => self.finish_cases(rows),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.batch = None;
                    self.notice = "复测中断，请重试".into();
                }
                _ => {}
            }
        }
        #[cfg(windows)]
        {
            self.settings.retain(app.windows());
            let rx = self
                .hotkey
                .get_or_insert_with(|| windows::listen(app.waker()));
            for target in rx.try_iter() {
                if let Some(target) = target {
                    if target.ours() {
                        app.minimize_window(Window::MAIN);
                    } else {
                        self.target = Some(target);
                        self.tab = Tab::Analysis;
                        self.focus_code = true;
                        app.show_window(Window::MAIN);
                        app.focus_window(Window::MAIN);
                    }
                } else {
                    self.notice = "Ctrl + Alt + 空格已被占用，仍可独立测试和复制".into();
                }
            }
        }
    }
}

fn main() -> Result<()> {
    let options = window::options(TITLE, (1040, 634));
    let load = || -> Result<Workbench> {
        Ok(Workbench::new(
            Arc::new(Engine::load(model_dir()?)?),
            Store::load(xhim_core::words::user_dir()?)?,
        ))
    };
    match load() {
        Ok(app) => cpui::run(options, app)?,
        Err(e) => {
            struct Failure(String);
            impl App for Failure {
                fn ui(&mut self, ui: &mut Ui<'_>) {
                    #[cfg(windows)]
                    windows::icon::main_window(ui);
                    window::frame(ui, |ui| {
                        window::title_bar(ui, TITLE, |ui| {
                            ui.spacer();
                        });
                        ui.column().fill().p(28).gap(16).children(|ui| {
                            ui.heading("无法启动测试台");
                            ui.text(&self.0).w_fill().selectable();
                            if ui.button("关闭").clicked() {
                                ui.close_window();
                            }
                        });
                    });
                }
            }
            cpui::run(
                window::options(TITLE, (550, 240)),
                Failure(format!("{e:#}")),
            )?;
        }
    }
    Ok(())
}
