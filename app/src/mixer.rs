//! The Audio Mixer's animated meters and faders, modelled on OBS's:
//!
//! - stereo meters on a -60..0 dBFS scale with green/yellow/red zones
//!   (OBS's -20 and -9 dB boundaries), peak bars with OBS's "fast" fall-off
//!   (20.5 dB/s), a brighter RMS ("magnitude") section with 300 ms
//!   integration, a peak-hold line, and a clip light that latches for 2 s;
//! - a fader on OBS's cubic curve (unity sits about three quarters along)
//!   whose handle glides to new values set by hotkeys, the remote API or a
//!   reset, grows under the pointer, and supports drag, Ctrl-drag for fine
//!   control, the scroll wheel (0.5 dB steps) and double-click to 0 dB;
//! - muting fades the meter to grey rather than snapping;
//! - horizontal strips (default) or OBS's vertical layout;
//! - strip chrome, header, footer and mute/solo/monitor buttons follow the
//!   selected shell's radii and spacing (see `theme::radius_sm`, `theme::gap`);
//! - [`strip`] draws the design's vertical channel card: name, M/S tags, fader
//!   with a dB scale, two 7 pt gradient meters and a dB/monitor footer.

use std::time::Instant;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};
use ferrous_audio::Levels;

use crate::theme;

pub const MIN_DB: f32 = -60.0;
/// OBS "fast" decay rate.
pub const DECAY_DB_PER_S: f32 = 20.53;
pub const HOLD_S: f32 = 1.5;
pub const CLIP_S: f32 = 2.0;
pub const RMS_TAU_S: f32 = 0.3;
pub const FADER_TAU_S: f32 = 0.07;
/// Highest fader gain (+6 dB).
pub const MAX_GAIN: f32 = 2.0;

pub fn lin_to_db(v: f32) -> f32 {
    if v <= 1e-7 {
        f32::NEG_INFINITY
    } else {
        20.0 * v.log10()
    }
}

pub fn db_to_lin(db: f32) -> f32 {
    if db == f32::NEG_INFINITY {
        0.0
    } else {
        10f32.powf(db / 20.0)
    }
}

/// Fader position (0..1) from gain, on OBS's cubic curve scaled to +6 dB.
pub fn gain_to_pos(gain: f32) -> f32 {
    (gain.clamp(0.0, MAX_GAIN) / MAX_GAIN).cbrt()
}

pub fn pos_to_gain(pos: f32) -> f32 {
    pos.clamp(0.0, 1.0).powi(3) * MAX_GAIN
}

/// Meter position (0..1) for a level in dB.
pub fn db_to_meter(db: f32) -> f32 {
    ((db - MIN_DB) / -MIN_DB).clamp(0.0, 1.0)
}

/// Displayed state of one channel strip, advanced every frame.
#[derive(Clone, Debug)]
pub struct Strip {
    pub peak: [f32; 2],
    pub rms: [f32; 2],
    pub hold: [f32; 2],
    hold_age: [f32; 2],
    clip_age: f32,
    /// Displayed fader position (0..1), eased toward the real value.
    pub fader: f32,
    dragging: bool,
    last: Option<Instant>,
}

impl Default for Strip {
    fn default() -> Self {
        Self {
            peak: [MIN_DB; 2],
            rms: [MIN_DB; 2],
            hold: [MIN_DB; 2],
            hold_age: [0.0; 2],
            clip_age: f32::INFINITY,
            fader: gain_to_pos(1.0),
            dragging: false,
            last: None,
        }
    }
}

impl Strip {
    /// Advance the ballistics by `dt` seconds with the levels measured since
    /// the last frame (`None`: no audio arrived, the meter falls).
    pub fn step(&mut self, levels: Option<Levels>, gain: f32, dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        for side in 0..2 {
            let (pk, rms) = match levels {
                Some(l) => (
                    lin_to_db(l.peak[side]).max(MIN_DB),
                    lin_to_db(l.rms[side]).max(MIN_DB),
                ),
                None => (MIN_DB, MIN_DB),
            };
            self.peak[side] = if pk >= self.peak[side] {
                pk
            } else {
                (self.peak[side] - DECAY_DB_PER_S * dt).max(pk)
            };
            let k = 1.0 - (-dt / RMS_TAU_S).exp();
            self.rms[side] += (rms - self.rms[side]) * k;
            self.hold_age[side] += dt;
            if self.peak[side] >= self.hold[side] {
                self.hold[side] = self.peak[side];
                self.hold_age[side] = 0.0;
            } else if self.hold_age[side] > HOLD_S {
                self.hold[side] = (self.hold[side] - DECAY_DB_PER_S * dt).max(self.peak[side]);
            }
            if let Some(l) = levels {
                if l.peak[side] >= 0.999 {
                    self.clip_age = 0.0;
                }
            }
        }
        self.clip_age += dt;
        let target = gain_to_pos(gain);
        if self.dragging {
            self.fader = target;
        } else {
            self.fader += (target - self.fader) * (1.0 - (-dt / FADER_TAU_S).exp());
            if (self.fader - target).abs() < 1e-4 {
                self.fader = target;
            }
        }
    }

    /// Advance using wall-clock time.
    pub fn tick(&mut self, levels: Option<Levels>, gain: f32) {
        let now = Instant::now();
        let dt = self.last.map(|t| (now - t).as_secs_f32()).unwrap_or(0.0);
        self.last = Some(now);
        self.step(levels, gain, dt);
    }

    pub fn clipping(&self) -> bool {
        self.clip_age < CLIP_S
    }

    /// Still moving: keep repainting.
    pub fn animating(&self, gain: f32) -> bool {
        (self.fader - gain_to_pos(gain)).abs() > 1e-4
            || self
                .peak
                .iter()
                .chain(&self.hold)
                .any(|v| *v > MIN_DB + 0.01)
            || self.clipping()
    }
}

