//! The look the TikTok docks share: the app's fonts, icons and colours, and the controls drawn with
//! them.

use egui::{pos2, vec2, Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect};

pub(crate) const WHITE: Color32 = Color32::WHITE;
pub(crate) const SOFT: Color32 = Color32::from_rgb(227, 229, 236);
pub(crate) const SUB: Color32 = Color32::from_rgb(185, 189, 201);

/// The symbols the docks draw. The app says which character of its icon font each one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Heart,
    Follower,
    Share,
    Crown,
    Reply,
    Menu,
    Done,
    Close,
    Chat,
    Warn,
    Down,
    Bell,
    Camera,
    External,
    Stream,
    Stop,
    Search,
    Ok,
    Retry,
    Game,
    Recent,
    Muted,
    Mic,
    Watch,
    Open,
    Next,
}

pub(crate) const CYAN: Color32 = Color32::from_rgb(37, 199, 209);
pub(crate) const PINK: Color32 = Color32::from_rgb(255, 91, 131);

/// The app's fonts and icons, so the docks look like the rest of it.
#[derive(Clone)]
pub struct Look {
    pub text: FontFamily,
    pub strong: FontFamily,
    /// For large numbers; it needs only the digits.
    pub numbers: FontFamily,
    /// What a dock stands on, a card on it, and a field on that.
    pub base: Color32,
    pub card: Color32,
    pub field: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub icon: fn(Icon) -> char,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            text: FontFamily::Proportional,
            strong: FontFamily::Proportional,
            numbers: FontFamily::Proportional,
            base: Color32::from_rgb(27, 28, 33),
            card: Color32::from_rgb(34, 36, 45),
            field: Color32::from_rgb(16, 17, 21),
            accent: Color32::from_rgb(143, 160, 255),
            on_accent: Color32::from_rgb(14, 18, 48),
            icon: |_| ' ',
        }
    }
}

impl Look {
    pub(crate) fn text(&self, size: f32) -> FontId {
        FontId::new(size, self.text.clone())
    }

    pub(crate) fn strong(&self, size: f32) -> FontId {
        FontId::new(size, self.strong.clone())
    }

    pub(crate) fn numbers(&self, size: f32) -> FontId {
        FontId::new(size, self.numbers.clone())
    }

    /// The icon with its box `side` wide, centred on `at`.
    pub(crate) fn icon(&self, p: &Painter, at: Pos2, side: f32, icon: Icon, ink: Color32) {
        // The font draws an icon's box 1.18 em wide, centred on the capitals.
        let em = side / 1.18;
        let g = p.layout_no_wrap((self.icon)(icon).to_string(), self.text(em), ink);
        let baseline = g
            .rows
            .first()
            .and_then(|r| r.glyphs.first().map(|l| r.pos.y + l.pos.y))
            .unwrap_or(0.0);
        let centre = vec2(g.size().x / 2.0, baseline - 0.355 * em);
        p.galley(at - centre, g, ink);
    }
}

/// Text on one line, cut with "…" at `width`. Returns where it ended up.
pub(crate) fn line(
    p: &Painter,
    at: Pos2,
    align: Align2,
    text: &str,
    font: FontId,
    ink: Color32,
    width: f32,
) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size());
    p.galley(r.min, g, ink);
    r
}

pub(crate) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

pub(crate) struct Button<'a> {
    pub text: &'a str,
    pub icon: Option<Icon>,
    pub size: f32,
    pub fill: Color32,
    pub ink: Color32,
    pub radius: f32,
}

/// The light edge along the top of a card, as on the app's own.
pub(crate) fn raise(p: &Painter, r: Rect, radius: f32) {
    let edge = egui::Stroke::new(1.0, Color32::from_white_alpha(18));
    p.hline(
        (r.left() + radius)..=(r.right() - radius),
        r.top() + 0.5,
        edge,
    );
}

/// An icon on a square of its own colour, as in the app's lists.
pub(crate) fn tile(p: &Painter, look: &Look, at: Pos2, side: f32, icon: Icon, ink: Color32) {
    let r = Rect::from_center_size(at, vec2(side, side));
    p.rect_filled(r, side * 0.27, mix(look.card, ink, 0.24));
    look.icon(p, at, side * 0.58, icon, ink);
}

