//! The Scene Transitions dock: how one scene becomes the next, how long it takes, and Studio Mode.

use super::*;
use crate::kit;

impl FerrousApp {
    pub(super) fn transitions_dock(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .id_salt("transitions")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                transition_tiles(ui, &mut self.scenes.transition.kind);
                ui.add_space(theme::SPACE_XS);
                let transition = &mut self.scenes.transition;
                if !matches!(transition.kind, TransitionKind::Cut) {
                    let r = kit::slider_to(
                        ui,
                        "Duration",
                        &mut transition.duration_ms,
                        0..=10_000,
                        0..=2000,
                        kit::Unit::of(" ms"),
                        Some(300),
                    );
                    // A drag lands on round numbers; typing takes any.
                    if r.changed() && r.is_pointer_button_down_on() {
                        transition.duration_ms = (transition.duration_ms + 25) / 50 * 50;
                    }
                }
                transition_options(ui, &mut transition.kind);
                let size = Vec2::new(
                    ui.available_width(),
                    theme::control_height() + theme::SPACE_XS,
                );
                more_transitions(ui, &mut transition.kind, size);
                let label = if self.studio_mode {
                    "Exit Studio Mode"
                } else {
                    "Studio Mode"
                };
                if secondary_action(
                    ui,
                    Lead::Icon(Icon::Studio, theme::hue::blue()),
                    label,
                    self.studio_mode,
                    true,
                    size,
                )
                .on_hover_text("Line up the next scene before it goes live.")
                .clicked()
                {
                    self.toggle_studio_mode();
                }
            });
    }
}

/// The icon and colour a transition has wherever it is shown.
pub(super) fn transition_look(kind: &TransitionKind) -> (Icon, Color32) {
    use theme::hue;
    match kind {
        TransitionKind::Cut => (Icon::Cut, hue::pink()),
        TransitionKind::Fade => (Icon::Fade, hue::violet()),
        TransitionKind::FadeToColor { .. } => (Icon::Color, hue::pink()),
        TransitionKind::Swipe { .. } => (Icon::Swipe, hue::blue()),
        TransitionKind::Slide { .. } => (Icon::Slide, hue::cyan()),
        TransitionKind::Stinger { .. } => (Icon::Media, hue::amber()),
        TransitionKind::Matte { .. } => (Icon::Layers, hue::teal()),
        TransitionKind::Luma { .. } => (Icon::Wipe, hue::green()),
    }
}

/// The transitions that have a tile of their own; the rest are under "More transitions".
fn everyday(kind: &TransitionKind) -> bool {
    matches!(
        kind,
        TransitionKind::Cut
            | TransitionKind::Fade
            | TransitionKind::Slide { .. }
            | TransitionKind::Stinger { .. }
    )
}

/// The row that opens the less common transitions. While one of them is in use it carries that one's
/// name and icon, so the dock always says what will happen.
fn more_transitions(ui: &mut egui::Ui, kind: &mut TransitionKind, size: Vec2) {
    let on = !everyday(kind);
    let (icon, hue) = if on {
        transition_look(kind)
    } else {
        (Icon::Grid, theme::hue::green())
    };
    let label = if on {
        kind.label()
    } else if size.x < 190.0 {
        "More"
    } else {
        "More transitions"
    };
    let caret = Icon::CaretDown.glyph().to_string();
    let row = secondary_action_with(ui, Lead::Icon(icon, hue), label, &caret, on, true, size);
    egui::Popup::menu(&row).show(|ui| {
        ui.set_min_width(190.0);
        for k in TransitionKind::all().into_iter().filter(|k| !everyday(k)) {
            let same = std::mem::discriminant(&k) == std::mem::discriminant(kind);
            let text = menu_text(transition_look(&k).0, k.label());
            if ui.selectable_label(same, text).clicked() {
                if !same {
                    *kind = k;
                }
                ui.close();
            }
        }
    });
}

/// The everyday transitions as tiles, two or three across.
fn transition_tiles(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    let tiles: Vec<TransitionKind> = TransitionKind::all().into_iter().filter(everyday).collect();
    let gap = ui.spacing().item_spacing.x;
    let columns = if ui.available_width() >= 300.0 { 4 } else { 2 };
    let w = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
    for row in tiles.chunks(columns) {
        ui.horizontal(|ui| {
            for k in row {
                let ((icon, hue), name) = (transition_look(k), k.label());
                let on = std::mem::discriminant(k) == std::mem::discriminant(kind);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 62.0), Sense::click());
                let radius = theme::radius_control();
                let p = ui.painter();
                let fill = if resp.is_pointer_button_down_on() {
                    theme::pressed_fill()
                } else if resp.hovered() {
                    theme::hover_fill()
                } else if on {
                    theme::selected_fill()
                } else {
                    theme::control_fill()
                };
                p.rect_filled(rect, radius, fill);
                theme::raise(p, rect, radius);
                if on {
                    p.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(2.0, theme::accent()),
                        StrokeKind::Inside,
                    );
                }
                icons::wash_tile(
                    p,
                    Rect::from_center_size(rect.center() - Vec2::new(0.0, 9.0), Vec2::splat(28.0)),
                    icon,
                    hue,
                );
                p.text(
                    rect.center() + Vec2::new(0.0, 17.0),
                    Align2::CENTER_CENTER,
                    name,
                    if on {
                        theme::font_display(theme::TYPE_MICRO)
                    } else {
                        theme::font_ui(theme::TYPE_MICRO)
                    },
                    theme::text(),
                );
                if resp.has_focus() {
                    p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
                }
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name)
                });
                if resp.clicked() && !on {
                    *kind = k.clone();
                }
            }
        });
    }
}
