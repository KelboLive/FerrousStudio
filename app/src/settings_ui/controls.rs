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
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), theme::text())
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    (widest + 2.0 * padding) * labels.len() as f32
}

/// How many bytes of `label` are an icon at its start, and that icon's colour.
fn lead_icon(label: &str) -> (usize, Option<egui::Color32>) {
    use crate::icons::{hue_of, Icon};
    let first = label.chars().next();
    [Icon::Faders, Icon::Sliders]
        .into_iter()
        .find(|i| Some(i.glyph()) == first)
        .map_or((0, None), |i| (i.glyph().len_utf8(), Some(hue_of(i))))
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
    p.rect_filled(rect, radius, theme::well());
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
        // An icon a label starts with has its own colour, as it does on buttons and in menus: full
        // on the choice in use, quieter on the others.
        let (lead, hue) = lead_icon(label);
        let hue = hue.map(|c| match () {
            _ if !enabled[index] => ink,
            _ if on || hovered_here => c,
            _ => c.gamma_multiply(0.75),
        });
        let mut job = egui::text::LayoutJob::default();
        for (text, colour) in [(&label[..lead], hue.unwrap_or(ink)), (&label[lead..], ink)] {
            let format = egui::TextFormat::simple(font.clone(), colour);
            job.append(text, 0.0, format);
        }
        let words = p.layout_job(job);
        let at = egui::Align2::CENTER_BOTTOM
            .anchor_size(egui::pos2(seg.center().x, baseline), words.size());
        p.galley(at.min, words, ink);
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
