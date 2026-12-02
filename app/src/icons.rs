//! Monochrome vector icons.
//!
//! Every glyph is painted directly with egui's shape tessellator on a 16x16
//! grid: no icon font, no glyph atlas, no texture upload and no extra GPU
//! passes. Because the geometry is scaled to the target rectangle at paint
//! time the icons stay crisp at every zoom level and DPI, and they inherit the
//! exact colour and stroke weight the caller asks for.

use eframe::egui::{self, Color32, Rect, Stroke, Vec2};

/// 24-grid (the design's SVG viewBox) to 16-grid conversion.
const K: f32 = 2.0 / 3.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Icon {
    Plus,
    Minus,
    ArrowUp,
    ArrowDown,
    Play,
    Stop,
    Record,
    Eye,
    Lock,
    Unlock,
    Trash,
    Save,
    Monitor,
}

/// Maps a 16-grid coordinate to screen space, centred in `rect`.
fn p(rect: Rect, x: f32, y: f32) -> egui::Pos2 {
    let s = rect.width().min(rect.height()) / 16.0;
    rect.center() + Vec2::new((x - 8.0) * s, (y - 8.0) * s)
}

fn line(painter: &egui::Painter, a: egui::Pos2, b: egui::Pos2, stroke: Stroke) {
    painter.line_segment([a, b], stroke);
}

fn poly(painter: &egui::Painter, points: &[egui::Pos2], closed: bool, stroke: Stroke) {
    if closed {
        painter.add(egui::Shape::closed_line(points.to_vec(), stroke));
    } else {
        painter.add(egui::Shape::line(points.to_vec(), stroke));
    }
}

fn circle(painter: &egui::Painter, centre: egui::Pos2, radius: f32, stroke: Stroke) {
    painter.circle_stroke(centre, radius, stroke);
}

fn rounded_rect(painter: &egui::Painter, rect: Rect, radius: f32, stroke: Stroke) {
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(radius.clamp(0.0, 255.0) as u8),
        stroke,
        egui::StrokeKind::Inside,
    );
}

/// Authoring pen: the SVG symbols in `docs/design/ui-concepts.html` use a
/// 24x24 viewBox, so all coordinates below are written in that space and
/// mapped through `p`. Keeps the ported shapes exact.
struct Pen<'a> {
    painter: &'a egui::Painter,
    rect: Rect,
    scale: f32,
    stroke: Stroke,
    color: Color32,
}

impl<'a> Pen<'a> {
    fn pt(&self, x: f32, y: f32) -> egui::Pos2 {
        p(self.rect, x * K, y * K)
    }

    /// A 24-grid length in screen points.
    fn len(&self, v: f32) -> f32 {
        v * K * self.scale
    }

    fn line(&self, a: (f32, f32), b: (f32, f32)) {
        self::line(
            self.painter,
            self.pt(a.0, a.1),
            self.pt(b.0, b.1),
            self.stroke,
        );
    }

    fn poly(&self, pts: &[(f32, f32)], closed: bool) {
        let points: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        self::poly(self.painter, &points, closed, self.stroke);
    }

    fn circle(&self, c: (f32, f32), r: f32) {
        self::circle(self.painter, self.pt(c.0, c.1), self.len(r), self.stroke);
    }

    fn disc(&self, c: (f32, f32), r: f32) {
        self.painter
            .circle_filled(self.pt(c.0, c.1), self.len(r), self.color);
    }

