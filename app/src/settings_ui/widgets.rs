//! Settings UI widgets: reusable settings UI components.
//!
//! This file defines reusable widgets for the settings UI: form controls,
//! settings rows, and common UI patterns. Agents working on settings UI
//! components should read this first.
// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// One 1 px rule, the dialog's only separator style (under the tab strip, above the footer).
pub(super) fn rule(ui: &mut egui::Ui) {
    let width = ui.available_width();
    let (_, rect) = ui.allocate_space(egui::vec2(width, 1.0));
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, theme::line_soft()),
    );
}

/// Left-side footer text (the pending summary, a warning) painted on the same ink baseline as the
/// buttons it sits beside. The row height is the button height, so the footer cannot reflow.
pub(super) fn footer_text(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: egui::Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color);
    let width = galley.size().x;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, theme::control_height()),
        egui::Sense::hover(),
    );
    let baseline = theme::ink_baseline_in(ui, rect, &font);
    ui.painter().text(
        egui::pos2(rect.left(), baseline),
        egui::Align2::LEFT_BOTTOM,
        text,
        font,
        color,
    );
}

/// The three button roles. Primary is the one filled accent action (OK); secondary is Cancel's
/// outlined surface; ghost is every in-body text action (Revert all, Show all, Apply, Rebind).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Btn {
    Primary,
    Secondary,
    Ghost,
}

/// Paints a button and reports whether it was activated (mouse or Enter/Space). Disabled ink and
/// fill are 40 % of the enabled colour, not egui's 50 % wash.
pub(super) fn button(
    ui: &mut egui::Ui,
    label: &str,
    tone: Btn,
    enabled: bool,
    height: f32,
    tip: Option<&str>,
) -> bool {
    button_named(ui, label, None, tone, enabled, height, tip)
}

/// [`button`] with an accessible name that is not the visible label (`Rebind`
/// → "Rebind Start/Stop Recording").
pub(super) fn button_named(
    ui: &mut egui::Ui,
    label: &str,
    name: Option<&str>,
    tone: Btn,
    enabled: bool,
    height: f32,
    tip: Option<&str>,
) -> bool {
    button_icon_named(ui, None, label, name, tone, enabled, height, tip)
}

/// The one horizontal centring rule for every button in the dialog: the content group (icon, an
/// 8 pt gap, then the label) is centred in the button. A pure function so the test asserts the
/// rule itself, not pixels. Returns `(icon left, label left)`.
pub(super) fn button_content_x(
    rect: egui::Rect,
    icon: bool,
    text_w: f32,
    icon_w: f32,
    gap: f32,
) -> (Option<f32>, f32) {
    let group = text_w + if icon { icon_w + gap } else { 0.0 };
    let left = rect.center().x - group / 2.0;
    let label_x = if icon { left + icon_w + gap } else { left };
    (icon.then_some(left), label_x)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn button_icon_named(
    ui: &mut egui::Ui,
    icon: Option<crate::icons::Icon>,
    label: &str,
    name: Option<&str>,
    tone: Btn,
    enabled: bool,
    height: f32,
    tip: Option<&str>,
) -> bool {
    let font = theme::font_ui(theme::TYPE_BODY);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::text());
    let icon_w = if icon.is_some() { RAIL_ICON_W } else { 0.0 };
    let gap = if icon.is_some() { ICON_LABEL_GAP } else { 0.0 };
    let width = (galley.size().x + icon_w + gap + theme::SPACE_M * 2.0)
        .max(64.0)
        .min(ui.available_width().max(64.0));
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, height),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, name.unwrap_or(label))
    });

    let radius = egui::CornerRadius::same(theme::radius_control() as u8);
    let hovered = enabled && response.hovered();
    let down = enabled && response.is_pointer_button_down_on();
    // Hover is a 6 % fill lift, pressed 2 % below hover; accent is reserved for the primary
    // action and for focus. Disabled ink and fill keep 40 % alpha and never respond.
    let ink = if !enabled {
        // 40 % of the body ink: still readable against the 40 % fill, and plainly not live.
        theme::disabled(theme::text())
    } else {
        match tone {
            Btn::Primary => theme::on_accent(),
            Btn::Secondary | Btn::Ghost => theme::text(),
        }
    };
    match tone {
        Btn::Primary => {
            let fill = if !enabled {
                theme::disabled(theme::accent())
            } else if down {
                theme::accent().gamma_multiply(0.94)
            } else if hovered {
                theme::accent().lerp_to_gamma(egui::Color32::WHITE, 0.06)
            } else {
                theme::accent()
            };
            ui.painter().rect_filled(rect, radius, fill);
        }
        Btn::Secondary => {
            let fill = if !enabled {
                theme::disabled(theme::control_fill())
            } else if down {
                theme::pressed_fill()
            } else if hovered {
                theme::hover_fill()
            } else {
                theme::control_fill()
            };
            ui.painter().rect_filled(rect, radius, fill);
            ui.painter().rect_stroke(
                rect,
                radius,
                egui::Stroke::new(
                    1.0,
                    if enabled {
                        theme::line_soft()
                    } else {
                        theme::disabled(theme::line_soft())
                    },
                ),
                egui::StrokeKind::Inside,
            );
        }
        Btn::Ghost => {
            if hovered || down {
                ui.painter().rect_filled(
                    rect,
                    radius,
                    if down {
                        theme::pressed_fill()
                    } else {
                        theme::hover_fill()
                    },
                );
            }
        }
    }
    if enabled && response.has_focus() {
        ui.painter()
            .rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    // One alignment rule for every button: the icon + label group is horizontally centred, and
    // the label's *ink* is centred vertically (`ink_baseline_in`), not its widget box. Box
    // centring is what leaves 12 pt glyphs low in a 28 pt row.
    let (icon_left, label_x) = button_content_x(rect, icon.is_some(), galley.size().x, icon_w, gap);
    if let (Some(icon), Some(left)) = (icon, icon_left) {
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(left, rect.center().y - RAIL_ICON_W / 2.0),
            egui::vec2(RAIL_ICON_W, RAIL_ICON_W),
        );
        crate::icons::paint(ui.painter(), icon_rect, icon, ink);
    }
    let baseline = theme::ink_baseline_in(ui, rect, &font);
    ui.painter().text(
        egui::pos2(label_x, baseline),
        egui::Align2::LEFT_BOTTOM,
        label,
        font,
        ink,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let response = match tip {
        Some(tip) => response.on_hover_text(tip),
        None => response,
    };
    let activated = enabled
        && response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    enabled && (response.clicked() || activated)
}

