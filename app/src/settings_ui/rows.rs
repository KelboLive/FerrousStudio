//! What a settings page is made of: a card of rows, each with its name and what it does at the left
//! and its control at the right.

use super::*;
use crate::icons::{self, Icon};
use crate::kit;
use egui::{pos2, vec2, Rect, Sense, Ui};

/// A card of settings.
pub(super) fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    kit::card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        // The rows bring their own air.
        ui.add_space(-6.0);
        add(ui);
        ui.add_space(-6.0);
    });
    ui.add_space(theme::row_gap());
}

/// The name of a group of settings, over its card.
pub(super) fn title(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(
            RichText::new(text)
                .font(theme::font_display(theme::TYPE_BODY))
                .color(theme::text()),
        );
    });
    ui.add_space(theme::SPACE_XS);
}

/// One setting. The control is laid out from the right edge (its last part first); with no room
/// beside the name it goes under it. `path` is the setting's place in the profile, so a search can
/// scroll to it.
pub(super) fn row(
    ui: &mut Ui,
    path: &str,
    name: &str,
    what: &str,
    focus: Option<&str>,
    control: impl FnOnce(&mut Ui),
) -> egui::Response {
    row_with(ui, None, path, name, what, theme::muted(), focus, control)
}

/// [`row`] with a picture before the name and the ink of its second line.
#[allow(clippy::too_many_arguments)]
pub(super) fn row_with(
    ui: &mut Ui,
    look: Option<(Icon, egui::Color32)>,
    path: &str,
    name: &str,
    what: &str,
    ink: egui::Color32,
    focus: Option<&str>,
    control: impl FnOnce(&mut Ui),
) -> egui::Response {
    let w = ui.available_width();
    let lead = if look.is_some() { 40.0 } else { 0.0 };
    let stacked = w < 460.0;
    let id = ui.scope_id().with(("row", path, name));
    let top = ui.cursor().min;
    // As tall as it was last time: the words may wrap, and how much depends on the control.
    let known: Option<f32> = ui.data(|d| d.get_temp(id));
    let h = known.unwrap_or(if what.is_empty() { 50.0 } else { 58.0 });
    let whole = Rect::from_min_size(top, vec2(w, h));
    let words = |ui: &Ui, room: f32| {
        let p = ui.painter();
        let n = p.layout(
            name.to_owned(),
            theme::font_display(theme::TYPE_BODY),
            theme::text(),
            room,
        );
        let w = (!what.is_empty()).then(|| {
            p.layout(
                what.to_owned(),
                theme::font_ui(theme::TYPE_SECONDARY),
                ink,
                room,
            )
        });
        (n, w)
    };
    let place = |ui: &mut Ui, rect: Rect, layout| {
        let mut end = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(id)
                .max_rect(rect)
                .layout(layout),
        );
        end.spacing_mut().item_spacing = vec2(10.0, 6.0);
        end
    };
    let (need, middle);
    if stacked {
        let (n, d) = words(ui, w - lead);
        let text_h = n.size().y + d.as_ref().map_or(0.0, |d| d.size().y + 2.0);
        middle = top.y + 10.0 + text_h / 2.0;
        paint_words(ui, pos2(top.x + lead, middle), text_h, n, d);
        let rect = Rect::from_min_size(pos2(top.x, top.y + 16.0 + text_h), vec2(w, kit::FIELD_H));
        let mut end = place(ui, rect, egui::Layout::left_to_right(egui::Align::Center));
        control(&mut end);
        need = 16.0 + text_h + end.min_rect().height().max(0.0) + 10.0;
    } else {
        let mut end = place(ui, whole, egui::Layout::right_to_left(egui::Align::Center));
        control(&mut end);
        let used = end.min_rect().width();
        let room = (w - lead - used - 20.0).max(90.0);
        let (n, d) = words(ui, room);
        let text_h = n.size().y + d.as_ref().map_or(0.0, |d| d.size().y + 2.0);
        need = (text_h + 20.0)
            .max(end.min_rect().height().min(kit::FIELD_H + 4.0) + 14.0)
            .max(48.0);
        middle = whole.center().y;
        paint_words(ui, pos2(top.x + lead, middle), text_h, n, d);
    }
    if let Some((icon, hue)) = look {
        let tile = Rect::from_center_size(pos2(top.x + 14.0, middle), vec2(28.0, 28.0));
        icons::tile(ui.painter(), tile, icon, hue);
    }
    if (need - h).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, need));
        ui.ctx().request_repaint();
    }
    if ui.min_rect().height() > 6.0 {
        ui.painter().hline(
            whole.x_range(),
            top.y,
            egui::Stroke::new(1.0, theme::line_soft()),
        );
    }
    let (_, resp) = ui.allocate_exact_size(vec2(w, if stacked { need } else { h }), Sense::hover());
    focus_mark(ui, resp, path, focus)
}

