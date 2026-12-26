//! The right two thirds of the top bar: the search, what is live, and the window's buttons.

use super::*;
use crate::titlebar;

const SEARCH_W: f32 = 360.0;
const SEARCH_MIN: f32 = 150.0;
const SEARCH_H: f32 = 32.0;
const CAPSULE_H: f32 = 32.0;
const GAP: f32 = 16.0;
/// Room kept for the capsule in its short form, so the search never moves when a stream starts.
const CAPSULE_ROOM: f32 = 224.0;

/// Where the search goes in a bar from `left` (the last menu's end) to `right` (the first window
/// button): centred on the window at full width when it fits, else as wide as the gap allows, else
/// just its icon.
fn search_rect(bar: Rect, left: f32, right: f32) -> Rect {
    let (l, r) = (left + GAP, right - GAP - CAPSULE_ROOM);
    let c = bar.center();
    let x = if c.x - SEARCH_W / 2.0 >= l && c.x + SEARCH_W / 2.0 <= r {
        c.x - SEARCH_W / 2.0..=c.x + SEARCH_W / 2.0
    } else if r - l >= SEARCH_MIN {
        let w = (r - l).min(SEARCH_W);
        let mid = c.x.clamp(l + w / 2.0, r - w / 2.0);
        mid - w / 2.0..=mid + w / 2.0
    } else {
        l..=l + SEARCH_H
    };
    Rect::from_x_y_ranges(x, c.y - SEARCH_H / 2.0..=c.y + SEARCH_H / 2.0)
}

/// One part of the capsule.
struct Piece {
    icon: Icon,
    icon_ink: Color32,
    /// Said when there is room, and when there is not.
    long: String,
    short: &'static str,
    ink: Color32,
    fill: Option<Color32>,
    tip: &'static str,
    mic: bool,
}

/// What the capsule says now. Empty when nothing is going out.
fn pieces(
    live: Option<String>,
    reconnecting: bool,
    rec: Option<String>,
    mic: Option<bool>,
) -> Vec<Piece> {
    let mut all = Vec::new();
    // White on red as on Stop Streaming; amber is too bright for that.
    let dark = Color32::from_rgb(0x1c, 0x08, 0x06);
    if reconnecting {
        all.push(Piece {
            icon: Icon::Broadcast,
            icon_ink: dark,
            long: "RECONNECTING".into(),
            short: "WAIT",
            ink: dark,
            fill: Some(theme::warn()),
            tip: "The connection dropped. Ferrous Studio is reconnecting.",
            mic: false,
        });
    } else if let Some(t) = live {
        all.push(Piece {
            icon: Icon::Broadcast,
            icon_ink: Color32::WHITE,
            long: format!("LIVE  {t}"),
            short: "LIVE",
            ink: Color32::WHITE,
            fill: Some(theme::live()),
            tip: "You are live, for this long",
            mic: false,
        });
    }
    if let Some(t) = rec {
        all.push(Piece {
            icon: Icon::Record,
            icon_ink: theme::rec(),
            long: t,
            short: "REC",
            ink: theme::text(),
            fill: None,
            tip: "Recording, for this long",
            mic: false,
        });
    }
    if let (false, Some(muted)) = (all.is_empty(), mic) {
        let ink = if muted { theme::rec() } else { theme::ok() };
        all.push(Piece {
            icon: if muted { Icon::Muted } else { Icon::Mic },
            icon_ink: ink,
            long: if muted { "Muted" } else { "On" }.into(),
            short: if muted { "Muted" } else { "On" },
            ink: if muted { ink } else { theme::text() },
            fill: None,
            tip: if muted {
                "Nobody can hear your microphone. Click to turn it on."
            } else {
                "Your microphone is on. Click to mute it."
            },
            mic: true,
        });
    }
    all
}

/// Which form fits in `room`: `Some(long)`, or `None` when not even the short one does.
fn form(room: f32, long: f32, short: f32) -> Option<bool> {
    if long <= room {
        Some(true)
    } else if short <= room {
        Some(false)
    } else {
        None
    }
}

const PAD: f32 = 8.0;
const ICON: f32 = 20.0;
const ICON_GAP: f32 = 7.0;

