//! The controls a dock or a page of settings is built from: a card, a switch, a slider with its
//! value, a labelled field. One look, one size, one place.

use crate::icons::{self, Icon};
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, Ui, Vec2};

/// Height of a text field or a drop-down.
pub const FIELD_H: f32 = 36.0;

/// A group of things that belong together, standing on the dock.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::card_fill())
        .corner_radius(theme::radius_card() as u8)
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let r = add(ui);
            theme::raise(
                ui.painter(),
                ui.min_rect().expand2(vec2(14.0, 12.0)),
                theme::radius_card(),
            );
            r
        })
        .inner
}

/// A card's name with its icon, and whatever belongs at the other end.
pub fn heading(ui: &mut Ui, icon: Icon, hue: Color32, text: &str, right: impl FnOnce(&mut Ui)) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    icons::paint(
        ui.painter(),
        Rect::from_center_size(pos2(r.left() + 9.0, r.center().y), Vec2::splat(18.0)),
        icon,
        hue,
    );
    let mut end = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(r)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right(&mut end);
    let edge = if end.min_rect().width() > 1.0 {
        end.min_rect().left() - 8.0
    } else {
        r.right()
    };
    one_line(
        ui.painter(),
        pos2(r.left() + 27.0, r.center().y),
        text,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        edge - r.left() - 27.0,
    );
}

/// Text on one line from its left middle, cut with "…" at `width`. Returns where it ended.
pub fn one_line(
    p: &egui::Painter,
    at: egui::Pos2,
    text: &str,
    font: egui::FontId,
    ink: Color32,
    width: f32,
) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    let g = p.layout_job(job);
    let r = Align2::LEFT_CENTER.anchor_size(at, g.size());
    p.galley(r.min, g, ink);
    r
}

/// Small print that explains what is above it.
pub fn note(ui: &mut Ui, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font_ui(theme::TYPE_SECONDARY))
                .color(theme::muted()),
        )
        .wrap(),
    );
}

/// Something is wrong, in a card that says so without relying on its colour.
pub fn trouble(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::tint(theme::warn(), 0.16))
        .corner_radius(theme::radius_control() as u8)
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                icons::paint(ui.painter(), r, Icon::Warn, theme::warn());
                ui.add(egui::Label::new(text).wrap());
            });
        });
}

/// A field's name over it, with something about it at the other end.
pub fn label(ui: &mut Ui, text: &str, more: &str) -> egui::Response {
    ui.add_space(3.0);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
    let font = theme::font_ui(theme::TYPE_SECONDARY);
    let mut right = r.right() - 2.0;
    if !more.is_empty() {
        let at = pos2(right, r.center().y);
        let m = ui
            .painter()
            .text(at, Align2::RIGHT_CENTER, more, font.clone(), theme::text());
        right = m.left() - 8.0;
    }
    let at = pos2(r.left() + 2.0, r.center().y);
    one_line(ui.painter(), at, text, font, theme::muted(), right - at.x);
    crate::widgets::tip(resp, text)
}

/// Two controls side by side, or under each other when there is no room.
pub fn pair(ui: &mut Ui, a: impl FnOnce(&mut Ui), b: impl FnOnce(&mut Ui)) {
    if ui.available_width() < 250.0 {
        a(ui);
        b(ui);
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.columns(2, |c| {
            a(&mut c[0]);
            b(&mut c[1]);
        });
    });
}

fn field_look(ui: &mut Ui) {
    let edge = theme::card_fill().lerp_to_gamma(Color32::WHITE, 0.09);
    let r = theme::radius_control() as u8;
    ui.spacing_mut().interact_size.y = FIELD_H;
    ui.spacing_mut().button_padding = vec2(12.0, 6.0);
    let v = ui.visuals_mut();
    v.extreme_bg_color = theme::well();
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.open,
    ] {
        w.weak_bg_fill = theme::well();
        w.bg_stroke = Stroke::new(1.0, edge);
        w.corner_radius = r.into();
        w.expansion = 0.0;
    }
    v.widgets.hovered.bg_stroke.color = edge.lerp_to_gamma(Color32::WHITE, 0.16);
    v.widgets.active.weak_bg_fill = theme::well();
    v.widgets.active.expansion = 0.0;
}

/// A text field as wide as its column.
pub fn field(ui: &mut Ui, edit: egui::TextEdit<'_>) -> egui::Response {
    ui.scope(|ui| {
        field_look(ui);
        let w = ui.available_width();
        ui.add(edit.desired_width(w).margin(egui::Margin::symmetric(12, 9)))
    })
    .inner
}

