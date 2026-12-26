//! The interface's icons: one bundled font ([`crate::fonts`]), drawn as text.
//!
//! Drawing a glyph costs one textured quad from the atlas the text already uses, so an icon is as
//! cheap as a letter and as sharp at any size or zoom.

use eframe::egui::{self, Color32, Rect, Vec2};

pub use crate::icon_table::Icon;

impl Icon {
    /// The icon as a character of the UI fonts, for use inside a label.
    pub fn glyph(self) -> char {
        char::from_u32(0xE000 + self as u32).unwrap_or(' ')
    }
}

/// Paints `icon` centred inside `rect`, as large as the rect's shorter side.
///
/// Centred on the ink, not on the text line: a glyph's line box is taller than its drawing, and the
/// difference reads as an icon sitting low in its button.
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let side = rect.width().min(rect.height());
    if side <= 0.5 {
        return;
    }
    // The font draws an icon's box 1.18 em wide.
    let font = crate::theme::font_ui(side / 1.18);
    let galley = painter.layout_no_wrap(icon.glyph().to_string(), font, color);
    // Every icon shares one box, so centring that box (not each icon's own ink) keeps a row of
    // different icons on one line. The box is centred on the capitals: 0.355 em over the baseline.
    let baseline = galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first().map(|g| row.pos.y + g.pos.y))
        .unwrap_or(0.0);
    let centre = Vec2::new(galley.size().x / 2.0, baseline - 0.355 * side / 1.18);
    painter.galley(rect.center() - centre, galley, color);
}

/// An icon on a rounded tile washed in the icon's own colour: how a source, a channel or a dock is
/// told apart at a glance.
pub fn tile(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let radius = (rect.width() * 0.30).round();
    painter.rect_filled(rect, radius, crate::theme::tint(color, 0.24));
    paint(
        painter,
        Rect::from_center_size(rect.center(), rect.size() * 0.60),
        icon,
        color,
    );
}

/// The gutter an action row keeps for its icon tile: the same in every row of a column, whatever
/// each row's height, so the labels line up. A narrow dock gives some of it to the label.
pub fn lead_gutter(row_width: f32) -> f32 {
    if row_width < 150.0 {
        20.0
    } else {
        26.0
    }
}

/// The space either side of an action row's tile, and at its right end: what is over and under the
/// tile in a full-height row, so it sits evenly in its corner.
pub fn lead_pad(row_width: f32) -> f32 {
    ((row_width - 120.0) / 4.0).clamp(crate::theme::SPACE_XS, crate::theme::SPACE_S)
}

/// The [`wash_tile`] at the left of an action row, centred in `gutter`. A row that can't be used has
/// a colourless one, as a hidden source does.
pub fn lead_tile(painter: &egui::Painter, gutter: Rect, icon: Icon, color: Color32, enabled: bool) {
    let side = gutter.width().min(gutter.height() - 8.0);
    let color = if enabled {
        color
    } else {
        crate::theme::faint()
    };
    let rect = Rect::from_center_size(gutter.center(), Vec2::splat(side));
    wash_tile(painter, rect, icon, color);
}

/// [`tile`] for a button: the wash lies over the button's own fill, so it stays clean when that
/// lights up on hover or selection.
pub fn wash_tile(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let radius = (rect.width() * 0.30).round();
    painter.rect_filled(rect, radius, color.gamma_multiply(0.20));
    paint(
        painter,
        Rect::from_center_size(rect.center(), rect.size() * 0.60),
        icon,
        color,
    );
}

/// The colour an icon has in menus and toolbars, so the same action looks the same everywhere: red
/// takes something away, green adds or saves, amber is a file or a warning, the rest tell kinds
/// apart.
pub fn hue_of(icon: Icon) -> Color32 {
    use crate::theme::{self, hue};
    use Icon as I;
    match icon {
        I::Trash | I::Close | I::Eject | I::Record | I::Muted | I::Minus => theme::rec(),
        I::Plus
        | I::Save
        | I::Import
        | I::Download
        | I::Group
        | I::Image
        | I::Scene
        | I::Grid
        | I::Check
        | I::Speaker => hue::green(),
        I::Folder
        | I::Lock
        | I::Unlock
        | I::Star
        | I::Question
        | I::Lightning
        | I::Crop
        | I::Wrench
        | I::Music
        | I::Text => hue::amber(),
        I::Gear | I::Filters | I::Fade | I::Game | I::Center | I::Chart => hue::violet(),
        I::Megaphone | I::Color | I::Media | I::Chat | I::Cut | I::Phone => hue::pink(),
        I::Eye
        | I::EyeOff
        | I::Display
        | I::Transform
        | I::Fit
        | I::Faders
        | I::FlipH
        | I::FlipV
        | I::Search => hue::cyan(),
        I::Swap | I::Browser | I::Link | I::Gauge | I::Layers | I::Studio => hue::teal(),
        I::Dots => hue::grey(),
        _ => hue::blue(),
    }
}

/// A menu row's icon and words: the icon on a small [`wash_tile`] in its own colour.
pub fn entry(icon: Icon, text: impl Into<egui::RichText>) -> egui::Atoms<'static> {
    entry_in(icon, hue_of(icon), text)
}

/// [`entry`] in a colour of the caller's.
pub fn entry_in(
    icon: Icon,
    color: Color32,
    text: impl Into<egui::RichText>,
) -> egui::Atoms<'static> {
    let tile = egui::Atom::paint(Vec2::splat(24.0), move |ui: &egui::Ui, args| {
        wash_tile(ui.painter(), args.rect, icon, color);
    });
    let text: egui::RichText = text.into();
    egui::IntoAtoms::into_atoms((tile, text))
}

/// [`tile`] laid out in line.
pub fn tile_ui(ui: &mut egui::Ui, side: f32, icon: Icon, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
    tile(ui.painter(), rect, icon, color);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every icon has a drawing: a missing one would be an empty box in the interface.
    #[test]
    fn every_icon_is_in_the_font() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::fonts::definitions());
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let font = crate::theme::font_ui(16.0);
            for i in 0..crate::icon_table::COUNT {
                let c = char::from_u32(0xE000 + i).expect("a private-use character");
                assert!(ui.ctx().fonts_mut(|f| f.has_glyph(&font, c)), "icon {i}");
            }
            // The symbols labels are written with are drawn from the same set.
            for c in "\u{2699}\u{1F5D1}\u{1F512}\u{25B6}\u{25CF}\u{2716}".chars() {
                assert!(ui.ctx().fonts_mut(|f| f.has_glyph(&font, c)), "{c}");
            }
        });
        out.textures_delta.clear();
    }
}
