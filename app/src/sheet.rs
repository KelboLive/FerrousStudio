//! The pieces the big dialogs share: the setup sheets with Eric at the top, tiles to pick from, and
//! the plain window every small dialog sits in.

use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Sense, Ui, Vec2};

use crate::eric::{Eric, Mood, Prefs};
use crate::icons::{self, Icon};
use crate::{kit, theme};

/// What every dialog stands on.
pub fn frame(ctx: &egui::Context, margin: f32) -> egui::Frame {
    egui::Frame::window(&ctx.global_style())
        .fill(theme::panel())
        .corner_radius(theme::radius_panel() as u8)
        .inner_margin(margin as i8)
}

/// A dialog over the whole window, as large as asked or as fits.
pub fn modal<R>(ctx: &egui::Context, id: &str, want: Vec2, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = want.min(ctx.content_rect().size() - Vec2::splat(24.0));
    let margin = 20.0;
    egui::Modal::new(egui::Id::new(id))
        .frame(frame(ctx, margin))
        .show(ctx, |ui| {
            ui.set_min_size(size - Vec2::splat(margin * 2.0));
            ui.set_max_size(size - Vec2::splat(margin * 2.0));
            add(ui)
        })
        .inner
}

/// A window that floats over the app: its name, a cross to close it, and what it holds.
pub fn window(
    ctx: &egui::Context,
    id: impl std::hash::Hash + std::fmt::Debug,
    title: &str,
    size: Vec2,
    open: &mut bool,
    add: impl FnOnce(&mut Ui),
) {
    let screen = ctx.content_rect();
    let size = size.min(screen.size() - Vec2::splat(24.0));
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .title_bar(false)
        .frame(frame(ctx, theme::SPACE_L))
        .default_pos(screen.center() - size / 2.0)
        .default_size(size)
        .min_width(size.x.min(320.0))
        .max_height(screen.height() - 24.0)
        .collapsible(false)
        .show(ctx, |ui| {
            if title_row(ui, title) {
                *open = false;
            }
            ui.add_space(theme::row_gap());
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(screen.height() - 130.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 7.0;
                    add(ui);
                });
        });
}

/// A dialog's name with the cross at the right. True when the cross was clicked.
pub fn title_row(ui: &mut Ui, title: &str) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), kit::FIELD_H), Sense::hover());
    let x = Rect::from_min_size(
        pos2(r.right() - kit::FIELD_H, r.top()),
        Vec2::splat(kit::FIELD_H),
    );
    kit::one_line(
        ui.painter(),
        pos2(r.left(), r.center().y),
        title,
        theme::font_display(theme::TYPE_DIALOG),
        theme::text(),
        r.width() - kit::FIELD_H - 8.0,
    );
    let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(x));
    kit::icon_button(&mut slot, Icon::Close, "Close").clicked()
}

/// A centred confirm dialog: the sheet frame, a title row (with a cross when
/// `closable`), and the caller's body. Returns true when the cross was clicked,
/// which the caller treats as a cancel. The footer is the caller's, laid out
/// right-to-left with [`act`] — the same shape as the pre-flight dialog.
pub fn confirm(
    ctx: &egui::Context,
    id: impl std::hash::Hash + std::fmt::Debug,
    title: &str,
    width: f32,
    closable: bool,
    add: impl FnOnce(&mut Ui),
) -> bool {
    let mut dismissed = false;
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .title_bar(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(frame(ctx, theme::SPACE_L))
        .show(ctx, |ui| {
            ui.set_width(width);
            if closable {
                dismissed = title_row(ui, title);
            } else {
                ui.label(
                    RichText::new(title)
                        .font(theme::font_display(theme::TYPE_DIALOG))
                        .color(theme::text()),
                );
            }
            ui.spacing_mut().item_spacing.y = theme::SPACE_S;
            add(ui);
        });
    dismissed
}

/// A button of a set width: the filled one goes on, the quiet ones do not.
pub fn act(ui: &mut Ui, text: &str, main: bool, enabled: bool) -> bool {
    let font = theme::font_display(theme::TYPE_BODY);
    let g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, theme::text());
    let w = (g.size().x + 36.0).max(if main { 120.0 } else { 84.0 });
    let top = egui::Layout::top_down(egui::Align::Min);
    ui.allocate_ui_with_layout(vec2(w, theme::CTA_HEIGHT), top, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            if main {
                kit::primary(ui, None, text).clicked()
            } else {
                kit::secondary(ui, None, text).clicked()
            }
        })
        .inner
    })
    .inner
}