/// A menu that holds something to fill in. An ordinary one closes at any click inside it, so its
/// text box could never be typed in; this one closes at a click outside, at Esc, or when what it
/// holds calls `ui.close()`. Works as a button and as an entry of another menu.
///
/// Never put a drop-down or a colour button in a menu: those are popups too, and egui keeps one open
/// at a time, so opening it closes the menu.
pub fn form_menu<'a>(ui: &mut Ui, label: impl egui::IntoAtoms<'a>, add: impl FnOnce(&mut Ui)) {
    use egui::containers::menu::{is_in_menu, MenuButton, MenuConfig, SubMenuButton};
    let config = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if is_in_menu(ui) {
        SubMenuButton::new(label).config(config).ui(ui, add);
    } else {
        MenuButton::new(label).config(config).ui(ui, add);
    }
}

/// Things in a menu that are not rows of it (checkboxes, choices, words), in line with the rows'
/// words.
pub fn menu_group<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, add)
        .inner
}

/// How lit something under the pointer is, 0 to 1: it fades in and out instead of snapping.
pub fn lit(ui: &Ui, resp: &egui::Response) -> f32 {
    let on = resp.hovered() && ui.is_enabled();
    ui.ctx()
        .animate_bool_with_time(resp.id.with("lit"), on, theme::fade_time())
}

/// Fades in what `ui` draws when `key` is not what it was, or when it comes back after not being
/// drawn. Not the first time: that is the window opening, which has its own fade.
pub fn fade_in(ui: &mut Ui, id: egui::Id, key: impl std::hash::Hash + std::fmt::Debug) {
    #[derive(Clone, Copy)]
    struct Shown {
        key: u64,
        since: f64,
        pass: u64,
    }
    let key = egui::Id::new(key).value();
    let (now, pass) = (ui.input(|i| i.time), ui.ctx().cumulative_pass_nr());
    let since = match ui.data(|d| d.get_temp::<Shown>(id)) {
        None => f64::NEG_INFINITY,
        Some(s) if s.key != key || s.pass + 1 < pass => now,
        Some(s) => s.since,
    };
    ui.data_mut(|d| d.insert_temp(id, Shown { key, since, pass }));
    let time = theme::fade_time();
    let t = if time > 0.0 {
        ((now - since) as f32 / time).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if t < 1.0 {
        // Never quite nothing: the page is there from the first frame, it only settles.
        ui.multiply_opacity(egui::lerp(0.25..=1.0, t));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(8));
    }
}

/// The height of a [`menu_switch`] or [`menu_choice`].
const MENU_ROW: f32 = 36.0;

/// The left part of a menu row that holds a setting: its icon and its name, where the rows that do
/// something have theirs. Returns the row and where a control may start.
fn menu_name(ui: &mut Ui, icon: Icon, name: &str, sense: Sense) -> (Rect, egui::Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), MENU_ROW), sense);
    let on = ui.is_enabled();
    let p = ui.painter();
    if on && sense.senses_click() {
        let fill = theme::hover_fill().gamma_multiply(lit(ui, &resp));
        p.rect_filled(r, theme::radius_control(), fill);
    }
    let tile = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), Vec2::splat(24.0));
    let hue = if on {
        icons::hue_of(icon)
    } else {
        theme::faint()
    };
    icons::wash_tile(p, tile, icon, hue);
    let ink = if on { theme::text() } else { theme::faint() };
    let from = pos2(tile.right() + 8.0, r.center().y);
    let font = theme::font_ui(theme::TYPE_BODY);
    one_line(p, from, name, font, ink, r.right() - from.x);
    (r, resp)
}

