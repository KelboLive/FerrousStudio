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