/// What stands at the top of a setup sheet.
pub struct Head<'a> {
    pub step: usize,
    pub of: usize,
    pub title: &'a str,
    pub sub: &'a str,
    pub mood: Mood,
    pub prefs: Prefs,
}

/// One page of a guided setup: how far along, Eric with the title, the page, and its buttons.
/// `foot` lays its buttons out from the right.
pub fn guide<R>(
    ctx: &egui::Context,
    id: &str,
    eric: &mut Eric,
    head: Head<'_>,
    body: impl FnOnce(&mut Ui),
    foot: impl FnOnce(&mut Ui) -> R,
) -> R {
    modal(ctx, id, vec2(620.0, 700.0), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
        let w = ui.available_width();
        let (bar, _) = ui.allocate_exact_size(vec2(w, 5.0), Sense::hover());
        let each = (w - 7.0 * (head.of as f32 - 1.0)) / head.of as f32;
        for i in 0..head.of {
            let at = Rect::from_min_size(
                pos2(bar.left() + i as f32 * (each + 7.0), bar.top()),
                vec2(each, 5.0),
            );
            let ink = if i <= head.step {
                theme::accent()
            } else {
                theme::control_fill()
            };
            ui.painter().rect_filled(at, 2.5, ink);
        }
        ui.add_space(12.0);
        let (top, _) = ui.allocate_exact_size(vec2(w, 88.0), Sense::hover());
        let face = Rect::from_min_size(top.min, Vec2::splat(88.0));
        eric.show(ui, face, head.prefs, head.mood, None, None);
        let (x, room) = (face.right() + 14.0, w - 102.0);
        kit::one_line(
            ui.painter(),
            pos2(x, top.center().y - 14.0),
            head.title,
            theme::font_display(theme::TYPE_FIGURE),
            theme::text(),
            room,
        );
        kit::one_line(
            ui.painter(),
            pos2(x, top.center().y + 15.0),
            head.sub,
            theme::font_ui(theme::TYPE_BODY),
            theme::muted(),
            room,
        );
        ui.add_space(8.0);
        let h = ui.available_height() - 56.0;
        egui::ScrollArea::vertical()
            .id_salt((id, head.step))
            .auto_shrink([false, false])
            .max_height(h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
                body(ui);
            });
        ui.add_space(theme::row_gap());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Max), foot)
            .inner
    })
}

/// How a tile to pick from looks.
pub struct Tile<'a> {
    pub icon: Icon,
    pub hue: Color32,
    pub title: &'a str,
    pub text: &'a str,
    /// A short word in green after the title.
    pub badge: Option<&'a str>,
}