// ------------------------------------------------------------------ drawing

/// Point along a meter or fader: `t` 0..1 from the low end, `u` 0..1 across.
fn along(rect: Rect, vertical: bool, t: f32, u: f32) -> Pos2 {
    if vertical {
        Pos2::new(
            rect.left() + u * rect.width(),
            rect.bottom() - t * rect.height(),
        )
    } else {
        Pos2::new(
            rect.left() + t * rect.width(),
            rect.top() + u * rect.height(),
        )
    }
}

fn span(rect: Rect, vertical: bool, t0: f32, t1: f32) -> Rect {
    Rect::from_two_pos(
        along(rect, vertical, t0, 0.0),
        along(rect, vertical, t1, 1.0),
    )
}

const ZONES: [(f32, f32); 3] = [(MIN_DB, -20.0), (-20.0, -9.0), (-9.0, 0.0)];

fn zone_color(i: usize) -> Color32 {
    if theme::patterns() {
        // Okabe–Ito: bluish green, yellow, vermillion. Distinct for the
        // common kinds of colour blindness, and the zones are hatched too.
        return [
            Color32::from_rgb(0x00, 0x9e, 0x73),
            Color32::from_rgb(0xf0, 0xe4, 0x42),
            Color32::from_rgb(0xd5, 0x5e, 0x00),
        ][i];
    }
    [theme::ok(), theme::warn(), theme::live()][i]
}

/// Diagonal hatching over `rect`, `step` points apart.
fn hatch(p: &egui::Painter, rect: Rect, step: f32) {
    let p = p.with_clip_rect(rect);
    let stroke = Stroke::new(1.0, Color32::from_black_alpha(120));
    let span = rect.width() + rect.height();
    let mut d = 0.0;
    while d < span {
        p.line_segment(
            [
                Pos2::new(rect.left() + d, rect.top()),
                Pos2::new(rect.left() + d - rect.height(), rect.bottom()),
            ],
            stroke,
        );
        d += step;
    }
}