/// Something that is on or off, as a menu row. The whole row turns it.
pub fn menu_switch(ui: &mut Ui, icon: Icon, on: &mut bool, name: &str) -> egui::Response {
    let (r, mut resp) = menu_name(ui, icon, name, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let at = pos2(r.right() - 8.0 - 19.0, r.center().y);
    paint_switch(
        ui,
        Rect::from_center_size(at, vec2(38.0, 22.0)),
        &resp,
        *on,
        name,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A few choices as a menu row, the one in use lit.
pub fn menu_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    icon: Icon,
    name: &str,
    value: &mut T,
    choices: &[(T, &str)],
) -> egui::Response {
    let (r, resp) = menu_name(ui, icon, name, Sense::hover());
    let font = theme::font_ui(theme::TYPE_MICRO);
    let width = |ui: &Ui, text: &str| {
        let g = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font.clone(), theme::text());
        g.size().x + 22.0
    };
    let widths: Vec<f32> = choices.iter().map(|(_, t)| width(ui, t)).collect();
    let total: f32 = widths.iter().sum();
    let well = Rect::from_min_size(
        pos2(r.right() - 8.0 - total, r.center().y - 13.0),
        vec2(total, 26.0),
    );
    let radius = 7.0;
    ui.painter().rect_filled(well, radius, theme::well());
    let enabled = ui.is_enabled();
    let mut x = well.left();
    for ((v, text), w) in choices.iter().zip(widths) {
        let seg = Rect::from_min_size(pos2(x, well.top()), vec2(w, well.height()));
        x += w;
        let on = *value == *v;
        let hit = ui.interact(seg, resp.id.with(text), Sense::click());
        let fill = match (enabled, on, hit.hovered()) {
            (true, true, _) => Some(theme::accent().gamma_multiply(0.30)),
            (true, _, true) => Some(theme::hover_fill()),
            _ => None,
        };
        if let Some(fill) = fill {
            ui.painter()
                .rect_filled(seg.shrink(2.0), radius - 2.0, fill);
        }
        if hit.has_focus() {
            let ring = theme::focus_ring();
            ui.painter()
                .rect_stroke(seg, radius, ring, egui::StrokeKind::Inside);
        }
        let ink = match (enabled, on) {
            (true, true) => theme::text(),
            (true, _) => theme::muted(),
            _ => theme::faint(),
        };
        let at = seg.center();
        ui.painter()
            .text(at, egui::Align2::CENTER_CENTER, text, font.clone(), ink);
        hit.widget_info(|| {
            let said = format!("{name}: {text}");
            egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, on, said)
        });
        if hit
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            *value = *v;
        }
    }
    resp
}

/// Two things to choose between, side by side over the whole width: an icon, a name and what it
/// means. Returns the one that was clicked.
pub fn menu_cards(ui: &mut Ui, cards: [(Icon, &str, &str); 2], chosen: usize) -> Option<usize> {
    let gap = 6.0;
    let w = (ui.available_width() - gap) / 2.0;
    let mut hit = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, (icon, name, what)) in cards.into_iter().enumerate() {
            let on = i == chosen;
            let (r, resp) = ui.allocate_exact_size(vec2(w, 52.0), Sense::click());
            let radius = theme::radius_control();
            let p = ui.painter();
            let fill = if on {
                theme::selected_fill()
            } else {
                theme::control_fill().lerp_to_gamma(theme::hover_fill(), lit(ui, &resp))
            };
            p.rect_filled(r, radius, fill);
            if on || resp.has_focus() {
                let line = egui::Stroke::new(1.5, theme::accent());
                p.rect_stroke(r, radius, line, egui::StrokeKind::Inside);
            }
            let tile =
                Rect::from_center_size(pos2(r.left() + 25.0, r.center().y), Vec2::splat(28.0));
            icons::wash_tile(p, tile, icon, icons::hue_of(icon));
            let x = tile.right() + 9.0;
            let room = r.right() - x - 6.0;
            let y = r.center().y;
            let bold = theme::font_display(theme::TYPE_BODY);
            one_line(p, pos2(x, y - 9.0), name, bold, theme::text(), room);
            let small = theme::font_ui(theme::TYPE_MICRO);
            one_line(p, pos2(x, y + 9.0), what, small, theme::muted(), room);
            let said = format!("{name}: {what}");
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &said));
            if resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                hit = Some(i);
            }
        }
    });
    hit
}

