use super::*;

/// Choices in a source's right-click menu.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceAction {
    Properties,
    Filters,
    Rename,
    Duplicate,
    Remove,
    MoveUp,
    MoveDown,
    MoveTop,
    MoveBottom,
    ToggleVisible,
    ToggleVertical,
    ToggleLock,
    ToggleKeepRunning,
    ResetTransform,
    FitToScreen,
    StretchToScreen,
    CenterOnScreen,
    RotateCw,
    RotateCcw,
    ResetCrop,
}

/// A source's right-click menu (Sources list and canvas): the everyday
/// actions first, layout tools in submenus, and the destructive one last.
pub(crate) fn source_menu(ui: &mut egui::Ui, visible: bool, locked: bool, keep_running: bool, vertical: Option<bool>) -> Option<SourceAction> {
    let mut pick = None;
    ui.set_min_width(210.0);
    let mut item = |ui: &mut egui::Ui, label: &str, a: SourceAction| {
        if ui.button(label).clicked() {
            pick = Some(a);
            ui.close();
        }
    };
    item(ui, "⚙  Properties", SourceAction::Properties);
    item(ui, "🎚  Filters", SourceAction::Filters);
    ui.separator();
    item(ui, if visible { "🙈  Hide" } else { "👁  Show" }, SourceAction::ToggleVisible);
    if let Some(on) = vertical {
        item(ui, if on { "📱  Hide on vertical canvas" } else { "📱  Show on vertical canvas" }, SourceAction::ToggleVertical);
    }
    item(ui, if locked { "🔓  Unlock" } else { "🔒  Lock" }, SourceAction::ToggleLock);
    item(ui, "⧉  Duplicate", SourceAction::Duplicate);
    item(ui, "✏  Rename   F2", SourceAction::Rename);
    ui.separator();
    ui.menu_button("↔  Transform", |ui| {
        item(ui, "Fit to Screen", SourceAction::FitToScreen);
        item(ui, "Stretch to Screen", SourceAction::StretchToScreen);
        item(ui, "Center on Screen", SourceAction::CenterOnScreen);
        ui.separator();
        item(ui, "Rotate 90° Clockwise", SourceAction::RotateCw);
        item(ui, "Rotate 90° Counter-clockwise", SourceAction::RotateCcw);
        ui.separator();
        item(ui, "Remove Crop", SourceAction::ResetCrop);
        item(ui, "Reset Transform", SourceAction::ResetTransform);
    });
    ui.menu_button("☰  Order", |ui| {
        item(ui, "Bring to Front", SourceAction::MoveTop);
        item(ui, "Move Up", SourceAction::MoveUp);
        item(ui, "Move Down", SourceAction::MoveDown);
        item(ui, "Send to Back", SourceAction::MoveBottom);
    });
    ui.menu_button("More", |ui| {
        item(ui, if keep_running { "Allow to sleep when hidden" } else { "Keep running when hidden" }, SourceAction::ToggleKeepRunning);
    });
    ui.separator();
    if ui.button(RichText::new("🗑  Remove").color(theme::live())).clicked() {
        pick = Some(SourceAction::Remove);
        ui.close();
    }
    pick
}