fn grey(c: Color32, t: f32) -> Color32 {
    let g = ((c.r() as u32 + c.g() as u32 + c.b() as u32) / 3) as u8;
    lerp_color(c, Color32::from_gray(g / 2 + 40), t)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

/// Radius for a meter bar: the shell's small radius, capped so a 6 pt bar
/// keeps a clean pill end rather than bulging.
fn bar_radius(rect: Rect) -> f32 {
    theme::radius_sm().min(rect.width().min(rect.height()) * 0.5)
}

/// A slice of a meter bar. Only the ends of the bar itself are rounded, so the
/// slices stack into one continuous pill.
fn zone_fill(p: &egui::Painter, rect: Rect, vertical: bool, ta: f32, tb: f32, r: f32, c: Color32) {
    let r = r.round() as u8;
    let lo = if ta <= 1e-4 { r } else { 0 };
    let hi = if tb >= 1.0 - 1e-4 { r } else { 0 };
    let cr = if vertical {
        CornerRadius {
            nw: hi,
            ne: hi,
            sw: lo,
            se: lo,
        }
    } else {
        CornerRadius {
            nw: lo,
            ne: hi,
            sw: lo,
            se: hi,
        }
    };
    p.rect_filled(span(rect, vertical, ta, tb), cr, c);
}

/// One side of the meter.
#[allow(clippy::too_many_arguments)]
fn bar(
    p: &egui::Painter,
    rect: Rect,
    vertical: bool,
    peak: f32,
    rms: f32,
    hold: f32,
    mute_t: f32,
    active: bool,
) {
    let r = bar_radius(rect);
    p.rect_filled(rect, CornerRadius::from(r), theme::bg());
    for (i, (a, b)) in ZONES.iter().enumerate() {
        let c = grey(zone_color(i), mute_t);
        let (ta, tb) = (db_to_meter(*a), db_to_meter(*b));
        zone_fill(p, rect, vertical, ta, tb, r, c.linear_multiply(0.13));
        if !active {
            continue;
        }
        // Peak section (softer), then the RMS section (full brightness).
        let tp = db_to_meter(peak).min(tb);
        if tp > ta {
            zone_fill(p, rect, vertical, ta, tp, r, c.linear_multiply(0.62));
        }
        let tr = db_to_meter(rms).min(tb);
        if tr > ta {
            zone_fill(p, rect, vertical, ta, tr, r, c);
        }
    }
    if theme::patterns() {
        // Loud zones are marked by texture, not just colour: sparse hatching
        // for “getting loud”, dense for “too loud”.
        for (i, (a, b)) in ZONES.iter().enumerate().skip(1) {
            hatch(
                p,
                span(rect, vertical, db_to_meter(*a), db_to_meter(*b)),
                if i == 1 { 7.0 } else { 3.5 },
            );
        }
    }
    if active && hold > MIN_DB + 0.5 {
        let t = db_to_meter(hold);
        let c = grey(
            zone_color(if hold >= -9.0 {
                2
            } else if hold >= -20.0 {
                1
            } else {
                0
            }),
            mute_t,
        );
        let a = along(rect, vertical, t, 0.0);
        let b = along(rect, vertical, t, 1.0);
        let w = if vertical {
            Vec2::new(0.0, 1.0)
        } else {
            Vec2::new(1.0, 0.0)
        };
        p.line_segment([a - w, b - w], Stroke::new(2.0, c));
    }
}

/// Stereo meter with clip light, dB scale and a numeric peak readout. `rect`
/// covers bars, scale and readout.
pub fn meter(ui: &mut egui::Ui, rect: Rect, s: &Strip, vertical: bool, mute_t: f32, active: bool) {
    let p = ui.painter_at(rect.expand(2.0));
    let bar_w = 6.0;
    let gap = 2.0;
    let bars_w = bar_w * 2.0 + gap;
    let clip = 7.0;
    // Room for the numeric peak readout: above the bars when vertical, at the
    // end of the scale row when horizontal.
    let readout = 12.0;
    let (bars, clip_rect, scale_rect) = if vertical {
        let bars = Rect::from_min_max(
            Pos2::new(
                rect.left(),
                (rect.top() + readout + clip + 2.0).min(rect.bottom()),
            ),
            Pos2::new(rect.left() + bars_w, rect.bottom()),
        );
        let clip_rect = Rect::from_min_size(
            Pos2::new(rect.left(), rect.top() + readout),
            Vec2::new(bars_w, clip),
        );
        let scale_rect = Rect::from_min_max(
            Pos2::new(bars.right() + 2.0, bars.top()),
            Pos2::new(rect.right(), bars.bottom()),
        );
        (bars, clip_rect, scale_rect)
    } else {
        let bars = Rect::from_min_max(
            rect.min,
            Pos2::new(
                rect.right() - clip - 3.0,
                (rect.top() + bars_w).min(rect.bottom()),
            ),
        );
        let clip_rect = Rect::from_min_max(
            Pos2::new(bars.right() + 3.0, bars.top()),
            Pos2::new(rect.right(), bars.bottom()),
        );
        let scale_rect = Rect::from_min_max(
            Pos2::new(bars.left(), bars.bottom() + 1.0),
            Pos2::new(bars.right(), rect.bottom()),
        );
        (bars, clip_rect, scale_rect)
    };
    let (b0, b1) = if vertical {
        let w = (bars.width() - gap) / 2.0;
        (
            Rect::from_min_size(bars.min, Vec2::new(w, bars.height())),
            Rect::from_min_size(
                bars.min + Vec2::new(w + gap, 0.0),
                Vec2::new(w, bars.height()),
            ),
        )
    } else {
        let h = (bars.height() - gap) / 2.0;
        (
            Rect::from_min_size(bars.min, Vec2::new(bars.width(), h)),
            Rect::from_min_size(
                bars.min + Vec2::new(0.0, h + gap),
                Vec2::new(bars.width(), h),
            ),
        )
    };
    bar(
        &p, b0, vertical, s.peak[0], s.rms[0], s.hold[0], mute_t, active,
    );
    bar(
        &p, b1, vertical, s.peak[1], s.rms[1], s.hold[1], mute_t, active,
    );

    let clip_on = active && s.clipping();
    let pulse = if clip_on {
        0.75 + 0.25 * (ui.input(|i| i.time) as f32 * 8.0).sin()
    } else {
        0.0
    };
    p.rect_filled(
        clip_rect,
        CornerRadius::from(theme::radius_sm().min(clip_rect.height() * 0.5)),
        if clip_on {
            theme::live().linear_multiply(pulse)
        } else {
            theme::live().linear_multiply(0.12)
        },
    );

    // The numeric peak, in tabular figures so it doesn't jitter as it falls.
    let peak_font = theme::font_mono(10.0);
    let peak_db = s.peak[0].max(s.peak[1]).clamp(MIN_DB, 0.0);
    let peak_label = format!("{peak_db:.1}");
    // Only the horizontal layout has to know how much of the scale row the
    // readout takes; vertical strips give it a row of their own.
    let peak_w = if vertical {
        0.0
    } else {
        p.layout_no_wrap(peak_label.clone(), peak_font.clone(), theme::muted())
            .size()
            .x
    };
    if vertical {
        p.text(
            Pos2::new(rect.right(), rect.top() + 1.0),
            Align2::RIGHT_TOP,
            &peak_label,
            peak_font.clone(),
            theme::muted(),
        );
    }

    // Scale: ticks every 5 dB, labels every 10 (every 20 when cramped).
    let font = theme::font_mono(10.0);
    let len = if vertical {
        scale_rect.height()
    } else {
        scale_rect.width()
    };
    let label_step = if len < 160.0 { 20 } else { 10 };
    for db in (MIN_DB as i32..=0).step_by(5) {
        let t = db_to_meter(db as f32);
        let major = db % label_step == 0;
        if vertical {
            let y = bars.bottom() - t * bars.height();
            p.line_segment(
                [
                    Pos2::new(scale_rect.left(), y),
                    Pos2::new(scale_rect.left() + if major { 3.0 } else { 2.0 }, y),
                ],
                Stroke::new(1.0, theme::muted().linear_multiply(0.6)),
            );
            if major {
                p.text(
                    Pos2::new(scale_rect.right(), y),
                    Align2::RIGHT_CENTER,
                    db.abs().to_string(),
                    font.clone(),
                    theme::muted(),
                );
            }
        } else {
            let x = bars.left() + t * bars.width();
            p.line_segment(
                [
                    Pos2::new(x, scale_rect.top()),
                    Pos2::new(x, scale_rect.top() + if major { 3.0 } else { 2.0 }),
                ],
                Stroke::new(1.0, theme::muted().linear_multiply(0.6)),
            );
            // The right end of the row belongs to the peak readout.
            if major && x < rect.right() - peak_w - 8.0 {
                let align = if db == MIN_DB as i32 {
                    Align2::LEFT_TOP
                } else {
                    Align2::CENTER_TOP
                };
                p.text(
                    Pos2::new(x, scale_rect.top() + 3.0),
                    align,
                    db.to_string(),
                    font.clone(),
                    theme::muted(),
                );
            }
        }
    }
    if !vertical {
        p.text(
            Pos2::new(rect.right(), scale_rect.top() + 1.0),
            Align2::RIGHT_TOP,
            &peak_label,
            peak_font,
            theme::muted(),
        );
    }
}

/// What the fader did this frame.
pub struct FaderResponse {
    pub new_gain: Option<f32>,
    pub response: egui::Response,
}

/// The fader. `gain` is the channel's current linear gain.
pub fn fader(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    s: &mut Strip,
    gain: f32,
    vertical: bool,
    mute_t: f32,
) -> FaderResponse {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let mut new_gain = None;
    let len = if vertical {
        rect.height()
    } else {
        rect.width()
    };
    let handle = 14.0;
    let usable = (len - handle).max(1.0);
    let pos_at = |p: Pos2| -> f32 {
        if vertical {
            (rect.bottom() - handle / 2.0 - p.y) / usable
        } else {
            (p.x - rect.left() - handle / 2.0) / usable
        }
    };
    if resp.drag_started() {
        s.dragging = true;
    }
    if resp.dragged() {
        let fine = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let pos = if fine {
            let d = resp.drag_delta();
            s.fader + (if vertical { -d.y } else { d.x }) / usable * 0.2
        } else if let Some(p) = resp.interact_pointer_pos() {
            pos_at(p)
        } else {
            s.fader
        };
        let pos = pos.clamp(0.0, 1.0);
        s.fader = pos;
        new_gain = Some(pos_to_gain(pos));
    }
    if resp.drag_stopped() {
        s.dragging = false;
    }
    if resp.double_clicked() {
        s.dragging = false;
        new_gain = Some(1.0);
    } else if resp.clicked() && !s.dragging {
        if let Some(p) = resp.interact_pointer_pos() {
            new_gain = Some(pos_to_gain(pos_at(p)));
        }
    }
    if resp.hovered() {
        // One 0.5 dB step per wheel notch (raw events, not smoothed scrolling).
        let d: f32 = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } => {
                        Some(delta.y + if vertical { 0.0 } else { delta.x })
                    }
                    _ => None,
                })
                .sum()
        });
        if d.abs() > 1e-3 {
            let db = lin_to_db(gain).max(-96.0) + d.signum() * 0.5;
            let g = if db <= -95.0 {
                0.0
            } else {
                db_to_lin(db).min(MAX_GAIN)
            };
            new_gain = Some(g);
        }
    }
    if resp.has_focus() {
        // Keyboard: the arrows move 0.5 dB, Home returns to 0 dB. Without this a focused fader
        // could only be changed with the mouse.
        let (up, down, home) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Home),
            )
        });
        if up || down {
            let db = lin_to_db(gain).max(-96.0) + if up { 0.5 } else { -0.5 };
            new_gain = Some(if db <= -95.0 {
                0.0
            } else {
                db_to_lin(db).min(MAX_GAIN)
            });
        }
        if home {
            new_gain = Some(1.0);
        }
    }
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::Role::Slider);
        info.label = Some("Volume".into());
        info.value = Some(f64::from(lin_to_db(gain)));
        info
    });

    // Draw.
    let p = ui.painter_at(rect.expand(3.0));
    let hover_t =
        ui.ctx()
            .animate_bool_with_time(id.with("hover"), resp.hovered() || resp.dragged(), 0.12);
    let track_w = 4.0;
    let track_r = CornerRadius::from(theme::radius_sm().min(track_w * 0.5));
    let track = if vertical {
        Rect::from_center_size(rect.center(), Vec2::new(track_w, len - handle / 2.0))
    } else {
        Rect::from_center_size(rect.center(), Vec2::new(len - handle / 2.0, track_w))
    };
    // The design's `.fader` track is the hairline colour, not the panel fill:
    // it has to stay visible on the strip card as well as on a dock body.
    p.rect_filled(track, track_r, theme::border());
    let accent = grey(theme::accent(), mute_t);
    let c = |t: f32| {
        if vertical {
            Pos2::new(rect.center().x, rect.bottom() - handle / 2.0 - t * usable)
        } else {
            Pos2::new(rect.left() + handle / 2.0 + t * usable, rect.center().y)
        }
    };
    let hc = c(s.fader);
    let filled = if vertical {
        Rect::from_min_max(
            Pos2::new(track.left(), hc.y),
            Pos2::new(track.right(), track.bottom()),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(track.left(), track.top()),
            Pos2::new(hc.x, track.bottom()),
        )
    };
    p.rect_filled(filled, track_r, accent);
    // Unity (0 dB) notch.
    let u = c(gain_to_pos(1.0));
    let n = if vertical {
        Vec2::new(track_w / 2.0 + 4.0, 0.0)
    } else {
        Vec2::new(0.0, track_w / 2.0 + 4.0)
    };
    p.line_segment(
        [u - n, u + n],
        Stroke::new(1.0, theme::muted().linear_multiply(0.7)),
    );
    // Handle: 14×10, centred on the track, lifting a little under the pointer.
    let size = if vertical {
        Vec2::new(14.0, 10.0)
    } else {
        Vec2::new(10.0, 14.0)
    } * (1.0 + 0.12 * hover_t);
    let h = Rect::from_center_size(hc, size);
    let thumb_r = CornerRadius::same(4);
    p.rect_filled(
        h.translate(Vec2::new(0.0, 1.0 + hover_t)),
        thumb_r,
        Color32::from_black_alpha(90),
    );
    p.rect_filled(
        h,
        thumb_r,
        lerp_color(theme::surface(), theme::text(), 0.15 + 0.25 * hover_t),
    );
    p.rect_stroke(
        h,
        thumb_r,
        Stroke::new(
            1.0,
            lerp_color(theme::border(), theme::text(), 0.25 * hover_t),
        ),
        StrokeKind::Inside,
    );
    let grip = if vertical {
        Vec2::new(4.0, 0.0)
    } else {
        Vec2::new(0.0, 4.0)
    };
    p.line_segment([hc - grip, hc + grip], Stroke::new(1.0, theme::bg()));
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            CornerRadius::from(theme::radius_sm()),
            crate::widgets::focus_stroke(),
            StrokeKind::Inside,
        );
    }

    let resp = resp.on_hover_text_at_pointer(format!(
        "{}  ·  drag, Ctrl-drag for fine, scroll ±0.5 dB, double-click for 0 dB",
        fmt_db(gain)
    ));
    FaderResponse {
        new_gain,
        response: resp,
    }
}