    fn rrect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1));
        rounded_rect(self.painter, rect, self.len(r), self.stroke);
    }

    fn fill_rrect(&self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let rect = Rect::from_min_max(self.pt(x0, y0), self.pt(x1, y1));
        self.painter.rect_filled(
            rect,
            egui::CornerRadius::same(self.len(r).clamp(0.0, 255.0) as u8),
            self.color,
        );
    }

    fn cubic(&self, a: (f32, f32), c1: (f32, f32), c2: (f32, f32), b: (f32, f32)) {
        let shape = egui::epaint::CubicBezierShape::from_points_stroke(
            [
                self.pt(a.0, a.1),
                self.pt(c1.0, c1.1),
                self.pt(c2.0, c2.1),
                self.pt(b.0, b.1),
            ],
            false,
            Color32::TRANSPARENT,
            self.stroke,
        );
        self.painter.add(shape);
    }

    fn fill_poly(&self, pts: &[(f32, f32)]) {
        let points: Vec<egui::Pos2> = pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        self.painter.add(egui::Shape::convex_polygon(
            points,
            self.color,
            Stroke::NONE,
        ));
    }

    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        self.ellipse_arc(cx, cy, r, r, a0, a1);
    }

    fn ellipse_arc(&self, cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32) {
        let steps = (((a1 - a0).abs() / 12.0).ceil() as usize).max(4);
        let mut points = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let a = (a0 + (a1 - a0) * t).to_radians();
            points.push(self.pt(cx + rx * a.cos(), cy + ry * a.sin()));
        }
        self.painter.add(egui::Shape::line(points, self.stroke));
    }

    // ---- the glyphs -----------------------------------------------------

    fn plus(&self) {
        self.line((12.0, 5.0), (12.0, 19.0));
        self.line((5.0, 12.0), (19.0, 12.0));
    }

    fn minus(&self) {
        self.line((5.0, 12.0), (19.0, 12.0));
    }

    fn arrow_up(&self) {
        self.line((12.0, 19.0), (12.0, 5.0));
        self.poly(&[(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)], false);
    }

    fn arrow_down(&self) {
        self.line((12.0, 5.0), (12.0, 19.0));
        self.poly(&[(5.0, 12.0), (12.0, 19.0), (19.0, 12.0)], false);
    }

    fn play(&self) {
        self.fill_poly(&[(8.0, 5.4), (19.0, 12.0), (8.0, 18.6)]);
    }

    fn stop(&self) {
        self.fill_rrect(7.0, 7.0, 17.0, 17.0, 1.5);
    }

    fn record(&self) {
        self.disc((12.0, 12.0), 5.0);
    }

    fn eye(&self) {
        self.cubic((2.5, 12.0), (5.5, 7.6), (9.0, 6.0), (12.0, 6.0));
        self.cubic((12.0, 6.0), (15.0, 6.0), (18.5, 7.6), (21.5, 12.0));
        self.cubic((21.5, 12.0), (18.5, 16.4), (15.0, 18.0), (12.0, 18.0));
        self.cubic((12.0, 18.0), (9.0, 18.0), (5.5, 16.4), (2.5, 12.0));
        self.circle((12.0, 12.0), 2.6);
    }

    fn lock(&self) {
        self.rrect(4.5, 10.0, 19.5, 20.0, 2.2);
        self.arc(12.0, 7.8, 4.0, 180.0, 360.0);
        self.line((8.0, 10.0), (8.0, 7.8));
        self.line((16.0, 7.8), (16.0, 10.0));
    }

    fn unlock(&self) {
        self.rrect(4.5, 10.0, 19.5, 20.0, 2.2);
        self.line((8.0, 10.0), (8.0, 7.8));
        self.arc(12.0, 7.8, 4.0, 180.0, 330.0);
    }

    fn trash(&self) {
        self.line((4.5, 7.0), (19.5, 7.0));
        self.poly(
            &[
                (9.0, 7.0),
                (9.0, 5.0),
                (10.8, 3.0),
                (13.2, 3.0),
                (15.0, 5.0),
                (15.0, 7.0),
            ],
            false,
        );
        self.poly(
            &[
                (6.5, 7.0),
                (7.3, 19.2),
                (9.3, 21.0),
                (14.7, 21.0),
                (16.7, 19.2),
                (17.5, 7.0),
            ],
            false,
        );
    }

    fn save(&self) {
        self.rrect(3.0, 3.0, 21.0, 21.0, 2.0);
        self.rrect(7.0, 3.0, 15.0, 9.0, 1.0);
        self.rrect(7.0, 13.0, 17.0, 21.0, 1.0);
    }

    fn monitor(&self) {
        self.rrect(3.0, 4.5, 21.0, 16.5, 2.0);
        self.line((9.0, 20.0), (15.0, 20.0));
        self.line((12.0, 16.5), (12.0, 20.0));
    }
}

/// Paints `icon` centred inside `rect`. The glyph is square, sized by
/// `rect.width().min(rect.height())`, drawn on a 16x16 grid and scaled.
/// `width` is the stroke width in 16-grid units (pass 1.7 for the standard
/// weight).
pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32, width: f32) {
    let side = rect.width().min(rect.height());
    if side <= 0.5 {
        return;
    }
    let scale = side / 16.0;
    let stroke = Stroke {
        width: (width * scale).clamp(1.0, 3.0),
        color,
    };
    let pen = Pen {
        painter,
        rect,
        scale,
        stroke,
        color,
    };
    match icon {
        Icon::Plus => pen.plus(),
        Icon::Minus => pen.minus(),
        Icon::ArrowUp => pen.arrow_up(),
        Icon::ArrowDown => pen.arrow_down(),
        Icon::Play => pen.play(),
        Icon::Stop => pen.stop(),
        Icon::Record => pen.record(),
        Icon::Eye => pen.eye(),
        Icon::Lock => pen.lock(),
        Icon::Unlock => pen.unlock(),
        Icon::Trash => pen.trash(),
        Icon::Save => pen.save(),
        Icon::Monitor => pen.monitor(),
    }
}