/// A button that is only an icon.
pub(crate) fn icon_button(
    ui: &egui::Ui,
    look: &Look,
    r: Rect,
    icon: Icon,
    (fill, ink): (Color32, Color32),
    name: &str,
) -> egui::Response {
    let hit = ui
        .interact(r, ui.scope_id().with(name), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let p = ui.painter();
    let lit = if hit.hovered() { 0.14 } else { 0.0 };
    p.rect_filled(r, 9.0, mix(fill, WHITE, lit));
    if hit.has_focus() {
        let ring = egui::Stroke::new(2.0, WHITE);
        p.rect_stroke(r, 9.0, ring, egui::StrokeKind::Inside);
    }
    look.icon(p, r.center(), r.height() * 0.5, icon, ink);
    hit.on_hover_text(name)
}

/// A filled button at `rect`; brighter under the pointer, with a ring when it has the keyboard.
pub(crate) fn button(
    ui: &egui::Ui,
    p: &Painter,
    look: &Look,
    id: egui::Id,
    rect: Rect,
    b: Button,
) -> egui::Response {
    let r = ui.interact(rect, id, egui::Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, b.text));
    let fill = match (r.is_pointer_button_down_on(), r.hovered()) {
        (true, _) => mix(b.fill, Color32::BLACK, 0.18),
        (_, true) => mix(b.fill, WHITE, 0.16),
        _ => b.fill,
    };
    p.rect_filled(rect, b.radius, fill);
    if r.has_focus() {
        let ring = egui::Stroke::new(2.0, WHITE);
        p.rect_stroke(
            rect.expand(2.0),
            b.radius + 2.0,
            ring,
            egui::StrokeKind::Outside,
        );
    }
    let g = p.layout_no_wrap(b.text.to_owned(), look.strong(b.size), b.ink);
    let side = if b.icon.is_some() { b.size * 1.15 } else { 0.0 };
    let gap = if b.icon.is_some() && !b.text.is_empty() {
        b.size * 0.5
    } else {
        0.0
    };
    let left = rect.center().x - (side + gap + g.size().x) / 2.0;
    if let Some(i) = b.icon {
        look.icon(p, pos2(left + side / 2.0, rect.center().y), side, i, b.ink);
    }
    p.galley(
        pos2(left + side + gap, rect.center().y - g.size().y / 2.0),
        g,
        b.ink,
    );
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// How wide [`button`] needs to be.
pub(crate) fn button_width(p: &Painter, look: &Look, text: &str, icon: bool, size: f32) -> f32 {
    let w = p
        .layout_no_wrap(text.to_owned(), look.strong(size), WHITE)
        .size()
        .x;
    w + if icon { size * 1.65 } else { 0.0 } + size * 2.1
}

/// A text box that fills `r`, its words in the middle of the height. The app's style gives every text
/// box a least height; one put into less room than that hangs out at the bottom, and its words with it.
pub(crate) fn text_in(ui: &mut egui::Ui, r: Rect, edit: egui::TextEdit<'_>) -> egui::Response {
    let edit = edit
        .desired_width(r.width())
        .min_size(r.size())
        .align(Align2::LEFT_CENTER);
    ui.put(r, edit)
}

/// Gives a text box that has just appeared the keyboard, with everything in it selected, so that typing
/// replaces it.
pub(crate) fn start_typing(ui: &egui::Ui, text_box: &egui::Response, text: &str) {
    use egui::text::{CCursor, CCursorRange};
    text_box.request_focus();
    let mut state = egui::text_edit::TextEditState::load(ui.ctx(), text_box.id).unwrap_or_default();
    let all = CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()));
    state.cursor.set_char_range(Some(all));
    state.store(ui.ctx(), text_box.id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_a_text_box_are_in_the_middle_of_it() {
        let ctx = egui::Context::default();
        // As the app has it: no control is lower than this.
        ctx.all_styles_mut(|s| s.spacing.interact_size.y = 36.0);
        let r = Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(200.0, 40.0));
        let mut text = String::from("Call of Duty");
        let mut out = None;
        for _ in 0..2 {
            let mut pass = ctx.run_ui(egui::RawInput::default(), |ui| {
                let edit = egui::TextEdit::singleline(&mut text)
                    .font(egui::FontId::proportional(15.0))
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO);
                let got = text_in(ui, r, edit).rect;
                assert!((got.height() - r.height()).abs() < 0.5, "{got:?}");
            });
            pass.textures_delta.clear();
            out = Some(pass);
        }
        let shapes = out.expect("two passes").shapes;
        let words = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Call of Duty" => {
                    Some(Rect::from_min_size(t.pos, t.galley.size()))
                }
                _ => None,
            })
            .expect("the words are drawn");
        assert!(
            (words.center().y - r.center().y).abs() < 1.5,
            "{words:?} in {r:?}"
        );
    }
}