pub fn fmt_db(gain: f32) -> String {
    let db = lin_to_db(gain);
    if db == f32::NEG_INFINITY || db < -95.0 {
        "-inf dB".into()
    } else {
        format!("{db:+.1} dB").replace("+0.0", "0.0")
    }
}

// ------------------------------------------------------------- strip chrome

/// Smallest and largest width one channel strip may take, so a narrow dock
/// still shows every control and a wide one doesn't stretch into emptiness.
pub const STRIP_MIN_W: f32 = 56.0;
pub const STRIP_MAX_W: f32 = 110.0;
/// Edge of a mute/solo/monitor button's square hit area.
pub const TOGGLE: f32 = 22.0;

/// Inside a strip card: 8 pt top/bottom, 7 pt left/right (the design's
/// `.strip` padding).
const STRIP_PAD: Vec2 = Vec2::new(7.0, 8.0);
/// Width of one of the two gradient meters and the gap between them (`.meter`).
const METER_W: f32 = 7.0;
const METER_GAP: f32 = 3.0;
/// Space between the header, fader and footer (`.strip` gap).
const STRIP_GAP: f32 = 7.0;
/// The dB readout and the device/monitor icon stack in the footer (`.db`,
/// `.dev`).
const FOOT_DB_H: f32 = 12.0;
const FOOT_ICON: f32 = 16.0;

