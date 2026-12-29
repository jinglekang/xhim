//! Shared action column for the dictionary and replay lists.
use cpui::{IconName, Ui};

const WIDTH: i32 = 80;

pub enum Action {
    Open,
    Delete,
}

pub fn heading(ui: &mut Ui<'_>) {
    ui.row().w(WIDTH).px(8).children(|ui| {
        ui.text("操作").text_sm().muted();
    });
}

pub fn actions(
    ui: &mut Ui<'_>,
    open: &str,
    hint: &str,
    delete: &str,
    can_delete: bool,
) -> Option<Action> {
    ui.row().w(WIDTH).gap(8).items_center().children(|ui| {
        let open = ui.button(open).small().ghost().tooltip(hint).clicked();
        let mut theme = ui.theme();
        if can_delete {
            theme.foreground = theme.danger;
            theme.muted = theme.surface.mix(theme.danger, 0.10);
        }
        let delete = ui.with_theme(theme, |ui| {
            ui.button(delete)
                .icon(IconName::Trash)
                .icon_only()
                .tooltip(delete)
                .small()
                .ghost()
                .disabled(!can_delete)
                .clicked()
        });
        if open {
            Some(Action::Open)
        } else if delete {
            Some(Action::Delete)
        } else {
            None
        }
    })
}
