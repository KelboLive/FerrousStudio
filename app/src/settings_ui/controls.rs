//! Settings UI controls and widgets.
//!
//! This module handles settings ui controls and widgets.

// Moved verbatim from settings_ui.rs (APP-SPLIT-PLAN-2, commit 1).
use super::*;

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
            let (icon, words) = lead_icon(label);
            let text = ui
                .painter()
                .layout_no_wrap(words.to_owned(), font.clone(), theme::text())
                .size()
                .x;
            match icon {
                Some(_) if words.is_empty() => LEAD.0,
                Some(_) => LEAD.0 + LEAD.1 + text,
                None => text,
            }
        })
        .fold(0.0_f32, f32::max);
    (widest + 2.0 * padding) * labels.len() as f32
}

/// The icon a segment's label starts with, if it does, and the words after it.
fn lead_icon(label: &str) -> (Option<crate::icons::Icon>, &str) {
    use crate::icons::Icon as I;
    let first = label.chars().next();
    [I::Faders, I::Sliders, I::Display, I::Phone, I::Layers]
        .into_iter()
        .find(|i| Some(i.glyph()) == first)
        .map_or((None, label), |i| {
            (Some(i), label[i.glyph().len_utf8()..].trim_start())
        })
}

/// The side of a segment's icon tile, and the gap between it and the words.
const LEAD: (f32, f32) = (20.0, 6.0);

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
    p.rect_filled(rect, radius, theme::well());
    // The lit part slides to the choice in use.
    let slid = ui.ctx().animate_value_with_time(
        resp.id.with("slide"),
        selected as f32,
        theme::fade_time(),
    );
    let pill = segment(0).translate(egui::vec2(segment_w * slid, 0.0));
    let settled = slid == selected as f32;
    let round = if settled {
        corners(selected)
    } else {
        egui::CornerRadius::same(inner)
    };
    p.rect_filled(pill, round, theme::selected_fill());
    // The fill alone is not the language: selected always carries the rail.
    let rail = if settled && selected == 0 {
        radius
    } else {
        f32::from(inner)
    };
    theme::selection_rail(p, pill, rail, theme::accent());
    for (index, label) in labels.iter().enumerate() {
        let seg = segment(index);
        let on = index == selected;
        let hovered_here = hovered == Some(index) && enabled[index] && !on;
        if hovered_here {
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
        // An icon is on a tile in its own colour, as on buttons and in menus: full on the choice in
        // use, quieter on the others.
        let (icon, words) = lead_icon(label);
        let words = p.layout_no_wrap(words.to_owned(), font.clone(), ink);
        let gap = if words.size().x > 0.0 { LEAD.1 } else { 0.0 };
        let lead = if icon.is_some() { LEAD.0 + gap } else { 0.0 };
        let left = seg.center().x - (lead + words.size().x) / 2.0;
        if let Some(icon) = icon {
            let at = egui::pos2(left + LEAD.0 / 2.0, seg.center().y);
            let tile = egui::Rect::from_center_size(at, egui::Vec2::splat(LEAD.0));
            let hue = crate::icons::hue_of(icon);
            let hue = if !enabled[index] {
                ink
            } else if on || hovered_here {
                hue
            } else {
                hue.gamma_multiply(0.75)
            };
            crate::icons::wash_tile(p, tile, icon, hue);
        }
        let at = egui::pos2(left + lead, baseline - words.size().y);
        p.galley(at, words, ink);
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
                lead_icon(labels.get(selected).copied().unwrap_or_default()).1,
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
