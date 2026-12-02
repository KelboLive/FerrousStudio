//! Monochrome vector icons.
//!
//! Every glyph is painted directly with egui's shape tessellator on a 16x16
//! grid: no icon font, no glyph atlas, no texture upload and no extra GPU
//! passes. Because the geometry is scaled to the target rectangle at paint
//! time the icons stay crisp at every zoom level and DPI, and they inherit the
//! exact colour and stroke weight the caller asks for.
#![allow(dead_code)]

use eframe::egui::{self, Color32, Rect, Response, Sense, Stroke, Ui, Vec2};

/// 24-grid (the design's SVG viewBox) to 16-grid conversion.
const K: f32 = 2.0 / 3.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Icon {
    Plus,
    Minus,
    Close,
    Check,
    ChevronUp,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    ArrowUp,
    ArrowDown,
    ArrowUpRight,
    ArrowDownLeft,
    Play,
    Pause,
    Stop,
    Record,
    Camera,
    Mic,
    Volume,
    VolumeOff,
    Eye,
    EyeOff,
    Lock,
    Unlock,
    Settings,
    Sliders,
    Users,
    Chart,
    Bolt,
    Trash,
    Copy,
    Save,
    Folder,
    Search,
    Refresh,
    Filter,
    Layers,
    Image,
    Film,
    Monitor,
    Speaker,
    Music,
    Chat,
    Gift,
    Pin,
    Grid,
    Menu,
    Expand,
    Collapse,
    Globe,
    Gamepad,
    Window,
    Link,
    Unlink,
    Info,
    Warning,
    Reset,
    Scissors,
    Drag,
    Sparkle,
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

    fn close(&self) {
        self.line((6.0, 6.0), (18.0, 18.0));
        self.line((18.0, 6.0), (6.0, 18.0));
    }

    fn check(&self) {
        self.poly(&[(5.0, 12.5), (9.5, 17.0), (19.0, 7.5)], false);
    }

    fn chevron_up(&self) {
        self.poly(&[(7.0, 15.0), (12.0, 10.0), (17.0, 15.0)], false);
    }

    fn chevron_down(&self) {
        self.poly(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)], false);
    }

    fn chevron_left(&self) {
        self.poly(&[(15.0, 7.0), (10.0, 12.0), (15.0, 17.0)], false);
    }

    fn chevron_right(&self) {
        self.poly(&[(9.0, 7.0), (14.0, 12.0), (9.0, 17.0)], false);
    }

    fn arrow_up(&self) {
        self.line((12.0, 19.0), (12.0, 5.0));
        self.poly(&[(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)], false);
    }

    fn arrow_down(&self) {
        self.line((12.0, 5.0), (12.0, 19.0));
        self.poly(&[(5.0, 12.0), (12.0, 19.0), (19.0, 12.0)], false);
    }

    fn arrow_up_right(&self) {
        self.line((7.0, 17.0), (17.0, 7.0));
        self.poly(&[(8.0, 7.0), (17.0, 7.0), (17.0, 16.0)], false);
    }

    fn arrow_down_left(&self) {
        self.line((17.0, 7.0), (7.0, 17.0));
        self.poly(&[(16.0, 17.0), (7.0, 17.0), (7.0, 8.0)], false);
    }

    fn play(&self) {
        self.fill_poly(&[(8.0, 5.4), (19.0, 12.0), (8.0, 18.6)]);
    }

    fn pause(&self) {
        self.fill_rrect(7.5, 5.0, 11.0, 19.0, 1.2);
        self.fill_rrect(13.0, 5.0, 16.5, 19.0, 1.2);
    }

    fn stop(&self) {
        self.fill_rrect(7.0, 7.0, 17.0, 17.0, 1.5);
    }

    fn record(&self) {
        self.disc((12.0, 12.0), 5.0);
    }

    fn camera(&self) {
        self.rrect(3.0, 6.5, 16.0, 17.5, 2.5);
        self.poly(
            &[(16.0, 10.0), (21.0, 7.0), (21.0, 17.0), (16.0, 14.0)],
            true,
        );
    }

    fn mic(&self) {
        self.rrect(9.0, 3.0, 15.0, 14.0, 3.0);
        self.arc(12.0, 11.0, 6.5, 0.0, 180.0);
        self.line((12.0, 17.5), (12.0, 21.0));
        self.line((9.0, 21.0), (15.0, 21.0));
    }

    fn speaker_body(&self) {
        self.poly(
            &[
                (4.0, 9.5),
                (7.0, 9.5),
                (11.5, 6.0),
                (11.5, 18.0),
                (7.0, 14.5),
                (4.0, 14.5),
            ],
            true,
        );
    }

    fn volume(&self) {
        self.speaker_body();
        self.cubic((15.0, 9.5), (17.6, 10.6), (17.6, 13.4), (15.0, 14.5));
    }

    fn volume_off(&self) {
        self.speaker_body();
        self.line((15.5, 9.5), (19.5, 14.5));
        self.line((19.5, 9.5), (15.5, 14.5));
    }

    fn eye(&self) {
        self.cubic((2.5, 12.0), (5.5, 7.6), (9.0, 6.0), (12.0, 6.0));
        self.cubic((12.0, 6.0), (15.0, 6.0), (18.5, 7.6), (21.5, 12.0));
        self.cubic((21.5, 12.0), (18.5, 16.4), (15.0, 18.0), (12.0, 18.0));
        self.cubic((12.0, 18.0), (9.0, 18.0), (5.5, 16.4), (2.5, 12.0));
        self.circle((12.0, 12.0), 2.6);
    }

    fn eye_off(&self) {
        self.eye();
        self.line((3.0, 3.0), (21.0, 21.0));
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

    fn settings(&self) {
        let mut points = Vec::with_capacity(32);
        for i in 0..8 {
            let base = i as f32 * std::f32::consts::TAU / 8.0 - std::f32::consts::TAU / 16.0;
            for (da, r) in [(-0.18f32, 6.8f32), (-0.10, 9.0), (0.10, 9.0), (0.18, 6.8)] {
                let a = base + da;
                points.push(self.pt(12.0 + r * a.cos(), 12.0 + r * a.sin()));
            }
        }
        self.painter
            .add(egui::Shape::closed_line(points, self.stroke));
        self.circle((12.0, 12.0), 3.0);
    }

    fn sliders(&self) {
        self.line((4.0, 7.0), (13.0, 7.0));
        self.line((17.0, 7.0), (20.0, 7.0));
        self.line((4.0, 17.0), (7.0, 17.0));
        self.line((11.0, 17.0), (20.0, 17.0));
        self.line((4.0, 12.0), (8.0, 12.0));
        self.line((12.0, 12.0), (20.0, 12.0));
        self.circle((15.0, 7.0), 2.0);
        self.circle((9.0, 17.0), 2.0);
        self.circle((10.0, 12.0), 2.0);
    }

    fn users(&self) {
        self.circle((9.0, 8.0), 3.2);
        self.arc(9.0, 20.0, 6.0, 180.0, 360.0);
        self.cubic((16.0, 5.2), (19.2, 6.7), (19.2, 9.7), (16.0, 11.1));
        self.cubic((17.5, 14.4), (19.6, 15.3), (20.8, 17.4), (21.0, 20.0));
    }

    fn chart(&self) {
        self.poly(&[(4.0, 20.0), (4.0, 4.0)], false);
        self.poly(&[(4.0, 20.0), (20.0, 20.0)], false);
        self.poly(
            &[(7.0, 16.0), (10.5, 12.0), (13.5, 14.5), (20.0, 7.0)],
            false,
        );
    }

    fn bolt(&self) {
        self.poly(
            &[
                (13.0, 2.5),
                (4.5, 13.5),
                (11.0, 13.5),
                (10.0, 21.5),
                (19.5, 10.0),
                (13.0, 10.0),
            ],
            true,
        );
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

    fn copy(&self) {
        self.rrect(8.0, 8.0, 20.0, 20.0, 2.2);
        self.poly(
            &[
                (16.0, 8.0),
                (16.0, 5.8),
                (14.2, 4.0),
                (5.8, 4.0),
                (4.0, 5.8),
                (4.0, 14.2),
                (5.8, 16.0),
                (8.0, 16.0),
            ],
            false,
        );
    }

    fn save(&self) {
        self.rrect(3.0, 3.0, 21.0, 21.0, 2.0);
        self.rrect(7.0, 3.0, 15.0, 9.0, 1.0);
        self.rrect(7.0, 13.0, 17.0, 21.0, 1.0);
    }

    fn folder(&self) {
        self.poly(
            &[
                (3.5, 9.0),
                (3.5, 7.5),
                (6.0, 5.0),
                (9.5, 5.0),
                (11.5, 7.0),
                (18.0, 7.0),
                (20.5, 9.5),
                (20.5, 16.5),
                (18.0, 19.0),
                (6.0, 19.0),
                (3.5, 16.5),
            ],
            true,
        );
    }

    fn search(&self) {
        self.circle((11.0, 11.0), 6.5);
        self.line((16.0, 16.0), (20.5, 20.5));
    }

    fn refresh(&self) {
        self.arc(12.0, 12.0, 7.5, 0.0, 315.0);
        self.poly(&[(17.5, 2.5), (17.5, 7.0), (13.0, 7.0)], false);
    }

    fn filter(&self) {
        self.poly(
            &[
                (3.5, 5.0),
                (20.5, 5.0),
                (13.5, 13.0),
                (13.5, 20.0),
                (10.5, 17.5),
                (10.5, 13.0),
            ],
            true,
        );
    }

    fn layers(&self) {
        self.poly(&[(12.0, 3.5), (21.0, 8.0), (12.0, 12.5), (3.0, 8.0)], true);
        self.poly(&[(3.0, 12.5), (12.0, 17.0), (21.0, 12.5)], false);
        self.poly(&[(3.0, 17.0), (12.0, 21.5), (21.0, 17.0)], false);
    }

    fn image(&self) {
        self.rrect(3.0, 4.0, 21.0, 20.0, 2.0);
        self.circle((8.0, 9.0), 1.6);
        self.poly(
            &[
                (4.0, 18.0),
                (9.5, 12.0),
                (13.0, 15.5),
                (16.0, 12.5),
                (20.0, 17.0),
            ],
            false,
        );
    }

    fn film(&self) {
        self.rrect(3.0, 4.0, 21.0, 20.0, 2.0);
        self.line((8.0, 4.0), (8.0, 20.0));
        self.line((16.0, 4.0), (16.0, 20.0));
        for y in [8.0, 12.0, 16.0] {
            self.line((3.0, y), (8.0, y));
            self.line((16.0, y), (21.0, y));
        }
    }

    fn monitor(&self) {
        self.rrect(3.0, 4.5, 21.0, 16.5, 2.0);
        self.line((9.0, 20.0), (15.0, 20.0));
        self.line((12.0, 16.5), (12.0, 20.0));
    }

    fn speaker(&self) {
        self.speaker_body();
        self.cubic((15.5, 9.0), (18.5, 10.4), (18.5, 13.6), (15.5, 15.0));
        self.cubic((18.0, 6.5), (22.0, 9.2), (22.0, 14.8), (18.0, 17.5));
    }

    fn music(&self) {
        self.poly(&[(9.0, 18.0), (9.0, 5.0), (20.0, 3.0), (20.0, 16.0)], false);
        self.circle((6.5, 18.0), 2.5);
        self.circle((17.5, 16.0), 2.5);
    }

    fn chat(&self) {
        self.rrect(3.5, 4.5, 20.5, 16.5, 3.5);
        self.poly(&[(8.0, 16.5), (6.0, 20.5), (11.5, 16.5)], false);
    }

    fn gift(&self) {
        self.rrect(3.5, 8.5, 20.5, 20.5, 1.8);
        self.line((2.5, 8.5), (21.5, 8.5));
        self.line((12.0, 8.5), (12.0, 20.5));
        self.cubic((12.0, 8.2), (10.5, 3.5), (7.5, 3.5), (8.2, 8.2));
        self.cubic((12.0, 8.2), (13.5, 3.5), (16.5, 3.5), (15.8, 8.2));
    }

    fn pin(&self) {
        self.arc(12.0, 10.0, 6.5, 180.0, 360.0);
        self.line((18.5, 10.0), (12.0, 21.0));
        self.line((12.0, 21.0), (5.5, 10.0));
        self.circle((12.0, 10.0), 2.5);
    }

    fn grid(&self) {
        self.rrect(3.5, 3.5, 10.5, 10.5, 1.5);
        self.rrect(13.5, 3.5, 20.5, 10.5, 1.5);
        self.rrect(3.5, 13.5, 10.5, 20.5, 1.5);
        self.rrect(13.5, 13.5, 20.5, 20.5, 1.5);
    }

    fn menu(&self) {
        self.line((4.0, 6.5), (20.0, 6.5));
        self.line((4.0, 12.0), (20.0, 12.0));
        self.line((4.0, 17.5), (20.0, 17.5));
    }

    fn expand(&self) {
        self.poly(&[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)], false);
        self.poly(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)], false);
        self.poly(&[(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)], false);
        self.poly(&[(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)], false);
    }

    fn collapse(&self) {
        self.poly(&[(4.0, 9.0), (9.0, 9.0), (9.0, 4.0)], false);
        self.poly(&[(20.0, 9.0), (15.0, 9.0), (15.0, 4.0)], false);
        self.poly(&[(4.0, 15.0), (9.0, 15.0), (9.0, 20.0)], false);
        self.poly(&[(20.0, 15.0), (15.0, 15.0), (15.0, 20.0)], false);
    }

    fn globe(&self) {
        self.circle((12.0, 12.0), 8.0);
        self.line((4.0, 12.0), (20.0, 12.0));
        self.ellipse_arc(12.0, 12.0, 4.5, 8.0, -90.0, 90.0);
        self.ellipse_arc(12.0, 12.0, 4.5, 8.0, 90.0, 270.0);
    }

    fn gamepad(&self) {
        self.rrect(2.5, 7.5, 21.5, 17.5, 4.5);
        self.line((7.5, 10.5), (7.5, 14.5));
        self.line((5.5, 12.5), (9.5, 12.5));
        self.disc((16.0, 11.5), 0.9);
        self.disc((18.0, 13.5), 0.9);
    }

    fn window(&self) {
        self.rrect(3.0, 4.0, 21.0, 20.0, 2.0);
        self.line((3.0, 8.5), (21.0, 8.5));
    }

    fn link(&self) {
        self.line((9.0, 7.5), (7.0, 7.5));
        self.arc(7.0, 12.0, 4.5, 270.0, 90.0);
        self.line((7.0, 16.5), (9.0, 16.5));
        self.line((15.0, 7.5), (17.0, 7.5));
        self.arc(17.0, 12.0, 4.5, 270.0, 450.0);
        self.line((17.0, 16.5), (15.0, 16.5));
        self.line((8.0, 12.0), (16.0, 12.0));
    }

    fn unlink(&self) {
        self.line((9.0, 6.5), (7.0, 6.5));
        self.arc(7.0, 10.5, 4.0, 270.0, 90.0);
        self.line((7.0, 14.5), (9.0, 14.5));
        self.line((15.0, 9.5), (17.0, 9.5));
        self.arc(17.0, 13.5, 4.0, 270.0, 450.0);
        self.line((17.0, 17.5), (15.0, 17.5));
    }

    fn info(&self) {
        self.circle((12.0, 12.0), 8.0);
        self.line((12.0, 11.0), (12.0, 16.5));
        self.disc((12.0, 7.8), 0.9);
    }

    fn warning(&self) {
        self.poly(&[(12.0, 3.0), (21.5, 20.0), (2.5, 20.0)], true);
        self.line((12.0, 9.0), (12.0, 14.0));
        self.disc((12.0, 17.0), 0.9);
    }

    fn reset(&self) {
        self.arc(12.0, 12.0, 7.5, 0.0, -315.0);
        self.poly(&[(13.0, 17.5), (17.5, 17.5), (17.5, 22.0)], false);
    }

    fn scissors(&self) {
        self.circle((6.0, 6.5), 2.6);
        self.circle((6.0, 17.5), 2.6);
        self.line((8.2, 8.0), (20.0, 18.5));
        self.line((8.2, 16.0), (20.0, 5.5));
    }

    fn drag(&self) {
        for (x, y) in [
            (9.0, 6.0),
            (15.0, 6.0),
            (9.0, 12.0),
            (15.0, 12.0),
            (9.0, 18.0),
            (15.0, 18.0),
        ] {
            self.disc((x, y), 1.2);
        }
    }

    fn sparkle(&self) {
        self.cubic((12.0, 3.0), (13.0, 8.5), (15.5, 11.0), (21.0, 12.0));
        self.cubic((21.0, 12.0), (15.5, 13.0), (13.0, 15.5), (12.0, 21.0));
        self.cubic((12.0, 21.0), (11.0, 15.5), (8.5, 13.0), (3.0, 12.0));
        self.cubic((3.0, 12.0), (8.5, 11.0), (11.0, 8.5), (12.0, 3.0));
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
        Icon::Close => pen.close(),
        Icon::Check => pen.check(),
        Icon::ChevronUp => pen.chevron_up(),
        Icon::ChevronDown => pen.chevron_down(),
        Icon::ChevronLeft => pen.chevron_left(),
        Icon::ChevronRight => pen.chevron_right(),
        Icon::ArrowUp => pen.arrow_up(),
        Icon::ArrowDown => pen.arrow_down(),
        Icon::ArrowUpRight => pen.arrow_up_right(),
        Icon::ArrowDownLeft => pen.arrow_down_left(),
        Icon::Play => pen.play(),
        Icon::Pause => pen.pause(),
        Icon::Stop => pen.stop(),
        Icon::Record => pen.record(),
        Icon::Camera => pen.camera(),
        Icon::Mic => pen.mic(),
        Icon::Volume => pen.volume(),
        Icon::VolumeOff => pen.volume_off(),
        Icon::Eye => pen.eye(),
        Icon::EyeOff => pen.eye_off(),
        Icon::Lock => pen.lock(),
        Icon::Unlock => pen.unlock(),
        Icon::Settings => pen.settings(),
        Icon::Sliders => pen.sliders(),
        Icon::Users => pen.users(),
        Icon::Chart => pen.chart(),
        Icon::Bolt => pen.bolt(),
        Icon::Trash => pen.trash(),
        Icon::Copy => pen.copy(),
        Icon::Save => pen.save(),
        Icon::Folder => pen.folder(),
        Icon::Search => pen.search(),
        Icon::Refresh => pen.refresh(),
        Icon::Filter => pen.filter(),
        Icon::Layers => pen.layers(),
        Icon::Image => pen.image(),
        Icon::Film => pen.film(),
        Icon::Monitor => pen.monitor(),
        Icon::Speaker => pen.speaker(),
        Icon::Music => pen.music(),
        Icon::Chat => pen.chat(),
        Icon::Gift => pen.gift(),
        Icon::Pin => pen.pin(),
        Icon::Grid => pen.grid(),
        Icon::Menu => pen.menu(),
        Icon::Expand => pen.expand(),
        Icon::Collapse => pen.collapse(),
        Icon::Globe => pen.globe(),
        Icon::Gamepad => pen.gamepad(),
        Icon::Window => pen.window(),
        Icon::Link => pen.link(),
        Icon::Unlink => pen.unlink(),
        Icon::Info => pen.info(),
        Icon::Warning => pen.warning(),
        Icon::Reset => pen.reset(),
        Icon::Scissors => pen.scissors(),
        Icon::Drag => pen.drag(),
        Icon::Sparkle => pen.sparkle(),
    }
}

