//! Shared chrome for fixed-size settings windows.
use crate::{CRANE, palette};
use cpui::{IconName, Locale, Options, Ui};

const TITLE_HEIGHT: u32 = 48;
const BORDER: u32 = 1;

pub fn options(title: &'static str, (width, height): (u32, u32)) -> Options {
    Options::new(title)
        .size(width + BORDER * 2, height + TITLE_HEIGHT + BORDER * 2)
        .resizable(false)
        .decorations(false)
        .centered()
        .icon(CRANE.clone())
        .locale(Locale::zh_cn())
        .theme(palette::theme())
}

#[cfg(any(windows, test))]
pub(crate) struct Page {
    pub title: &'static str,
    pub content: Box<dyn cpui::App>,
}

#[cfg(any(windows, test))]
impl cpui::App for Page {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        frame(ui, |ui| {
            title_bar(ui, self.title, |ui| {
                ui.spacer();
            });
            self.content.ui(ui);
        });
    }
}

pub fn frame(ui: &mut Ui<'_>, content: impl FnOnce(&mut Ui<'_>)) {
    #[cfg(windows)]
    fixed_frame(ui);
    ui.column()
        .fill()
        .bg(palette::LINE)
        .p(BORDER)
        .children(|ui| {
            ui.column().fill().bg_surface().children(content);
        });
}

// CPUI disables resizing but leaves the native maximize command enabled.
// The runtime can recreate the window style when it changes visibility.
#[cfg(windows)]
fn fixed_frame(ui: &Ui<'_>) {
    use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{Foundation::HWND, Graphics::Dwm::*, UI::WindowsAndMessaging::*};

    let Ok(handle) = ui.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(raw) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(raw.hwnd.get() as _);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZEBOX.0 == 0 {
            return;
        }
        SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_MAXIMIZEBOX.0) as i32);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let corners = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
    }
}

pub fn title_bar(ui: &mut Ui<'_>, title: &str, tools: impl FnOnce(&mut Ui<'_>)) {
    let active = ui.window_focused();
    ui.row()
        .w_fill()
        .h(TITLE_HEIGHT - 1)
        .items_center()
        .pr(10)
        .gap(4)
        .children(|ui| {
            // The standard CPUI title-bar gesture also maximizes on double click.
            // Keep the drag gesture confined to the label and empty space.
            let (_, area) = ui
                .row()
                .fill()
                .items_center()
                .pl(20)
                .gap(9)
                .children_with_response(|ui| {
                    ui.image(&CRANE).size(23, 23);
                    ui.text(title)
                        .text_size(15)
                        .font_semibold()
                        .when(!active, |text| text.muted());
                    tools(ui);
                });
            if area.pressed() {
                ui.drag_window();
            }
            if area.secondary_clicked()
                && let Some((x, y)) = ui.pointer()
            {
                ui.show_window_menu(x, y);
            }
            if caption(ui, "最小化", IconName::Minus).clicked() {
                ui.minimize_window();
            }
            let mut close = ui.theme();
            close.muted = palette::RED.alpha(0.13);
            if ui.with_theme(close, |ui| {
                caption(ui, "关闭窗口", IconName::Close).clicked()
            }) {
                ui.request_close();
            }
        });
    ui.row().w_fill().h(1).bg(palette::LINE).children(|_| {});
}

fn caption(ui: &mut Ui<'_>, label: &'static str, icon: IconName) -> cpui::Response {
    ui.button(label)
        .ghost()
        .icon(icon)
        .icon_only()
        .tooltip(label)
        .response()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::panel::Panel;
    use cpui::{Context, Offscreen};
    use xhim_engine::input::Settings;

    #[test]
    fn caption_controls_and_drag_area_are_separate_at_every_scale() {
        for scale in [1., 1.25, 1.5, 2.] {
            let mut ctx = Context::new(palette::theme());
            let mut screen = Offscreen::new(472., 336., scale).unwrap();
            let mut window = Page {
                title: "行鹤设置",
                content: Box::new(Panel::from(Settings::default())),
            };
            for _ in 0..2 {
                ctx.frame(&mut screen, &mut window);
            }
            let tree = ctx.accessibility();
            let rect = |label: &str| {
                tree.nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(label))
                    .unwrap_or_else(|| panic!("missing {label}"))
                    .1
                    .bounds()
                    .unwrap()
            };
            let minimize = rect("最小化");
            let close = rect("关闭窗口");
            let save = rect("保存");
            assert!(minimize.x1 < close.x0 && close.x1 <= 472.);
            assert!(close.y1 < rect("每页候选数").y0 && save.y1 <= 336.);
            assert!(tree.nodes.iter().all(|(_, n)| n.label() != Some("最大化")));
            for (button, minimize) in [(minimize, true), (close, false)] {
                ctx.input.pointer = Some((
                    ((button.x0 + button.x1) / 2.) as f32,
                    ((button.y0 + button.y1) / 2.) as f32,
                ));
                ctx.input.pressed = true;
                ctx.input.down = true;
                assert!(!ctx.frame(&mut screen, &mut window).drag_window);
                ctx.input.down = false;
                ctx.input.released = true;
                let action = ctx.frame(&mut screen, &mut window);
                assert_eq!(action.minimize_window, minimize);
                assert_eq!(action.request_close, !minimize);
                assert!(!action.drag_window && action.window_maximized.is_none());
            }
            ctx.input.pointer = Some((170., 24.));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut screen, &mut window);
            ctx.input.pointer = Some((210., 40.));
            assert!(ctx.frame(&mut screen, &mut window).drag_window);
        }
    }
}