/// Like [`line`], but wrapping to `rows` lines with an ellipsis instead of a
/// hard cut. The channel name uses two rows.
fn wrapped(
    ui: &egui::Ui,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::text::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap = egui::text::TextWrapping {
        max_width: max_w.max(1.0),
        max_rows: rows.max(1),
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// Width of one strip in the space available.
pub fn strip_width(available: f32) -> f32 {
    available.clamp(STRIP_MIN_W, STRIP_MAX_W)
}

/// The strip's fill and 1 pt outline, on the shell's shared small radius.
pub fn strip_chrome(p: &egui::Painter, rect: Rect) {
    let r = CornerRadius::from(theme::radius_sm());
    p.rect_filled(rect, r, theme::bg());
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, theme::line_soft()),
        StrokeKind::Inside,
    );
}

/// A square mute/solo/monitor button: `t` is how far it is switched on, so the
/// dock's mute crossfade still reads. The label is centred on both axes.
pub fn strip_toggle(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    label: &str,
    t: f32,
    colour: Color32,
) -> egui::Response {
    let side = TOGGLE.min(rect.width()).min(rect.height()).max(1.0);
    let rect = Rect::from_center_size(rect.center(), Vec2::splat(side));
    let resp = ui.interact(rect, id, Sense::click());
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(id.with("hover"), resp.hovered(), 0.1);
    let r = CornerRadius::from(theme::radius_sm().min(side * 0.5));
    let idle = theme::surface()
        .lerp_to_gamma(theme::surface().lerp_to_gamma(theme::text(), 0.08), hover_t);
    let t = t.clamp(0.0, 1.0);
    let p = ui.painter_at(rect.expand(1.0));
    p.rect_filled(rect, r, idle.lerp_to_gamma(colour, t));
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, theme::border().lerp_to_gamma(colour, t)),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.0),
        theme::muted()
            .lerp_to_gamma(theme::text(), hover_t)
            .lerp_to_gamma(theme::on(colour), t),
    );
    resp
}

/// Mute: idle surface, `theme::live()` when on.
pub fn mute_button(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    muted: bool,
    t: f32,
) -> egui::Response {
    strip_toggle(ui, rect, id, "M", t, theme::live()).on_hover_text(if muted {
        "Unmute"
    } else {
        "Mute"
    })
}

/// Solo: idle surface, `theme::warn()` when on.
pub fn solo_button(
    ui: &mut egui::Ui,
    rect: Rect,
    id: egui::Id,
    solo: bool,
    t: f32,
) -> egui::Response {
    strip_toggle(ui, rect, id, "S", t, theme::warn()).on_hover_text(if solo {
        "Unsolo"
    } else {
        "Solo"
    })
}

/// Monitoring on/off (🎧), lit in the accent while you can hear the channel.
pub fn monitor_button(ui: &mut egui::Ui, rect: Rect, id: egui::Id, mode: u8) -> egui::Response {
    let tip = match mode {
        1 => "Monitoring: monitor only (not in the output). Click to turn off.",
        2 => "Monitoring: on (you hear it, and it's in the output). Click to turn off.",
        _ => "Monitoring: off. Click to hear this channel through your monitoring device.",
    };
    strip_toggle(
        ui,
        rect,
        id,
        "🎧",
        if mode == 0 { 0.0 } else { 1.0 },
        theme::accent(),
    )
    .on_hover_text(tip)
}

// ---------------------------------------------------------------- channel cards

/// Everything one vertical channel strip needs to draw itself.
///
/// `app.rs` owns the audio channel and its [`Strip`] ballistics; this struct
/// borrows both for the frame. `id` must be stable and unique per channel:
/// `egui::Id::new(("strip", &channel.id))` is the usual choice.
pub struct StripState<'a> {
    /// Stable per-channel id. All the strip's controls derive their ids from it.
    pub id: egui::Id,
    /// Channel name, wrapped to at most two lines.
    pub name: &'a str,
    /// Linear gain, where 1.0 is 0 dB.
    pub gain: f32,
    pub muted: bool,
    pub solo: bool,
    /// 0 = off, 1 = monitor only, 2 = monitor and output.
    pub monitor: u8,
    /// Optional source/track colour dot in the header.
    pub colour: Option<Color32>,
    /// Mute crossfade 0..1 (`animate_bool`), so meters fade instead of snap.
    pub mute_t: f32,
    /// False when the channel has no device; meters stay dark and the name dims.
    pub active: bool,
    /// This strip's animated meters and fader, advanced by the app each frame.
    pub meter: &'a mut Strip,
}