/// Non-interactive icon placed in the layout, `size` points square and centred.
pub fn show(ui: &mut Ui, icon: Icon, size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint(ui.painter(), rect, icon, crate::theme::text(), 1.7);
    resp
}

/// Square, frameless, hover-highlighted icon button with a tooltip. `size` is
/// the hit area.
pub fn button(ui: &mut Ui, icon: Icon, size: f32, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let radius = egui::CornerRadius::same(crate::theme::radius_sm() as u8);
    let hovered = resp.hovered();
    let down = resp.is_pointer_button_down_on();
    if hovered || down {
        let fill = if down {
            crate::theme::surface().gamma_multiply(0.85)
        } else {
            crate::theme::surface().lerp_to_gamma(Color32::WHITE, 0.10)
        };
        ui.painter().rect_filled(rect, radius, fill);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, crate::theme::border()),
            egui::StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(2.0, crate::theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    // The hit area is usually larger than the glyph, so inset it a little.
    let glyph = Rect::from_center_size(rect.center(), Vec2::splat(size * 0.6));
    paint(ui.painter(), glyph, icon, crate::theme::text(), 1.7);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let resp = with_tip(resp, tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    resp
}

/// Icon + label button, content centred on BOTH axes, height `height`, full
/// available width. `primary` draws an accent-filled button (ink from
/// `theme::on`), otherwise a surface button with a 1px border.
pub fn labeled(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    primary: bool,
    height: f32,
    tip: &str,
) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    let radius = egui::CornerRadius::same(crate::theme::radius_sm() as u8);
    let base = if primary {
        crate::theme::accent()
    } else {
        crate::theme::surface()
    };
    let down = resp.is_pointer_button_down_on();
    let fill = if down {
        base.gamma_multiply(0.85)
    } else if resp.hovered() {
        base.lerp_to_gamma(Color32::WHITE, if primary { 0.08 } else { 0.14 })
    } else {
        base
    };
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if !primary {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, crate::theme::border()),
            egui::StrokeKind::Inside,
        );
    }
    let ink = if primary {
        crate::theme::on(fill)
    } else {
        crate::theme::text()
    };
    let icon_size = 14.0;
    let gap = 8.0;
    let room = (rect.width() - 16.0).max(0.0);
    let mut font = 13.0;
    let mut galley =
        painter.layout_no_wrap(label.to_owned(), egui::FontId::proportional(font), ink);
    let wanted = icon_size + gap + galley.size().x;
    if wanted > room {
        let text_room = (room - icon_size - gap).max(10.0);
        font = (font * text_room / galley.size().x).max(10.0);
        galley = painter.layout_no_wrap(label.to_owned(), egui::FontId::proportional(font), ink);
    }
    let total = icon_size + gap + galley.size().x;
    let start_x = rect.center().x - total / 2.0;
    let icon_rect = Rect::from_center_size(
        egui::pos2(start_x + icon_size / 2.0, rect.center().y),
        Vec2::splat(icon_size),
    );
    paint(painter, icon_rect, icon, ink, 1.7);
    painter.galley(
        egui::pos2(
            start_x + icon_size + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        ink,
    );
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(2.0, crate::theme::accent()),
            egui::StrokeKind::Inside,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let resp = with_tip(resp, tip);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp
}

fn with_tip(resp: Response, tip: &str) -> Response {
    if tip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tip)
    }
}