fn paint_words(
    ui: &Ui,
    at: egui::Pos2,
    h: f32,
    name: Arc<egui::Galley>,
    what: Option<Arc<egui::Galley>>,
) {
    let top = at.y - h / 2.0;
    let after = top + name.size().y + 2.0;
    ui.painter().galley(pos2(at.x, top), name, theme::text());
    if let Some(what) = what {
        ui.painter().galley(pos2(at.x, after), what, theme::muted());
    }
}

/// Something that is on or off. Clicking its name works too.
pub(super) fn flag(
    ui: &mut Ui,
    path: &str,
    name: &str,
    what: &str,
    focus: Option<&str>,
    on: &mut bool,
) -> egui::Response {
    let mut changed = false;
    let r = row(ui, path, name, what, focus, |ui| {
        changed = kit::toggle(ui, on, name).changed();
    });
    let words = r.rect.with_max_x(r.rect.right() - 60.0);
    let mut hit = ui
        .interact(
            words,
            ui.scope_id().with(("flag", path, name)),
            Sense::CLICK,
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if hit.clicked() {
        *on = !*on;
        changed = true;
    }
    if changed {
        hit.mark_changed();
    }
    crate::widgets::tip(hit, name)
}

/// A drop-down `width` wide for a row's control.
pub(super) fn pick(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    chosen: &str,
    width: f32,
    add: impl FnOnce(&mut Ui),
) -> egui::Response {
    let w = width.min(ui.available_width());
    ui.allocate_ui_with_layout(
        vec2(w, kit::FIELD_H),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(w);
            kit::dropdown(ui, id, chosen, add)
        },
    )
    .inner
    .accessible_name(name)
}

/// A text field `width` wide for a row's control.
pub(super) fn text(
    ui: &mut Ui,
    name: &str,
    value: &mut String,
    hint: &str,
    width: f32,
    secret: bool,
) -> egui::Response {
    let w = width.min(ui.available_width());
    ui.allocate_ui_with_layout(
        vec2(w, kit::FIELD_H),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(w);
            kit::field(
                ui,
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .password(secret),
            )
        },
    )
    .inner
    .accessible_name(name)
}

/// A whole number for a row's control.
pub(super) fn number<N: egui::emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    unit: &str,
) -> egui::Response {
    ui.allocate_ui_with_layout(
        vec2(110.0, kit::FIELD_H),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(110.0);
            kit::number(ui, value, range, unit)
        },
    )
    .inner
    .accessible_name(name)
}

/// Width by height, `0` being the canvas's own.
pub(super) fn size(ui: &mut Ui, name: &str, w: &mut u32, h: &mut u32, max: (u32, u32), least: u32) {
    let rtl = ui.layout().prefer_right_to_left();
    let both: [(&mut u32, u32, &str); 2] = [(w, max.0, "width"), (h, max.1, "height")];
    let mut both: Vec<_> = both.into_iter().collect();
    if rtl {
        both.reverse();
    }
    for (i, (v, most, side)) in both.into_iter().enumerate() {
        if i == 1 {
            ui.label(RichText::new("\u{d7}").color(theme::muted()));
        }
        number(ui, &format!("{name} {side}"), v, least..=most, "");
    }
}

/// One of a few, side by side.
pub(super) fn segments(
    ui: &mut Ui,
    id: &str,
    name: &str,
    labels: &[&str],
    chosen: usize,
) -> Option<usize> {
    segmented(
        ui,
        id,
        name,
        None,
        labels,
        chosen,
        &vec![true; labels.len()],
        &vec![None; labels.len()],
        theme::font_ui(theme::TYPE_SECONDARY),
        34.0,
    )
}