/// What the user did in a strip this frame.
pub struct StripResponse {
    /// The whole strip (card): use for context menus.
    pub response: egui::Response,
    /// The fader's hit area: use for its own context menu.
    pub fader: egui::Response,
    /// A new linear gain from dragging, the wheel, keys or double-click.
    pub new_gain: Option<f32>,
    pub mute_clicked: bool,
    pub monitor_clicked: bool,
}

/// Gradient fill for one meter bar. The stops follow the same loudness zones as
/// [`meter`] (green up to -20 dB, yellow to -9 dB, red at the top) but are drawn
/// as one mesh so the bar reads as a continuous `.meter` gradient.
fn meter_gradient(p: &egui::Painter, rect: Rect, mute_t: f32) {
    let stops = [
        (0.0, theme::ok()),
        (0.58, theme::ok().lerp_to_gamma(theme::warn(), 0.55)),
        (0.80, theme::warn()),
        (1.0, theme::live()),
    ];
    let mut mesh = egui::Mesh::default();
    for (t, c) in stops {
        let y = rect.bottom() - t * rect.height();
        let c = grey(c, mute_t);
        mesh.colored_vertex(Pos2::new(rect.left(), y), c);
        mesh.colored_vertex(Pos2::new(rect.right(), y), c);
    }
    for i in 0..stops.len() - 1 {
        let b = (i as u32) * 2;
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b + 1, b + 3, b + 2);
    }
    p.add(egui::Shape::mesh(mesh));
}

/// One 7 pt gradient meter with a hold line. The bar is filled to its peak;
/// the app keeps advancing `peak`/`hold` in [`Strip::step`].
fn gradient_meter(p: &egui::Painter, rect: Rect, peak: f32, hold: f32, mute_t: f32, active: bool) {
    let r = CornerRadius::same(3);
    p.rect_filled(rect, r, theme::bg().lerp_to_gamma(theme::surface(), 0.22));
    let bar = rect.shrink(1.0);
    let level = if active { db_to_meter(peak) } else { 0.0 };
    if level > 0.0 && bar.height() > 1.0 {
        let fill = Rect::from_min_max(
            Pos2::new(bar.left(), bar.bottom() - level * bar.height()),
            bar.max,
        );
        meter_gradient(&p.with_clip_rect(fill), bar, mute_t);
    }
    if active && hold > MIN_DB + 0.5 && bar.height() > 1.0 {
        let y = bar.bottom() - db_to_meter(hold) * bar.height();
        let c = Color32::from_white_alpha(if mute_t > 0.5 { 80 } else { 165 });
        p.line_segment(
            [Pos2::new(bar.left(), y), Pos2::new(bar.right(), y)],
            Stroke::new(1.0, c),
        );
    }
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, theme::line_soft()),
        StrokeKind::Inside,
    );
}

/// dB scale beside the fader. Ticks sit on the fader's real cubic taper, so a
/// label stays next to the handle position that produces that level.
fn fader_scale(p: &egui::Painter, rect: Rect, colour: Color32) {
    const HANDLE: f32 = 14.0;
    let usable = (rect.height() - HANDLE).max(1.0);
    let y_of = |db: f32| rect.bottom() - HANDLE / 2.0 - gain_to_pos(db_to_lin(db)) * usable;
    let font = theme::font_mono(8.0);
    for db in [0.0, -6.0, -12.0, -20.0, -30.0, -40.0, -50.0, -60.0] {
        let y = y_of(db);
        p.line_segment(
            [Pos2::new(rect.right() - 3.0, y), Pos2::new(rect.right(), y)],
            Stroke::new(1.0, colour.linear_multiply(0.55)),
        );
    }
    // Label every 10 dB when there is room, every 20 dB on a short strip. The
    // labels are drawn after the ticks so they read cleanly.
    let labels: &[f32] = if usable >= 120.0 {
        &[0.0, -10.0, -20.0, -30.0, -40.0, -60.0]
    } else {
        &[0.0, -20.0, -40.0, -60.0]
    };
    for db in labels {
        p.text(
            Pos2::new(rect.right() - 5.0, y_of(*db)),
            Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            font.clone(),
            colour,
        );
    }
}

