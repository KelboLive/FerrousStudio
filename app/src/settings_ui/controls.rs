// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

/// A compact text action (a link that is a button): the Ghost button's ink and hover at the compact
/// height, for a row with room for words but not for another surface.
pub(crate) fn link_button(ui: &mut egui::Ui, label: &str, tip: Option<&str>) -> bool {
    button(
        ui,
        label,
        Btn::Ghost,
        true,
        theme::control_height_compact(),
        tip,
    )
}

/// The fixed width [`segmented`] allocates for `labels`: every segment is
/// `max(label widths) + 2 x padding`, so the control never changes width as the selection moves.
pub(crate) fn segmented_width(
    ui: &egui::Ui,
    labels: &[&str],
    font: &egui::FontId,
    padding: f32,
) -> f32 {
    let widest = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), theme::text())
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    (widest + 2.0 * padding) * labels.len() as f32
}

/// The one segmented control: equal-width segments (fixed width), 28 pt row height where the caller
/// asks for it, a 6 pt container with 4 pt inner segment corners, the selected segment in
/// `selected_fill()` plus the 2 pt rail, hover filling an inactive segment and lifting its label to
/// `TEXT` without moving anything, and disabled segments at 40 % with no hover.
///
/// Settings' `Landscape · Vertical · Both`, the canvas header's copy, the Sources dock's
/// `Landscape | Vertical` and the title bar's `Simple | Advanced` are the same component, so they
/// cannot drift apart. Arrow keys move the selection while the control has focus (a disabled
/// segment is skipped), and Enter/Space applies the selected one.
///
/// `detail` is appended to the accessible name (`Output mode: Vertical, 1 session`).
/// Returns the segment the user picked, if any.
#[allow(clippy::too_many_arguments)]
pub(crate) fn segmented(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    detail: Option<&str>,
    labels: &[&str],
    selected: usize,
    enabled: &[bool],
    tips: &[Option<&str>],
    font: egui::FontId,
    height: f32,
) -> Option<usize> {
    debug_assert_eq!(labels.len(), enabled.len());
    // Equal segments: the widest label plus the 16 pt inset on both sides. This is the whole
    // control's width, fixed wherever the selection is, so nothing moves when it changes.
    let segment_w = segmented_width(ui, labels, &font, theme::SPACE_L) / labels.len().max(1) as f32;
    let size = egui::vec2(segment_w * labels.len() as f32, height);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let resp = ui.interact(rect, ui.make_persistent_id(id_salt), egui::Sense::click());
    let radius = theme::radius_control();
    let inner = (radius - 2.0).max(0.0);
    let (outer, inner) = (radius as u8, inner as u8);
    // 6 pt on the container's outer corners, 4 pt where a segment meets another segment.
    let corners = |index: usize| egui::CornerRadius {
        nw: if index == 0 { outer } else { inner },
        sw: if index == 0 { outer } else { inner },
        ne: if index + 1 == labels.len() {
            outer
        } else {
            inner
        },
        se: if index + 1 == labels.len() {
            outer
        } else {
            inner
        },
    };
    let index_at = |x: f32| -> Option<usize> {
        let at = ((x - rect.left()) / segment_w).floor();
        (0.0..labels.len() as f32)
            .contains(&at)
            .then_some(at as usize)
    };
    let segment = |index: usize| {
        egui::Rect::from_min_size(
            egui::pos2(rect.left() + segment_w * index as f32, rect.top()),
            egui::vec2(segment_w, rect.height()),
        )
    };
    let hovered = ui
        .ctx()
        .pointer_latest_pos()
        .filter(|_| resp.hovered())
        .and_then(|pos| index_at(pos.x));
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::control_fill());
    p.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(1.0, theme::line_soft()),
        egui::StrokeKind::Inside,
    );
    for (index, label) in labels.iter().enumerate() {
        let seg = segment(index);
        let on = index == selected;
        let hovered_here = hovered == Some(index) && enabled[index] && !on;
        if on {
            p.rect_filled(seg, corners(index), theme::selected_fill());
            // The fill alone is not the language: selected always carries the rail.
            theme::selection_rail(
                p,
                seg,
                if index == 0 { radius } else { inner as f32 },
                theme::accent(),
            );
        } else if hovered_here {
            p.rect_filled(seg, corners(index), theme::hover_fill());
        }
        let ink = if on || hovered_here {
            theme::text()
        } else if enabled[index] {
            theme::muted()
        } else {
            theme::disabled(theme::muted())
        };
        let baseline = theme::ink_baseline_in(ui, seg, &font);
        p.text(
            egui::pos2(seg.center().x, baseline),
            egui::Align2::CENTER_BOTTOM,
            *label,
            font.clone(),
            ink,
        );
    }
    if resp.has_focus() {
        ui.painter()
            .rect_stroke(rect, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    // A segment the user cannot pick says why; a live one only speaks when there is something to
    // say (its sizes/session count, or nothing).
    let tip = hovered.and_then(|index| tips.get(index).copied().flatten());
    if let Some(tip) = tip {
        let _ = resp.clone().on_hover_text(tip);
    }
    if hovered.is_some_and(|index| enabled[index]) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            enabled.iter().any(|on| *on),
            true,
            format!(
                "{name}: {}{}",
                labels.get(selected).copied().unwrap_or_default(),
                detail.unwrap_or_default()
            ),
        )
    });
    let clicked = resp
        .interact_pointer_pos()
        .filter(|_| resp.clicked())
        .and_then(|pos| index_at(pos.x))
        .filter(|index| enabled[*index]);
    if clicked.is_some() {
        return clicked;
    }
    if resp.has_focus() && !ui.ctx().egui_wants_keyboard_input() {
        // Enter/Space applies the selection the arrows moved to.
        let activate =
            ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
        if activate && enabled.get(selected).copied().unwrap_or(false) {
            return Some(selected);
        }
        // Keyboard: Left/Right move to the previous/next enabled segment, wrapping once.
        let left = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft));
        let right = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight));
        let step = match (left, right) {
            (true, false) => -1i32,
            (false, true) => 1,
            _ => 0,
        };
        if step != 0 {
            let n = labels.len() as i32;
            for k in 1..=n {
                let at = (selected as i32 + step * k).rem_euclid(n) as usize;
                if enabled[at] {
                    return Some(at);
                }
            }
        }
    }
    None
}

pub(super) fn res_picker(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    w: &mut u32,
    h: &mut u32,
    presets: &[(u32, u32)],
) {
    ui.horizontal(|ui| {
        ui.add(DragValue::new(w).range(16..=7680))
            .accessible_name(format!("{name} width"));
        ui.label("×");
        ui.add(DragValue::new(h).range(16..=4320))
            .accessible_name(format!("{name} height"));
        ComboBox::from_id_salt(id)
            .selected_text("Presets")
            .show_ui(ui, |ui| {
                for &(pw, ph) in presets {
                    if ui
                        .selectable_label(*w == pw && *h == ph, format!("{pw}×{ph}"))
                        .clicked()
                    {
                        *w = pw;
                        *h = ph;
                    }
                }
            })
            .response
            .accessible_name(format!("{name} preset"));
    });
}

pub(super) fn device_picker(
    ui: &mut egui::Ui,
    id: &str,
    name: &str,
    value: &mut Option<String>,
    devices: &[String],
) {
    let text = value.clone().unwrap_or_else(|| "Default".into());
    ComboBox::from_id_salt(id)
        .selected_text(text)
        .width(340.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, "Default");
            for d in devices {
                ui.selectable_value(value, Some(d.clone()), d);
            }
        })
        .response
        .accessible_name(name);
}