/// A name to type and the button that uses it, in one row. True when it should be used: the button,
/// or Enter in the field. An empty name can't be.
pub fn name_row(ui: &mut Ui, name: &mut String, hint: &str, button: &str) -> bool {
    ui.horizontal(|ui| {
        let ready = !name.trim().is_empty();
        let words = egui::WidgetText::from(button).into_galley(
            ui,
            None,
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        let end = words.size().x + 24.0;
        let w = (ui.available_width() - end - ui.spacing().item_spacing.x).max(80.0);
        let typed = ui
            .allocate_ui(vec2(w, FIELD_H), |ui| {
                ui.set_width(w);
                field(ui, egui::TextEdit::singleline(name).hint_text(hint))
            })
            .inner;
        let enter = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        // Filled here: a menu draws its buttons as bare rows.
        let fill = if ready {
            theme::selected_fill()
        } else {
            theme::control_fill()
        };
        let b = egui::Button::new(button)
            .fill(fill)
            .min_size(vec2(end, FIELD_H));
        let clicked = ui.add_enabled(ready, b).clicked();
        ready && (clicked || enter)
    })
    .inner
}

/// A drop-down as wide as its column; `add` fills the list.
pub fn dropdown(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    chosen: &str,
    add: impl FnOnce(&mut Ui),
) -> egui::Response {
    ui.scope(|ui| {
        field_look(ui);
        let w = ui.available_width();
        egui::ComboBox::from_id_salt(id)
            .selected_text(chosen)
            .width(w)
            .truncate()
            .show_ui(ui, |ui| {
                ui.spacing_mut().interact_size.y = theme::control_height();
                add(ui);
            })
            .response
    })
    .inner
}

/// [`dropdown`] with a button after it that looks again. True when it was pressed.
pub fn dropdown_refresh(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    chosen: &str,
    add: impl FnOnce(&mut Ui),
) -> bool {
    ui.horizontal(|ui| {
        let w = ui.available_width() - FIELD_H - ui.spacing().item_spacing.x;
        ui.allocate_ui(vec2(w, FIELD_H), |ui| {
            ui.set_width(w);
            dropdown(ui, id, chosen, add);
        });
        icon_button(ui, Icon::Redo, "Look again").clicked()
    })
    .inner
}

/// A whole number in a field, with its unit.
pub fn number<N: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    unit: &str,
) -> egui::Response {
    ui.scope(|ui| {
        field_look(ui);
        let w = ui.available_width().min(170.0);
        let suffix = if unit.is_empty() {
            String::new()
        } else {
            format!(" {unit}")
        };
        ui.add_sized(
            [w, FIELD_H],
            egui::DragValue::new(value).range(range).suffix(suffix),
        )
    })
    .inner
}

/// Width by height, in pixels.
pub fn size(ui: &mut Ui, w: &mut u32, h: &mut u32, max: (u32, u32)) {
    pair(
        ui,
        |ui| {
            label(ui, "Width", "");
            number(ui, w, 16..=max.0, "px");
        },
        |ui| {
            label(ui, "Height", "");
            number(ui, h, 16..=max.1, "px");
        },
    );
}

/// A square button that is only an icon.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(FIELD_H), Sense::click());
    let fill = if resp.is_pointer_button_down_on() {
        theme::pressed_fill()
    } else {
        theme::control_fill().lerp_to_gamma(theme::hover_fill(), lit(ui, &resp))
    };
    let p = ui.painter();
    p.rect_filled(r, theme::radius_control(), fill);
    if resp.has_focus() {
        p.rect_stroke(
            r,
            theme::radius_control(),
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    // In the colour the icon has everywhere, but for the ones that only close or open something.
    let ink = match icon {
        _ if !ui.is_enabled() => theme::faint(),
        Icon::Close | Icon::Dots | Icon::CaretDown => theme::text(),
        _ => icons::hue_of(icon),
    };
    icons::paint(p, r.shrink(9.5), icon, ink);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp.on_hover_text(tip)
}

/// A button as wide as its words, on the control row's height.
pub fn button(ui: &mut Ui, icon: Option<Icon>, text: &str) -> egui::Response {
    let words = match icon {
        Some(i) => icons::entry(i, text),
        None => egui::IntoAtoms::into_atoms(text.to_owned()),
    };
    ui.add(egui::Button::new(words).min_size(vec2(0.0, FIELD_H)))
}

/// The one thing to do here: as wide as its column, its words in the middle.
pub fn primary(ui: &mut Ui, icon: Option<Icon>, text: &str) -> egui::Response {
    wide(ui, icon, text, theme::accent(), theme::on_accent())
}

/// [`primary`], quietly: for the choice next to it.
pub fn secondary(ui: &mut Ui, icon: Option<Icon>, text: &str) -> egui::Response {
    wide(ui, icon, text, theme::control_fill(), theme::text())
}

/// The choice that ends something.
pub fn danger(ui: &mut Ui, icon: Option<Icon>, text: &str) -> egui::Response {
    wide(ui, icon, text, theme::live(), theme::on(theme::live()))
}

fn wide(
    ui: &mut Ui,
    icon: Option<Icon>,
    text: &str,
    fill: Color32,
    ink: Color32,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::CTA_HEIGHT),
        Sense::click(),
    );
    let quiet = fill == theme::control_fill();
    let fill = if resp.is_pointer_button_down_on() {
        fill.lerp_to_gamma(Color32::BLACK, 0.12)
    } else {
        fill.lerp_to_gamma(Color32::WHITE, 0.10 * lit(ui, &resp))
    };
    let radius = theme::radius_control();
    let p = ui.painter();
    p.rect_filled(r, radius, fill);
    theme::raise(p, r, radius);
    if resp.has_focus() {
        p.rect_stroke(
            r.expand(2.0),
            radius + 2.0,
            theme::focus_ring(),
            egui::StrokeKind::Outside,
        );
    }
    let font = theme::font_display(theme::TYPE_BODY);
    // On a quiet button the icon is on its tile; on a filled one it is part of the words.
    let tile = icon.filter(|_| quiet);
    let words = match icon {
        Some(i) if tile.is_none() => format!("{}  {text}", i.glyph()),
        _ => text.to_owned(),
    };
    let lead = if tile.is_some() { 24.0 + 8.0 } else { 0.0 };
    let mut job = egui::text::LayoutJob::simple_singleline(words, font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 16.0 - lead);
    let g = p.layout_job(job);
    let left = r.center().x - (g.size().x + lead) / 2.0;
    if let Some(icon) = tile {
        let at = Rect::from_center_size(pos2(left + 12.0, r.center().y), Vec2::splat(24.0));
        icons::wash_tile(p, at, icon, icons::hue_of(icon));
    }
    p.galley(pos2(left + lead, r.center().y - g.size().y / 2.0), g, ink);
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    crate::widgets::tip(resp.on_hover_cursor(egui::CursorIcon::PointingHand), text)
}