/// The same button at an explicit rect, for a row that keeps its icon column free without letting
/// the button move the layout cursor (a row's revert arrow).
pub(super) fn icon_button_at(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    salt: impl std::hash::Hash + std::fmt::Debug,
    glyph: &str,
    tip: &str,
    enabled: bool,
) -> bool {
    let response = ui.interact(
        rect,
        ui.id().with(salt),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    paint_icon_button(ui, rect, response, glyph, tip, enabled)
}

pub(super) fn paint_icon_button(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    response: egui::Response,
    glyph: &str,
    tip: &str,
    enabled: bool,
) -> bool {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    let radius = egui::CornerRadius::same(theme::radius_control() as u8);
    if enabled && (response.hovered() || response.is_pointer_button_down_on()) {
        ui.painter().rect_filled(
            rect,
            radius,
            if response.is_pointer_button_down_on() {
                theme::pressed_fill()
            } else {
                theme::hover_fill()
            },
        );
    }
    if enabled && response.has_focus() {
        ui.painter()
            .rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    let ink = if enabled {
        theme::muted()
    } else {
        theme::disabled(theme::muted())
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        theme::font_ui(theme::TYPE_BODY),
        ink,
    );
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let response = if enabled {
        response.on_hover_text(tip)
    } else {
        response.on_disabled_hover_text(tip)
    };
    let activated = enabled
        && response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    enabled && (response.clicked() || activated)
}

/// Where [`focus_mark`] notes what it ringed, for tests.
#[cfg(test)]
pub(super) const RINGED: &str = "settings-ringed";

/// Rings a row for 1.5 s and scrolls it into view when a search result landed on it.
pub(super) fn focus_mark(
    ui: &mut egui::Ui,
    response: egui::Response,
    path: &str,
    focus: Option<&str>,
) -> egui::Response {
    if focus == Some(path) {
        #[cfg(test)]
        ui.data_mut(|d| d.insert_temp(egui::Id::new(RINGED), path.to_owned()));
        response.scroll_to_me(Some(egui::Align::Center));
        ui.painter().rect_stroke(
            response.rect.expand(theme::SPACE_XS),
            egui::CornerRadius::same(theme::radius_control() as u8),
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    response
}