fn tile_back(ui: &Ui, r: Rect, resp: &egui::Response, on: bool) {
    let enabled = ui.is_enabled();
    let radius = theme::radius_card();
    let p = ui.painter();
    let fill = if on {
        theme::selected_fill()
    } else {
        let _ = enabled;
        theme::card_fill().lerp_to_gamma(theme::hover_fill(), kit::lit(ui, resp))
    };
    p.rect_filled(r, radius, fill);
    theme::raise(p, r, radius);
    if on {
        p.rect_stroke(
            r,
            radius,
            egui::Stroke::new(2.0, theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        p.rect_stroke(
            r.expand(2.0),
            radius + 2.0,
            theme::focus_ring(),
            egui::StrokeKind::Outside,
        );
    }
}

/// A wide tile: its picture at the left, its name and what it is for beside it.
pub fn tile(ui: &mut Ui, size: Vec2, t: &Tile<'_>, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    tile_back(ui, r, &resp, on);
    let p = ui.painter();
    let side = (size.y - 24.0).min(42.0);
    let face = Rect::from_center_size(
        pos2(r.left() + 12.0 + side / 2.0, r.center().y),
        Vec2::splat(side),
    );
    icons::tile(p, face, t.icon, t.hue);
    let x = face.right() + 12.0;
    let room = r.right() - x - 10.0;
    let font = theme::font_display(theme::TYPE_BODY);
    kit::one_line(
        p,
        pos2(x, r.center().y - 9.5),
        t.title,
        font.clone(),
        theme::text(),
        room,
    );
    if let Some(word) = t.badge {
        let w = p
            .layout_no_wrap(t.title.to_owned(), font, theme::text())
            .size()
            .x;
        let g = p.layout_no_wrap(
            word.to_owned(),
            theme::font_display(theme::TYPE_MICRO),
            theme::ok(),
        );
        if w + g.size().x + 26.0 < room {
            let at = Rect::from_min_size(
                pos2(x + w + 9.0, r.center().y - 19.0),
                g.size() + vec2(12.0, 4.0),
            );
            p.rect_filled(at, 5.0, theme::tint(theme::ok(), 0.20));
            p.galley(at.min + vec2(6.0, 2.0), g, theme::ok());
        }
    }
    kit::one_line(
        p,
        pos2(x, r.center().y + 10.0),
        t.text,
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
        room,
    );
    named(ui, resp, t.title, on)
}

/// A tall tile with a tick when it is picked.
pub fn big_tile(ui: &mut Ui, size: Vec2, t: &Tile<'_>, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    tile_back(ui, r, &resp, on);
    let p = ui.painter();
    let face = Rect::from_min_size(r.min + Vec2::splat(14.0), Vec2::splat(40.0));
    icons::tile(p, face, t.icon, t.hue);
    if on {
        let c = Rect::from_center_size(pos2(r.right() - 24.0, r.top() + 24.0), Vec2::splat(20.0));
        p.circle_filled(c.center(), 10.0, theme::accent());
        icons::paint(p, c.shrink(4.5), Icon::Tick, theme::on_accent());
    }
    let room = r.width() - 28.0;
    kit::one_line(
        p,
        pos2(face.left(), r.bottom() - 37.0),
        t.title,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        room,
    );
    kit::one_line(
        p,
        pos2(face.left(), r.bottom() - 17.0),
        t.text,
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
        room,
    );
    named(ui, resp, t.title, on)
}

fn named(ui: &Ui, resp: egui::Response, name: &str, on: bool) -> egui::Response {
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, name));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// One finding in a card: what it is, what it means, and how it did.
pub fn fact(
    ui: &mut Ui,
    icon: Icon,
    hue: Color32,
    title: &str,
    text: &str,
    verdict: Option<(&str, Color32)>,
) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::hover());
    let p = ui.painter();
    let face = Rect::from_center_size(pos2(r.left() + 17.0, r.center().y), Vec2::splat(34.0));
    icons::tile(p, face, icon, hue);
    let mut right = r.right();
    if let Some((word, ink)) = verdict {
        let g = p.layout_no_wrap(word.to_owned(), theme::font_display(theme::TYPE_BODY), ink);
        right -= g.size().x;
        p.galley(pos2(right, r.center().y - g.size().y / 2.0), g, ink);
        right -= 12.0;
    }
    let (x, room) = (face.right() + 12.0, right - face.right() - 12.0);
    kit::one_line(
        p,
        pos2(x, r.center().y - 9.5),
        title,
        theme::font_display(theme::TYPE_BODY),
        theme::text(),
        room,
    );
    let shown = kit::one_line(
        p,
        pos2(x, r.center().y + 10.0),
        text,
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
        room,
    );
    let _ = shown;
}

/// A name at the left and its value at the right.
pub fn line(ui: &mut Ui, name: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.set_min_height(30.0);
        ui.label(RichText::new(name).color(theme::muted()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let v = RichText::new(value).font(theme::font_display(theme::TYPE_BODY));
            ui.add(egui::Label::new(v).truncate());
        });
    });
}

/// A small heading over a group of tiles or a card.
pub fn group(ui: &mut Ui, text: &str) {
    ui.add_space(theme::SPACE_XS);
    ui.label(
        RichText::new(text)
            .font(theme::font_display(theme::TYPE_BODY))
            .color(theme::muted()),
    );
}