/// Only the switch: a track and a knob.
pub fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let (r, mut resp) = ui.allocate_exact_size(vec2(38.0, 22.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    paint_switch(ui, r, &resp, *on, name);
    resp
}

fn paint_switch(ui: &Ui, r: Rect, resp: &egui::Response, on: bool, name: &str) {
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, name));
    let t = ui.ctx().animate_bool_responsive(resp.id.with("switch"), on);
    let p = ui.painter();
    let off =
        theme::card_fill().lerp_to_gamma(Color32::WHITE, if resp.hovered() { 0.22 } else { 0.14 });
    p.rect_filled(r, r.height() / 2.0, off.lerp_to_gamma(theme::accent(), t));
    if resp.has_focus() {
        p.rect_stroke(
            r.expand(2.0),
            r.height() / 2.0 + 2.0,
            theme::focus_ring(),
            egui::StrokeKind::Outside,
        );
    }
    let x = egui::lerp(
        (r.left() + r.height() / 2.0)..=(r.right() - r.height() / 2.0),
        t,
    );
    let c = pos2(x, r.center().y);
    p.circle_filled(
        c + vec2(0.0, 1.0),
        r.height() * 0.38,
        Color32::from_black_alpha(70),
    );
    p.circle_filled(
        c,
        r.height() * 0.38,
        Color32::from_gray(222).lerp_to_gamma(Color32::WHITE, t),
    );
}

/// Something that is on or off. On a line of its own its name is at the left and the switch at the
/// right edge; among other controls the switch comes first, then the name.
pub fn switch(ui: &mut Ui, on: &mut bool, name: impl Into<String>) -> egui::Response {
    let name: String = name.into();
    let font = theme::font_ui(theme::TYPE_BODY);
    let inline = ui.layout().is_horizontal();
    let track = vec2(38.0, 22.0);
    let g = ui
        .painter()
        .layout_no_wrap(name.clone(), font.clone(), theme::text());
    let (r, mut resp) = if inline {
        let gap = if name.is_empty() { 0.0 } else { 8.0 };
        let w = track.x + gap + g.size().x;
        ui.allocate_exact_size(vec2(w, theme::control_height_compact()), Sense::click())
    } else {
        // Long names wrap instead of being cut.
        let w = ui.available_width();
        let g = ui.painter().layout(
            name.clone(),
            font.clone(),
            theme::text(),
            w - track.x - 14.0,
        );
        ui.allocate_exact_size(vec2(w, (g.size().y + 14.0).max(34.0)), Sense::click())
    };
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let s = if inline {
        Rect::from_min_size(pos2(r.left(), r.center().y - track.y / 2.0), track)
    } else {
        Rect::from_min_size(
            pos2(r.right() - track.x, r.center().y - track.y / 2.0),
            track,
        )
    };
    paint_switch(ui, s, &resp, *on, &name);
    let ink = theme::text();
    if inline {
        let at = pos2(s.right() + 8.0, r.center().y - g.size().y / 2.0);
        ui.painter().galley(at, g, ink);
    } else {
        let g = ui
            .painter()
            .layout(name.clone(), font, ink, s.left() - r.left() - 14.0);
        let at = pos2(r.left() + 2.0, r.center().y - g.size().y / 2.0);
        ui.painter().galley(at, g, ink);
    }
    crate::widgets::tip(resp.on_hover_cursor(egui::CursorIcon::PointingHand), &name)
}

/// How a slider's value is written.
#[derive(Clone, Copy)]
pub struct Unit {
    /// Shown = stored × this.
    pub scale: f64,
    pub decimals: usize,
    pub suffix: &'static str,
}