/// Draw one vertical channel strip in `rect` (the caller allocates the space) and
/// report what the user did. This is the integration point for `app.rs`.
///
/// Everything is painted with ordinary shapes: there is no extra pass, texture
/// or layer. A typical caller:
///
/// ```ignore
/// let r = mixer::strip(ui, rect, &mut mixer::StripState {
///     id: egui::Id::new(("strip", &ch.id)),
///     name: &name,
///     gain: ch.volume(),
///     muted: ch.muted(),
///     solo: is_soloed(&ch.id),
///     monitor: monitors.get(&ch.id).copied().unwrap_or(0),
///     colour: None,
///     mute_t,
///     active: ch.active(),
///     meter: st,
/// });
/// if let Some(g) = r.new_gain { set_volume.push((ch.id.clone(), g)); }
/// if r.mute_clicked { ch.set_muted(!ch.muted()); }
/// if r.monitor_clicked { toggle_monitor = Some(ch.id.clone()); }
/// r.response.context_menu(|ui| strip_menu(ui, ch, ...));
/// ```
pub fn strip(ui: &mut egui::Ui, rect: Rect, state: &mut StripState<'_>) -> StripResponse {
    let body = ui.interact(rect, state.id, Sense::click());
    let p = ui.painter_at(rect.expand(1.0));
    strip_chrome(&p, rect);

    let inner = rect.shrink2(STRIP_PAD);
    if inner.width() <= 2.0 || inner.height() <= 2.0 {
        return StripResponse {
            fader: body.clone(),
            response: body,
            new_gain: None,
            mute_clicked: false,
            monitor_clicked: false,
        };
    }

    let meter = &mut *state.meter;

    // Header: name (two lines at most) over the M/S tags.
    let dot_w = if state.colour.is_some() { 11.0 } else { 0.0 };
    let name_w = (inner.width() - dot_w).max(1.0);
    let name_colour = if state.active {
        theme::text()
    } else {
        theme::muted().linear_multiply(0.7)
    };
    let name = wrapped(
        ui,
        state.name,
        theme::font_display(11.0),
        name_colour,
        name_w,
        2,
    );
    let name_h = name.size().y.max(1.0);
    p.galley(inner.left_top(), name, name_colour);
    if let Some(c) = state.colour {
        let dot = Pos2::new(inner.right() - 3.0, inner.top() + 6.0);
        p.circle_filled(dot, 3.0, c);
        p.circle_stroke(
            dot,
            3.0,
            Stroke::new(1.0, theme::bg().lerp_to_gamma(c, 0.45)),
        );
    }

    let tag_y = inner.top() + name_h + 4.0;
    let tag = Vec2::splat(16.0);
    let m_rect = Rect::from_min_size(Pos2::new(inner.left(), tag_y), tag);
    let s_rect = m_rect.translate(Vec2::new(16.0 + 3.0, 0.0));
    let mute = mute_button(ui, m_rect, state.id.with("mute"), state.muted, state.mute_t);
    solo_button(
        ui,
        s_rect,
        state.id.with("solo"),
        state.solo,
        if state.solo { 1.0 } else { 0.0 },
    );
    let header_bottom = (tag_y + 16.0).min(inner.bottom());

    // Footer: dB readout over the device/monitor icon.
    let foot_h = FOOT_DB_H + 2.0 + FOOT_ICON;
    let footer_top = (inner.bottom() - foot_h).max(header_bottom + 20.0);
    let fader_bottom = (footer_top - STRIP_GAP).max(header_bottom + 1.0);
    let fader_top = (header_bottom + STRIP_GAP).min(fader_bottom - 1.0);
    let wrap = Rect::from_min_max(
        Pos2::new(inner.left(), fader_top),
        Pos2::new(inner.right(), fader_bottom),
    );

    // Faderwrap: scale / fader / two meters, exactly the design's `.faderwrap`.
    let pair_w = METER_W * 2.0 + METER_GAP;
    let show_scale = wrap.width() >= 62.0;
    let scale_w = if show_scale { 18.0 } else { 0.0 };
    let gap = if show_scale { 8.0 } else { 6.0 };
    let fader_w = (wrap.width() - scale_w - pair_w - gap).max(14.0);
    let fader_rect = Rect::from_min_size(
        Pos2::new(wrap.left() + scale_w, wrap.top()),
        Vec2::new(fader_w, wrap.height()),
    );
    if show_scale {
        let scale_rect = Rect::from_min_max(
            Pos2::new(wrap.left(), wrap.top()),
            Pos2::new(wrap.left() + scale_w, wrap.bottom()),
        );
        fader_scale(&p, scale_rect, theme::faint());
    }

    let meter_left = wrap.right() - pair_w;
    let clip_h = 4.0;
    let bar_h = (wrap.height() - clip_h).max(1.0);
    let clip_rect = Rect::from_min_size(Pos2::new(meter_left, wrap.top()), Vec2::new(pair_w, 3.0));
    let bar0 = Rect::from_min_size(
        Pos2::new(meter_left, wrap.top() + clip_h),
        Vec2::new(METER_W, bar_h),
    );
    let bar1 = bar0.translate(Vec2::new(METER_W + METER_GAP, 0.0));

    let clip_on = state.active && meter.clipping();
    let pulse = if clip_on {
        0.75 + 0.25 * (ui.input(|i| i.time) as f32 * 8.0).sin()
    } else {
        0.0
    };
    p.rect_filled(
        clip_rect,
        CornerRadius::same(1),
        if clip_on {
            theme::live().linear_multiply(pulse)
        } else {
            theme::live().linear_multiply(0.12)
        },
    );

    gradient_meter(
        &p,
        bar0,
        meter.peak[0],
        meter.hold[0],
        state.mute_t,
        state.active,
    );
    gradient_meter(
        &p,
        bar1,
        meter.peak[1],
        meter.hold[1],
        state.mute_t,
        state.active,
    );

    let f = fader(
        ui,
        fader_rect,
        state.id.with("fader"),
        meter,
        state.gain,
        true,
        state.mute_t,
    );

    // The dB number is mono and tabular; add the unit only when it fits the
    // narrowest strip.
    let db = lin_to_db(state.gain);
    let number = if db <= -95.0 {
        "-inf".to_owned()
    } else if db.abs() < 0.05 {
        "0.0".to_owned()
    } else {
        format!("{db:+.1}")
    };
    let long = format!("{number} dB");
    let db_font = theme::font_mono(9.5);
    let db_colour = if state.active {
        theme::muted()
    } else {
        theme::muted().linear_multiply(0.55)
    };
    let label = if p
        .layout_no_wrap(long.clone(), db_font.clone(), db_colour)
        .size()
        .x
        <= inner.width()
    {
        long
    } else {
        number
    };
    let db_g = wrapped(ui, &label, db_font, db_colour, inner.width(), 1);
    let db_rect = Rect::from_min_max(
        Pos2::new(inner.left(), footer_top),
        Pos2::new(inner.right(), footer_top + FOOT_DB_H),
    );
    p.galley(
        Pos2::new(
            db_rect.center().x - db_g.size().x * 0.5,
            db_rect.center().y - db_g.size().y * 0.5,
        ),
        db_g,
        db_colour,
    );
    let icon_row = Rect::from_min_max(
        Pos2::new(inner.left(), footer_top + FOOT_DB_H + 2.0),
        Pos2::new(inner.right(), footer_top + foot_h),
    );
    let mon_rect = Rect::from_center_size(icon_row.center(), Vec2::splat(FOOT_ICON));
    let monitor = monitor_button(ui, mon_rect, state.id.with("monitor"), state.monitor);

    StripResponse {
        response: body,
        fader: f.response,
        new_gain: f.new_gain,
        mute_clicked: mute.clicked(),
        monitor_clicked: monitor.clicked(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lv(peak: f32, rms: f32) -> Option<Levels> {
        Some(Levels {
            peak: [peak; 2],
            rms: [rms; 2],
        })
    }

    #[test]
    fn fader_curve_round_trips_and_unity_sits_high() {
        for g in [0.0, 0.01, 0.25, 1.0, 1.5, 2.0] {
            assert!((pos_to_gain(gain_to_pos(g)) - g).abs() < 1e-5);
        }
        let u = gain_to_pos(1.0);
        assert!((0.75..0.82).contains(&u), "{u}");
        // -20 dB is still well up the fader, like OBS.
        assert!(gain_to_pos(0.1) > 0.35);
    }

    #[test]
    fn peak_attacks_instantly_and_falls_at_obs_rate() {
        let mut s = Strip::default();
        s.step(lv(1.0, 0.5), 1.0, 1.0 / 60.0);
        assert!(s.peak[0].abs() < 0.01);
        // One second of silence: falls 20.5 dB (in 60 steps).
        for _ in 0..60 {
            s.step(None, 1.0, 1.0 / 60.0);
        }
        assert!((s.peak[0] + DECAY_DB_PER_S).abs() < 0.2, "{}", s.peak[0]);
    }

    #[test]
    fn hold_line_waits_then_falls() {
        let mut s = Strip::default();
        s.step(lv(0.5, 0.2), 1.0, 0.016);
        let h0 = s.hold[0];
        for _ in 0..80 {
            s.step(lv(0.01, 0.01), 1.0, 0.016); // 1.28 s < hold time
        }
        assert_eq!(s.hold[0], h0);
        for _ in 0..60 {
            s.step(lv(0.01, 0.01), 1.0, 0.016);
        }
        assert!(s.hold[0] < h0 - 5.0);
    }

    #[test]
    fn rms_integrates_over_300ms() {
        let mut s = Strip::default();
        let target = lin_to_db(0.5);
        for _ in 0..30 {
            s.step(lv(0.5, 0.5), 1.0, 0.01);
        }
        // After one time constant: 63% of the way from -60 dB.
        let expect = MIN_DB + (target - MIN_DB) * (1.0 - (-1f32).exp());
        assert!((s.rms[0] - expect).abs() < 0.1, "{} vs {expect}", s.rms[0]);
    }

    #[test]
    fn clip_light_latches_for_two_seconds() {
        let mut s = Strip::default();
        s.step(lv(1.0, 0.7), 1.0, 0.016);
        assert!(s.clipping());
        for _ in 0..19 {
            s.step(None, 1.0, 0.1);
        }
        assert!(s.clipping());
        s.step(None, 1.0, 0.2);
        assert!(!s.clipping());
    }

    #[test]
    fn fader_glides_to_external_changes() {
        let mut s = Strip::default();
        s.step(None, 0.0, 0.016); // e.g. a hotkey sets -inf
        assert!(s.fader > 0.5, "doesn't jump");
        for _ in 0..60 {
            s.step(None, 0.0, 0.016);
        }
        assert!(s.fader < 0.01, "arrives within a second: {}", s.fader);
    }

    #[test]
    fn strip_width_clamps_to_its_constants() {
        assert_eq!(strip_width(0.0), STRIP_MIN_W);
        assert_eq!(strip_width(-50.0), STRIP_MIN_W);
        assert_eq!(strip_width(1.0), STRIP_MIN_W);
        assert_eq!(strip_width(80.0), 80.0);
        assert_eq!(strip_width(STRIP_MAX_W + 40.0), STRIP_MAX_W);
        assert_eq!(strip_width(f32::INFINITY), STRIP_MAX_W);
    }

    #[test]
    fn fader_curve_extremes_and_unity_round_trip() {
        // 0 dB (gain 1.0) round-trips exactly through the curve.
        assert!((pos_to_gain(gain_to_pos(1.0)) - 1.0).abs() < 1e-6);

        // The ends of the travel map to the ends of the gain range.
        assert_eq!(gain_to_pos(0.0), 0.0);
        assert_eq!(gain_to_pos(MAX_GAIN), 1.0);
        assert_eq!(pos_to_gain(0.0), 0.0);
        assert_eq!(pos_to_gain(1.0), MAX_GAIN);

        // Out-of-range input clamps rather than wrapping around.
        assert_eq!(gain_to_pos(-1.0), 0.0);
        assert_eq!(gain_to_pos(MAX_GAIN * 2.0), 1.0);
        assert_eq!(pos_to_gain(-0.5), 0.0);
        assert_eq!(pos_to_gain(1.5), MAX_GAIN);
    }

    #[test]
    fn fmt_db_formats_unity_negative_and_silence() {
        assert_eq!(fmt_db(1.0), "0.0 dB");
        assert_eq!(fmt_db(0.5), "-6.0 dB");
        assert_eq!(fmt_db(0.0), "-inf dB");
    }
}