/// Draws the capsule ending at `right`. Returns where it is and whether the microphone was clicked.
fn capsule(ui: &mut egui::Ui, all: &mut Vec<Piece>, right: f32, room: f32) -> (Option<Rect>, bool) {
    let font = theme::font_display(theme::TYPE_MICRO);
    let width = |ui: &egui::Ui, text: &str| {
        // As wide as its widest digits, so a running clock does not make the bar twitch.
        let steady: String = text
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        ui.painter()
            .layout_no_wrap(steady, font.clone(), theme::text())
            .size()
            .x
            .ceil()
            + PAD * 2.0
            + 2.0
            + ICON
            + ICON_GAP
    };
    let long = loop {
        if all.is_empty() {
            return (None, false);
        }
        let l: f32 = all.iter().map(|p| width(ui, &p.long)).sum();
        let s: f32 = all.iter().map(|p| width(ui, p.short)).sum();
        match form(room, l, s) {
            Some(long) => break long,
            // What is live matters more than the microphone.
            None => {
                all.pop();
            }
        }
    };
    let text = |p: &Piece| {
        if long {
            p.long.clone()
        } else {
            p.short.to_owned()
        }
    };
    let widths: Vec<f32> = all.iter().map(|p| width(ui, &text(p))).collect();
    let total: f32 = widths.iter().sum();
    let mid = ui.max_rect().center().y;
    let whole = Rect::from_min_size(
        egui::pos2(right - total, mid - CAPSULE_H / 2.0),
        Vec2::new(total, CAPSULE_H),
    );
    let round = theme::radius_control();
    ui.painter().rect_filled(whole, round, theme::well());
    let (mut x, mut hit) = (whole.left(), false);
    for (i, (p, w)) in all.iter().zip(&widths).enumerate() {
        let r = Rect::from_min_size(egui::pos2(x, whole.top()), Vec2::new(*w, CAPSULE_H));
        let sense = if p.mic {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(r, ui.id().with(("capsule", i, p.mic)), sense);
        let (first, last) = (i == 0, i + 1 == all.len());
        let corner = CornerRadius {
            nw: if first { round as u8 } else { 0 },
            sw: if first { round as u8 } else { 0 },
            ne: if last { round as u8 } else { 0 },
            se: if last { round as u8 } else { 0 },
        };
        let fill = p.fill.or((p.mic && resp.hovered()).then(theme::hover_fill));
        if let Some(fill) = fill {
            ui.painter().rect_filled(r, corner, fill);
        }
        if !first && all[i - 1].fill.is_none() {
            ui.painter().vline(
                r.left(),
                r.top() + 8.0..=r.bottom() - 8.0,
                Stroke::new(1.0, theme::border()),
            );
        }
        let icon = Rect::from_center_size(
            egui::pos2(r.left() + PAD + ICON / 2.0, r.center().y),
            Vec2::splat(ICON),
        );
        icons::wash_tile(ui.painter(), icon, p.icon, p.icon_ink);
        let said = text(p);
        ui.painter().text(
            egui::pos2(icon.right() + ICON_GAP, r.center().y),
            Align2::LEFT_CENTER,
            &said,
            font.clone(),
            p.ink,
        );
        if p.mic {
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.has_focus() {
                ui.painter()
                    .rect_stroke(r, corner, theme::focus_ring(), StrokeKind::Inside);
            }
            hit = resp.clicked();
            let name = format!("Microphone {said}");
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        } else {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &said));
        }
        resp.on_hover_text(p.tip);
        x += w;
    }
    ui.painter().rect_stroke(
        whole,
        round,
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    (Some(whole), hit)
}