impl Unit {
    /// Percent unit (stored x 100, no decimals).
    pub const PERCENT: Unit = Unit {
        scale: 100.0,
        decimals: 0,
        suffix: "%",
    };
    /// Decibel unit (one decimal).
    pub const DB: Unit = Unit {
        scale: 1.0,
        decimals: 1,
        suffix: " dB",
    };
    /// Degrees unit (no decimals).
    pub const DEGREES: Unit = Unit {
        scale: 1.0,
        decimals: 0,
        suffix: "\u{b0}",
    };
    /// Milliseconds unit (no decimals).
    pub const MS: Unit = Unit {
        scale: 1.0,
        decimals: 0,
        suffix: " ms",
    };
    /// Plain unit with the given decimals and no suffix.
    pub const fn plain(decimals: usize) -> Unit {
        Unit {
            scale: 1.0,
            decimals,
            suffix: "",
        }
    }
    /// Unit with the given suffix and no decimals.
    pub const fn of(suffix: &'static str) -> Unit {
        Unit {
            scale: 1.0,
            decimals: 0,
            suffix,
        }
    }
}

/// A named slider: the name and its value on one line (click the value to type one), the track
/// under them. Double-click the track for `reset`.
pub fn slider<N: egui::emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    unit: Unit,
    reset: Option<N>,
) -> egui::Response {
    slider_to(ui, name, value, range.clone(), range, unit, reset)
}

/// [`slider`] whose track covers only the `easy` part: a typed value can go anywhere in `range`.
pub fn slider_to<N: egui::emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    easy: std::ops::RangeInclusive<N>,
    unit: Unit,
    reset: Option<N>,
) -> egui::Response {
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    let easy = (easy.start().to_f64(), easy.end().to_f64());
    let before = value.to_f64();
    let mut now = before;
    let w = ui.available_width();
    let (head, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    let drawn = {
        let mut end = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(head)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        let v = end.visuals_mut();
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
        ] {
            w.weak_bg_fill = Color32::TRANSPARENT;
            w.bg_stroke = Stroke::NONE;
            w.expansion = 0.0;
        }
        end.spacing_mut().button_padding = vec2(2.0, 0.0);
        end.spacing_mut().interact_size = vec2(10.0, 18.0);
        let mut shown = now * unit.scale;
        let r = end.add(
            egui::DragValue::new(&mut shown)
                .range((lo * unit.scale)..=(hi * unit.scale))
                .speed((easy.1 - easy.0) * unit.scale / 300.0)
                .fixed_decimals(unit.decimals)
                .suffix(unit.suffix),
        );
        if r.changed() {
            now = shown / unit.scale;
        }
        r.rect
    };
    one_line(
        ui.painter(),
        pos2(head.left() + 2.0, head.center().y),
        name,
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
        drawn.left() - head.left() - 8.0,
    );
    let mut resp = track(ui, w, name, &mut now, easy, unit, reset.map(|v| v.to_f64()));
    if now != before {
        *value = N::from_f64(now);
        resp.mark_changed();
    }
    crate::widgets::tip(resp, name)
}

/// A slider in a row of settings: a short track, then the value (click it to type one).
/// `easy` is what the track covers; a typed value can go anywhere in `range`.
pub fn slider_inline<N: egui::emath::Numeric>(
    ui: &mut Ui,
    name: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    easy: std::ops::RangeInclusive<N>,
    unit: Unit,
) -> egui::Response {
    let before = value.to_f64();
    let mut now = before;
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    let v = &mut ui.visuals_mut().widgets;
    for w in [&mut v.inactive, &mut v.hovered, &mut v.active] {
        w.weak_bg_fill = Color32::TRANSPARENT;
        w.bg_stroke = Stroke::NONE;
    }
    let mut shown = now * unit.scale;
    let number = egui::DragValue::new(&mut shown)
        .range((lo * unit.scale)..=(hi * unit.scale))
        .speed((easy.end().to_f64() - easy.start().to_f64()) * unit.scale / 300.0)
        .fixed_decimals(unit.decimals)
        .suffix(unit.suffix);
    let mut r = ui.add_sized([86.0, 28.0], number).accessible_name(name);
    if r.changed() {
        now = shown / unit.scale;
    }
    let mut t = track(
        ui,
        170.0,
        name,
        &mut now,
        (easy.start().to_f64(), easy.end().to_f64()),
        unit,
        None,
    );
    if now != before {
        *value = N::from_f64(now.clamp(lo, hi));
        r.mark_changed();
        t.mark_changed();
    }
    r.union(t)
}