/// The six audio tracks as numbered buttons; at least one stays on.
pub(crate) fn tracks(ui: &mut Ui, mask: &mut u32) {
    let order: Vec<u32> = if ui.layout().prefer_right_to_left() {
        (0..6).rev().collect()
    } else {
        (0..6).collect()
    };
    ui.spacing_mut().item_spacing.x = 6.0;
    for t in order {
        let on = *mask & (1 << t) != 0;
        let (r, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
        let p = ui.painter();
        let (fill, ink) = if on {
            (theme::accent(), theme::on_accent())
        } else {
            (
                if resp.hovered() {
                    theme::hover_fill()
                } else {
                    theme::well()
                },
                theme::muted(),
            )
        };
        p.rect_filled(r, theme::radius_control(), fill);
        if resp.has_focus() {
            p.rect_stroke(
                r.expand(2.0),
                theme::radius_control(),
                theme::focus_ring(),
                egui::StrokeKind::Outside,
            );
        }
        let font = theme::font_display(theme::TYPE_BODY);
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            (t + 1).to_string(),
            font,
            ink,
        );
        let name = format!("Audio track {}", t + 1);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &name));
        if resp.on_hover_text(name.clone()).clicked() {
            *mask ^= 1 << t;
            if *mask == 0 {
                *mask = 1 << t;
            }
        }
    }
}

/// A place things go (a streaming service, another PC), as a card in a grid. Its switch turns it on
/// or off; anything else on it opens its settings. Returns whether it was opened.
#[allow(clippy::too_many_arguments)]
pub(super) fn place(
    ui: &mut Ui,
    size: egui::Vec2,
    look: (Icon, egui::Color32),
    name: &str,
    what: &str,
    foot: &str,
    on: Option<&mut bool>,
    open: bool,
) -> bool {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let radius = theme::radius_card();
    let off = on.as_ref().is_some_and(|on| !**on);
    let p = ui
        .painter()
        .with_clip_rect(r.expand(3.0).intersect(ui.clip_rect()));
    let fill = if resp.hovered() {
        theme::card_fill().lerp_to_gamma(egui::Color32::WHITE, 0.04)
    } else {
        theme::card_fill()
    };
    p.rect_filled(r, radius, fill);
    theme::raise(&p, r, radius);
    if open {
        p.rect_stroke(
            r,
            radius,
            egui::Stroke::new(2.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    } else if resp.has_focus() {
        p.rect_stroke(r, radius, theme::focus_ring(), egui::StrokeKind::Inside);
    }
    let hue = if off { theme::hue::grey() } else { look.1 };
    let tile = Rect::from_min_size(r.min + vec2(14.0, 14.0), vec2(36.0, 36.0));
    icons::tile(&p, tile, look.0, hue);
    let x = tile.right() + 11.0;
    let end = if on.is_some() {
        r.right() - 62.0
    } else {
        r.right() - 14.0
    };
    kit::one_line(
        &p,
        pos2(x, tile.center().y - 9.0),
        name,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        end - x,
    );
    kit::one_line(
        &p,
        pos2(x, tile.center().y + 10.0),
        if off { "Off" } else { what },
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
        end - x,
    );
    let y = r.bottom() - 19.0;
    let word = if open { "Close" } else { "Edit" };
    let e = p.text(
        pos2(r.right() - 14.0, y),
        egui::Align2::RIGHT_CENTER,
        word,
        theme::font_display(theme::TYPE_SECONDARY),
        theme::accent(),
    );
    kit::one_line(
        &p,
        pos2(r.left() + 14.0, y),
        foot,
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::text(),
        e.left() - r.left() - 22.0,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, open, format!("Edit {name}"))
    });
    if let Some(on) = on {
        let at = Rect::from_center_size(pos2(r.right() - 33.0, tile.center().y), vec2(38.0, 22.0));
        let mut sw = ui.new_child(egui::UiBuilder::new().max_rect(at));
        kit::toggle(&mut sw, on, &format!("{name} on"));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// The dashed place after the last card.
pub(super) fn add_place(ui: &mut Ui, size: egui::Vec2, text: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    kit::dashed(ui.painter(), r, resp.hovered() || resp.has_focus());
    let c = r.center();
    icons::paint(
        ui.painter(),
        Rect::from_center_size(c - vec2(0.0, 13.0), vec2(20.0, 20.0)),
        Icon::Plus,
        theme::accent(),
    );
    ui.painter().text(
        c + vec2(0.0, 13.0),
        egui::Align2::CENTER_CENTER,
        text,
        theme::font_ui(theme::TYPE_BODY),
        theme::text(),
    );
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// How wide each card of a grid is, and how many fit side by side.
pub(super) fn grid(width: f32, least: f32, gap: f32) -> (usize, f32) {
    let n = ((width + gap) / (least + gap)).floor().max(1.0);
    (n as usize, (width - gap * (n - 1.0)) / n)
}