/// The line across the top of the window while live, and its light falling on the bar.
fn glow(ui: &egui::Ui, bar: Rect, colour: Color32) {
    let p = ui.painter().with_clip_rect(bar);
    let mut mesh = egui::Mesh::default();
    let deep = bar.top() + 22.0;
    for (y, a) in [(bar.top(), 0.30), (deep, 0.0)] {
        for x in [bar.left(), bar.right()] {
            mesh.colored_vertex(egui::pos2(x, y), colour.gamma_multiply(a));
        }
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    p.add(mesh);
    let line = Rect::from_min_size(bar.min, Vec2::new(bar.width(), 3.0));
    p.rect_filled(line, 0.0, colour);
}

impl FerrousApp {
    /// Whether this app's bar stands in for the one Windows draws, kept in step with the setting.
    pub(super) fn sync_title_bar(&mut self, ctx: &egui::Context) {
        let want = self.settings.ui.one_bar;
        if want != self.one_bar_now {
            self.one_bar_now = want;
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(!want));
            if !want {
                titlebar::clear();
            }
        }
    }

    /// The live line, under everything else on the bar.
    pub(super) fn live_glow(&self, ui: &egui::Ui) {
        let s = self.engine.status().streaming;
        let bar = ui.max_rect().expand2(Vec2::new(theme::SPACE_M, 0.0));
        if s.active {
            glow(ui, bar, theme::live());
        } else if s.reconnecting {
            glow(ui, bar, theme::warn());
        }
    }

    /// Everything after the menus, which end at `menus`.
    pub(super) fn bar_right(&mut self, ui: &mut egui::Ui, inside: Rect, menus: f32) {
        let bar = inside.expand2(Vec2::new(theme::SPACE_M, 0.0));
        let buttons = self.one_bar_now.then(|| titlebar::buttons(ui, inside));
        let right = buttons.map_or(inside.right(), |b| b[0].left() - GAP);

        let at = search_rect(bar, menus, right);
        if search_box(ui, at).clicked() {
            self.palette.toggle();
        }

        let st = self.engine.status();
        let mic = self.engine.mixer().channel("mic");
        let mut all = pieces(
            st.streaming
                .active
                .then(|| fmt_duration(st.streaming.elapsed)),
            st.streaming.reconnecting && !st.streaming.active,
            st.recording
                .active
                .then(|| fmt_duration(st.recording.elapsed)),
            mic.as_ref().map(|c| c.muted()),
        );
        let (capsule, mute) = capsule(ui, &mut all, right, right - at.right() - GAP);
        if let (true, Some(c)) = (mute, mic) {
            c.set_muted(!c.muted());
        }

        if let Some(buttons) = buttons {
            let row = bar.top()..=bar.bottom();
            let mut taken = vec![Rect::from_x_y_ranges(bar.left()..=menus, row), at];
            taken.extend(capsule);
            titlebar::publish(ui, bar, &taken, buttons);
        }
    }
}

/// The search field's look: it opens the command search (Ctrl+K), where the typing happens.
fn search_box(ui: &mut egui::Ui, rect: Rect) -> egui::Response {
    let resp = ui.interact(rect, ui.id().with("bar_search"), Sense::click());
    let p = ui.painter();
    let round = theme::radius_control();
    let fill = if resp.hovered() {
        theme::hover_fill()
    } else {
        theme::well()
    };
    p.rect_filled(rect, round, fill);
    p.rect_stroke(
        rect,
        round,
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    let icon = Rect::from_center_size(
        egui::pos2(rect.left() + rect.height() / 2.0, rect.center().y),
        Vec2::splat(22.0),
    );
    icons::wash_tile(p, icon, Icon::Search, theme::accent());
    if rect.width() > 100.0 {
        let key = p.text(
            egui::pos2(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "Ctrl+K",
            theme::font_ui(theme::TYPE_MICRO),
            theme::muted(),
        );
        let x = icon.right() + 8.0;
        crate::kit::one_line(
            p,
            egui::pos2(x, rect.center().y),
            "Search anything",
            theme::font_ui(theme::TYPE_BODY),
            theme::muted(),
            key.left() - 8.0 - x,
        );
    }
    if resp.has_focus() {
        p.rect_stroke(rect, round, theme::focus_ring(), StrokeKind::Inside);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Search anything"));
    resp.on_hover_text("Find any setting, action, scene or source")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(w: f32) -> Rect {
        Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(w, 46.0))
    }

    #[test]
    fn the_search_sits_in_the_middle_at_full_size_on_a_normal_window() {
        let r = search_rect(bar(1600.0), 570.0, 1460.0);
        assert_eq!((r.center().x, r.width()), (800.0, SEARCH_W));
    }

    #[test]
    fn a_small_window_shrinks_the_search_between_the_menus_and_the_capsule() {
        let r = search_rect(bar(1240.0), 570.0, 1100.0);
        assert!(r.width() >= SEARCH_MIN && r.width() < SEARCH_W, "{r:?}");
        assert!(r.left() >= 570.0 + GAP && r.right() <= 1100.0 - CAPSULE_ROOM);
        let r = search_rect(bar(960.0), 570.0, 820.0);
        assert_eq!(r.width(), SEARCH_H, "only its icon");
        assert!(r.left() >= 570.0);
    }

    #[test]
    fn the_capsule_shortens_before_it_drops_anything() {
        assert_eq!(form(300.0, 280.0, 200.0), Some(true));
        assert_eq!(form(250.0, 280.0, 200.0), Some(false));
        assert_eq!(form(150.0, 280.0, 200.0), None);
    }

    #[test]
    fn nothing_going_out_shows_no_capsule_not_even_the_microphone() {
        assert!(pieces(None, false, None, Some(false)).is_empty());
        let live = pieces(Some("00:01:00".into()), false, None, Some(true));
        assert_eq!(live.len(), 2);
        assert_eq!(live[1].short, "Muted");
    }
}