/// The track and grip every slider has. Changes `now`; the caller stores it.
fn track(
    ui: &mut Ui,
    width: f32,
    name: &str,
    now: &mut f64,
    (lo, hi): (f64, f64),
    unit: Unit,
    reset: Option<f64>,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(width, 18.0), Sense::click_and_drag());
    let ends = (r.left() + 7.0, r.right() - 7.0);
    let span = (hi - lo).max(f64::EPSILON);
    let before = *now;
    if let Some(p) = resp
        .interact_pointer_pos()
        .filter(|_| resp.is_pointer_button_down_on())
    {
        let t = f64::from(((p.x - ends.0) / (ends.1 - ends.0)).clamp(0.0, 1.0));
        // To the value's own last digit, so a drag lands on round numbers.
        let grain = 10f64.powi(-(unit.decimals as i32)) / unit.scale;
        *now = ((lo + t * span) / grain).round() * grain;
    }
    if resp.has_focus() {
        let step = span / 100.0;
        ui.input(|i| {
            *now += step * f64::from(i.num_presses(egui::Key::ArrowRight) as i32);
            *now -= step * f64::from(i.num_presses(egui::Key::ArrowLeft) as i32);
        });
    }
    if let Some(v) = reset.filter(|_| resp.double_clicked()) {
        *now = v;
    }
    if *now != before {
        *now = now.clamp(lo, hi);
    }
    let x = egui::lerp(ends.0..=ends.1, ((*now - lo) / span).clamp(0.0, 1.0) as f32);
    let p = ui.painter();
    let line = Rect::from_center_size(r.center(), vec2(r.width(), 5.0));
    p.rect_filled(line, 2.5, theme::well());
    p.rect_filled(line.with_max_x(x), 2.5, theme::accent());
    let grip = Rect::from_center_size(pos2(x, r.center().y), vec2(13.0, 16.0));
    p.rect_filled(
        grip.translate(vec2(0.0, 1.0)),
        4.5,
        Color32::from_black_alpha(80),
    );
    let lit = resp.hovered() || resp.dragged();
    p.rect_filled(grip, 4.5, Color32::from_gray(if lit { 255 } else { 228 }));
    if resp.has_focus() {
        p.rect_stroke(
            grip.expand(2.0),
            6.0,
            theme::focus_ring(),
            egui::StrokeKind::Outside,
        );
    }
    let shown = *now * unit.scale;
    resp.widget_info(|| egui::WidgetInfo::slider(true, shown, name));
    resp
}

/// A level as a bar: how full, in a colour.
pub fn meter(p: &egui::Painter, rect: Rect, frac: f32, ink: Color32) {
    let r = rect.height() / 2.0;
    p.rect_filled(rect, r, theme::well());
    let w = rect.width() * frac.clamp(0.0, 1.0);
    if w > 0.5 {
        p.rect_filled(
            Rect::from_min_size(rect.min, vec2(w.max(rect.height()), rect.height())),
            r,
            ink,
        );
    }
}

/// A dashed outline: a place where something can be added.
pub fn dashed(p: &egui::Painter, rect: Rect, lit: bool) {
    let radius = theme::radius_card();
    if lit {
        p.rect_filled(rect, radius, theme::card_fill());
    }
    let r = rect.shrink(1.0);
    let edge = Stroke::new(1.2, theme::faint().gamma_multiply(0.7));
    let mut path: Vec<egui::Pos2> = Vec::new();
    for (c, from) in [
        (r.right_top() + vec2(-radius, radius), -90.0_f32),
        (r.right_bottom() - Vec2::splat(radius), 0.0),
        (r.left_bottom() + vec2(radius, -radius), 90.0),
        (r.left_top() + Vec2::splat(radius), 180.0),
    ] {
        path.extend((0..=6).map(|i| {
            let a = (from + 15.0 * i as f32).to_radians();
            c + radius * vec2(a.cos(), a.sin())
        }));
    }
    path.push(path[0]);
    p.extend(egui::Shape::dashed_line(&path, edge, 5.0, 4.0));
}

/// The middle of an empty dock: what it is for, and the one thing to do about it.
pub fn empty(
    ui: &mut Ui,
    icon: Icon,
    hue: Color32,
    title: &str,
    text: &str,
    act: Option<&str>,
) -> bool {
    let mut hit = false;
    let h = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width().min(320.0));
        ui.add_space((h * 0.5 - 100.0).clamp(8.0, 260.0));
        icons::tile_ui(ui, 52.0, icon, hue);
        ui.add_space(theme::row_gap());
        ui.add(
            egui::Label::new(RichText::new(title).font(theme::font_display(theme::TYPE_DIALOG)))
                .wrap(),
        );
        note(ui, text);
        if let Some(act) = act {
            ui.add_space(theme::row_gap());
            hit = primary(ui, None, act).clicked();
        }
    });
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(at: egui::Pos2) -> Vec<egui::RawInput> {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        [
            vec![egui::Event::PointerMoved(at)],
            vec![button(true)],
            vec![button(false)],
            vec![],
        ]
        .into_iter()
        .map(|events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 700.0))),
            events,
            ..Default::default()
        })
        .collect()
    }

    /// The text box of a menu, and of a menu in a menu, takes a click and then typing. A click
    /// outside puts the menu away.
    #[test]
    fn a_menu_with_a_text_box_can_be_typed_in() {
        for nested in [false, true] {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx);
            let mut name = String::new();
            let mut spots = (Rect::NOTHING, Rect::NOTHING, None);
            let mut frame = |input: egui::RawInput| {
                spots.2 = None;
                let mut out = ctx.run_ui(input, |ui| {
                    let inner = |ui: &mut Ui| {
                        ui.set_width(300.0);
                        name_row(ui, &mut name, "Name", "Save");
                        spots.2 = Some(ui.min_rect());
                    };
                    let r = ui.scope(|ui| {
                        if nested {
                            ui.menu_button("Menu", |ui| {
                                let r = ui.scope(|ui| form_menu(ui, "More", inner)).response;
                                spots.1 = r.rect;
                            });
                        } else {
                            form_menu(ui, "Menu", inner);
                        }
                    });
                    spots.0 = r.response.rect;
                });
                out.textures_delta.clear();
                spots
            };
            let mut at = frame(egui::RawInput::default());
            for input in click(at.0.center()) {
                at = frame(input);
            }
            if nested {
                for input in click(at.1.center()) {
                    at = frame(input);
                }
            }
            let form = at.2.expect("the menu is open");
            for input in click(form.left_center() + vec2(60.0, 0.0)) {
                at = frame(input);
            }
            assert!(
                at.2.is_some(),
                "nested {nested}: a click in the box closed it"
            );
            at = frame(egui::RawInput {
                events: vec![egui::Event::Text("Mine".into())],
                ..Default::default()
            });
            assert!(at.2.is_some());
            for input in click(pos2(900.0, 650.0)) {
                at = frame(input);
            }
            assert!(
                at.2.is_none(),
                "nested {nested}: a click outside leaves it open"
            );
            assert_eq!(name, "Mine");
        }
    }

    /// One-line text sits in the middle of its box, whatever makes the box tall.
    #[test]
    fn text_sits_in_the_middle_of_its_box() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        for typed in ["", "Hello"] {
            let mut boxes = Vec::new();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut text = typed.to_owned();
                boxes.push(
                    ui.add(egui::TextEdit::singleline(&mut text).hint_text("Hint"))
                        .rect,
                );
            });
            out.textures_delta.clear();
            let want = if typed.is_empty() { "Hint" } else { typed };
            let at = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == want => {
                    Some(t.pos.y + t.galley.rect.center().y)
                }
                _ => None,
            });
            let at = at.expect("the text is drawn");
            let mid = boxes[0].center().y;
            assert!(
                (at - mid).abs() < 1.5,
                "{want}: at {at}, the box is centred on {mid}"
            );
        }
    }

    #[test]
    fn every_control_draws_narrow_and_wide_and_leaves_values_alone() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        let (mut on, mut v, mut n, mut t) = (true, 0.25f32, 30u32, String::from("x"));
        for w in [70.0, 240.0, 900.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w, 700.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                card(ui, |ui| {
                    heading(ui, Icon::Chart, theme::accent(), "Heading", |ui| {
                        toggle(ui, &mut on, "on");
                    });
                    switch(
                        ui,
                        &mut on,
                        "A switch with quite a long name that has to wrap",
                    );
                    ui.horizontal(|ui| switch(ui, &mut on, "Inline"));
                    slider(ui, "Opacity", &mut v, 0.0..=1.0, Unit::PERCENT, Some(1.0));
                    label(ui, "Device", "2");
                    dropdown(ui, "d", "Something", |_| {});
                    field(ui, egui::TextEdit::singleline(&mut t));
                    number(ui, &mut n, 1..=60, "fps");
                    trouble(ui, "It broke");
                });
                empty(
                    ui,
                    Icon::Phone,
                    theme::accent(),
                    "Nothing",
                    "Yet",
                    Some("Start"),
                );
            });
            out.textures_delta.clear();
        }
        assert_eq!((on, v, n, t.as_str()), (true, 0.25, 30, "x"));
    }
}
