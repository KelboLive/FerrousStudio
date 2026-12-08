//! The Audio Mixer's animated meters and faders, modelled on OBS's:
//!
//! - stereo meters on a -60..0 dBFS scale with the Qt shell's traffic-light ramp (green
//!   `#37e0a0` low, amber `#ffc04d` in the hot zone, red `#ff4d6d` at the top, blended rather than
//!   switched - see [`meter_colour`]), peak bars with OBS's "fast" fall-off
//!   (20.5 dB/s), a brighter RMS ("magnitude") section with 300 ms
//!   integration, a peak-hold line, and a clip light that latches for 2 s;
//! - a fader on OBS's cubic curve (unity sits about three quarters along)
//!   whose handle glides to new values set by hotkeys, the remote API or a
//!   reset, and supports drag, Ctrl-drag for fine control, the scroll wheel
//!   (0.5 dB steps) and double-click to 0 dB;
//! - muting fades the meter to grey rather than snapping;
//! - horizontal strips (default) or OBS's vertical layout;
//! - geometry, type and the four control states come from the shell's tokens
//!   (`theme::SPACE_*`, `theme::radius_control`/`radius_card`, `theme::TYPE_*`,
//!   `theme::hover_fill`/`pressed_fill`/`focus_ring`/`disabled` - see
//!   `docs/UI-POLISH.md`);
//! - [`strip`] draws the design's vertical channel card on one fixed grid: a
//!   one-line name row (whole name at body, then at micro, before any ellipsis),
//!   one 20 pt mute/solo/monitor row, a fixed-width fader column, a fixed dB scale
//!   column beside the meter, two 7 pt gradient meters and one right-aligned dB
//!   readout. Fixed rows and columns are what line every strip's fader up and keep
//!   the scale from reflowing while a meter moves;
//! - [`master_loudness`] draws the master's plain-language loudness verdict
//!   (`Loudness: on target`, `Loudness: 12 LU under target`, `… over target`,
//!   `no reading yet`), the ±1 LU target band with its notch, the target chip, the
//!   peaks warning and the limiter row; the raw INT/TP/LRA numbers live behind its
//!   `Details` header.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};
use ferrous_audio::{Levels, LoudnessSnapshot, Mixer};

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
    /// Peak and RMS as painted by the previous draw: [`Strip::needs_frame`] compares the ballistics
    /// against these, so a strip only asks for a frame when its pixels would actually differ.
    prev_peak: [f32; 2],
    prev_rms: [f32; 2],
    /// Painted since the last [`Strip::step`] (set by the drawing code, consumed by `step`).
    painted: bool,
    /// It was on screen when the ballistics last advanced. A strip nobody draws (a collapsed group)
    /// must not keep the window awake while its model settles.
    shown: bool,
    /// The meter bar's painted length, in points, along its axis (0 = never drawn).
    bar_px: f32,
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
            prev_peak: [MIN_DB; 2],
            prev_rms: [MIN_DB; 2],
            painted: false,
            shown: false,
            bar_px: 0.0,
        }
    }
}

impl Strip {
    /// Advance the ballistics by `dt` seconds with the levels measured since
    /// the last frame (`None`: no audio arrived, the meter falls).
    pub fn step(&mut self, levels: Option<Levels>, gain: f32, dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        // Was this strip drawn since the last step? Only then can it ask for the next frame.
        self.shown = std::mem::take(&mut self.painted);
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
        // These are what the draw after this step will paint, so the next step can compare
        // against the pixels the user actually saw.
        self.prev_peak = self.peak;
        self.prev_rms = self.rms;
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

    /// Records that this strip was just drawn, with a meter bar `bar_px` points long along its
    /// axis. Called by the two drawing paths ([`meter`] and [`strip`]) and by the tests.
    fn note_painted(&mut self, bar_px: f32) {
        self.painted = true;
        self.bar_px = bar_px;
    }

    /// The smallest peak (or RMS) change that is worth a repaint: half a dB, but never less than
    /// one painted pixel of the bar. The default horizontal meter is a few hundred points long for
    /// the whole 60 dB scale, where 0.5 dB is already several pixels; a very short bar needs more.
    fn move_threshold(&self) -> f32 {
        if self.bar_px >= 2.0 {
            (-MIN_DB / self.bar_px).max(0.5)
        } else {
            0.5
        }
    }

    /// The next frame would paint something different: a bar moved at least [`move_threshold`] dB,
    /// a hold line is falling, the clip light is pulsing or the fader is still easing.
    ///
    /// A settled meter answers `false`, which is what lets the window sleep with the mixer open:
    /// while every strip says no, `mixer_dock` arms no timer at all. Audio starting again is caught
    /// by [`MeterWake`], not by polling here.
    pub fn needs_frame(&self, gain: f32) -> bool {
        // Nothing drew this strip last pass: there is no pixel to keep current.
        if !self.shown {
            return false;
        }
        let moved = self.move_threshold();
        (0..2).any(|s| {
            (self.peak[s] - self.prev_peak[s]).abs() >= moved
                || (self.rms[s] - self.prev_rms[s]).abs() >= moved
                // The hold line is still above the (falling) bar.
                || self.hold[s] > self.peak[s] + 0.01
        }) || self.clipping()
            || (self.fader - gain_to_pos(gain)).abs() > 1e-4
    }
}

// ------------------------------------------------------------------ edge wake

/// What the shell is doing with the meter, as the edge wake needs to know it (see [`MeterWake`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MeterMode {
    /// No mixer meter is on screen: the dock is closed (or behind another tab) or the window is
    /// minimised/occluded. Ask for nothing.
    Off,
    /// The meters are settled: wake the UI the moment one would move.
    Settled,
    /// The UI is animating the meters itself and has armed its own wake: stand down so the two
    /// clocks cannot add up.
    Animating,
}

/// How often the wake thread samples the channels. It is a wake, not a frame: while the dock is off
/// screen this costs one atomic load per poll, and while settled one atomic per channel.
const WAKE_POLL: Duration = Duration::from_millis(40);

/// dB a channel's peak must move before it is worth waking the window (the same rule as
/// [`Strip::needs_frame`]; the small layout's pixel floor is not needed for a wake).
const WAKE_MOVE_DB: f32 = 0.5;

/// The mixer meter's edge wake: one repaint when a bar that was still starts moving.
///
/// The meters no longer poll. [`Strip::needs_frame`] lets a settled mixer arm no timer at all, so
/// something has to notice the first sound after a quiet minute, and it has to notice it in well
/// under a frame. The clean hook would be an audio-thread callback, but `crates/ferrous-audio` has
/// no notifier and is outside this lane; a 250 ms probe in `mixer_dock` is the documented fallback
/// and the audit derives ~1.2 % GPU from it (four whole-window presents a second), which does not
/// pass the 0.25 % idle gate.
///
/// So this thread does what the pointer already does for the cursor: it samples each channel's
/// post-fader peak (one atomic) 25 times a second and calls `request_repaint` **only** when the dB
/// value differs by >= 0.5 from the last one it woke for. That is exactly the transition
/// [`Strip::needs_frame`] would paint, and it is edge-triggered: a settled mixer with no sound asks
/// for nothing, and the first chunk of audio wakes one frame, which then hands over to the
/// strip gate (33 ms) for as long as the bar keeps moving.
///
/// It follows the shell's state through [`MeterMode`]: `Off` outside the mixer dock (the dock's
/// content is only drawn when it is actually on screen), `Animating` while the UI already has its
/// own wake armed, `Settled` in between — the only state that requests.
pub struct MeterWake {
    mode: AtomicU8,
}

impl MeterWake {
    /// Starts the wake thread. It exits on its own once the app drops the returned handle.
    pub fn spawn(ctx: egui::Context, mixer: Arc<Mixer>) -> Arc<Self> {
        let wake = Arc::new(Self {
            mode: AtomicU8::new(MeterMode::Off as u8),
        });
        let weak = Arc::downgrade(&wake);
        let mixer = Arc::downgrade(&mixer);
        let _ = std::thread::Builder::new()
            .name("ferrous-meter-wake".into())
            .spawn(move || {
                // The dB the last wake was asked for, per channel: the edge lives here.
                let mut last: HashMap<String, f32> = HashMap::new();
                loop {
                    std::thread::sleep(WAKE_POLL);
                    let Some(wake) = weak.upgrade() else { return };
                    match wake.mode() {
                        MeterMode::Off => {
                            // Off screen: nothing to compare against, and nothing was woken.
                            last.clear();
                            continue;
                        }
                        mode => {
                            let Some(mixer) = mixer.upgrade() else { return };
                            let channels = mixer.channels();
                            last.retain(|id, _| channels.iter().any(|c| &c.id == id));
                            let mut moved = false;
                            for ch in &channels {
                                let db = lin_to_db(ch.peak()).max(MIN_DB);
                                match last.get(&ch.id) {
                                    Some(prev) if (prev - db).abs() < WAKE_MOVE_DB => {}
                                    _ => {
                                        last.insert(ch.id.clone(), db);
                                        moved = true;
                                    }
                                }
                            }
                            if moved && mode == MeterMode::Settled {
                                ctx.request_repaint();
                            }
                        }
                    }
                }
            });
        wake
    }

    /// What the shell is doing with the meter this frame (one call per frame, after the docks drew).
    pub fn set_mode(&self, mode: MeterMode) {
        self.mode.store(mode as u8, Ordering::Relaxed);
    }

    fn mode(&self) -> MeterMode {
        match self.mode.load(Ordering::Relaxed) {
            1 => MeterMode::Settled,
            2 => MeterMode::Animating,
            _ => MeterMode::Off,
        }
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

/// The Qt meter's traffic-light ramp, bottom to top, as fractions of the bar: the owner's stop
/// table from `ui-qt/ChannelStrip.qml:770-775`. Consecutive stops of the same colour are the flat
/// zones; a gap between different colours **is** the blend (0.58→0.66 green→amber, 0.82→0.90
/// amber→red). There is no border anywhere between zones.
const RAMP: [f32; 6] = [0.00, 0.58, 0.66, 0.82, 0.90, 1.00];

/// The colour of ramp stop `i`: green below the amber point, amber in the hot zone, red at the top.
fn ramp_stop_colour(i: usize) -> Color32 {
    let i = i.min(RAMP.len() - 1);
    if theme::patterns() {
        // Okabe–Ito: the same three positions with hues that stay apart for the common kinds of
        // colour blindness; the hot zones are hatched as well (see `bar`).
        return [
            Color32::from_rgb(0x00, 0x9e, 0x73),
            Color32::from_rgb(0x00, 0x9e, 0x73),
            Color32::from_rgb(0xf0, 0xe4, 0x42),
            Color32::from_rgb(0xf0, 0xe4, 0x42),
            Color32::from_rgb(0xd5, 0x5e, 0x00),
            Color32::from_rgb(0xd5, 0x5e, 0x00),
        ][i];
    }
    match i {
        0 | 1 => theme::meter_good(),
        2 | 3 => theme::meter_warn(),
        _ => theme::meter_bad(),
    }
}

/// The meter fill's colour at `fraction` of the bar, 0 = bottom of the scale: the Qt ramp,
/// piecewise-linearly interpolated between the six stops in sRGB (Qt's `Gradient` interpolates in
/// sRGB, so the blend is not one of egui's linear-space vertex blends).
pub fn meter_colour(fraction: f32) -> Color32 {
    let t = fraction.clamp(0.0, 1.0);
    for i in 1..RAMP.len() {
        let (a, b) = (RAMP[i - 1], RAMP[i]);
        if t <= b || i + 1 == RAMP.len() {
            let k = if b > a {
                ((t - a) / (b - a)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            return lerp_color(ramp_stop_colour(i - 1), ramp_stop_colour(i), k);
        }
    }
    ramp_stop_colour(RAMP.len() - 1)
}

/// Which ramp zone a level is *in*, at the start of each solid colour: amber from ramp 0.66
/// (**-20.4 dBFS**), red from ramp 0.90 (**-6.0 dBFS**). Only for the solid secondary cues (the
/// hold tick, the dim scale and the hatching); the fill itself is the continuous [`meter_colour`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)] // public zone API and its tests; the hold tick is now one dark token for all zones
pub enum Zone {
    Good,
    Warn,
    Bad,
}

#[allow(dead_code)]
pub fn meter_zone(db: f32) -> Zone {
    let t = db_to_meter(db);
    if t >= RAMP[4] {
        Zone::Bad
    } else if t >= RAMP[2] {
        Zone::Warn
    } else {
        Zone::Good
    }
}

/// A zone's solid colour, for cues that must not blend into the ramp.
#[allow(dead_code)]
pub fn zone_colour(zone: Zone) -> Color32 {
    match zone {
        Zone::Good => ramp_stop_colour(0),
        Zone::Warn => ramp_stop_colour(2),
        Zone::Bad => ramp_stop_colour(4),
    }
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
    // The unlit scale is the same ramp dimmed: one band per stop segment (the wells are only a
    // few points tall, so the blends there read as a tint rather than a gradient).
    for w in 1..RAMP.len() {
        let (a, b) = (RAMP[w - 1], RAMP[w]);
        let c = grey(meter_colour((a + b) * 0.5), mute_t).linear_multiply(0.13);
        zone_fill(p, rect, vertical, a, b, r, c);
    }
    if active {
        // Peak section (softer), then the RMS section (full brightness), both the continuous ramp.
        let tp = db_to_meter(peak).min(1.0);
        if tp > 0.0 {
            draw_ramp(p, rect, vertical, 0.0, tp, 0.62, mute_t, r, false);
        }
        let tr = db_to_meter(rms).min(1.0);
        if tr > 0.0 {
            draw_ramp(p, rect, vertical, 0.0, tr, 1.0, mute_t, r, false);
        }
    }
    if theme::patterns() {
        // Hot zones are marked by texture, not just colour: sparse hatching
        // for “getting loud”, dense for “too loud”. The zones are the ramp's.
        for (i, (a, b)) in [(RAMP[2], RAMP[4]), (RAMP[4], 1.0)].iter().enumerate() {
            hatch(
                p,
                span(rect, vertical, *a, *b),
                if i == 0 { 7.0 } else { 3.5 },
            );
        }
    }
    if active && hold > MIN_DB + 0.5 {
        let t = db_to_meter(hold);
        // A solid colour, never a band of the ramp: the tick is the second cue that survives the
        // green→amber→red blend.
        let c = theme::peak_hold_tick();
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
    theme::radius_control().min(rect.width().min(rect.height()) * 0.5)
}

/// A slice of a meter bar. Only the ends of the bar itself are rounded, so the
/// slices stack into one continuous pill.
fn zone_fill(p: &egui::Painter, rect: Rect, vertical: bool, ta: f32, tb: f32, r: f32, c: Color32) {
    let lo = if ta <= 1e-4 { r } else { 0.0 };
    let hi = if tb >= 1.0 - 1e-4 { r } else { 0.0 };
    slice(p, rect, vertical, ta, tb, lo, hi, c);
}

/// One slice of a bar from `ta` to `tb` of its length, with the end radii along its axis `lo`/`hi`
/// given explicitly (0 = square). The meter's fill is one of these per band of the ramp.
#[allow(clippy::too_many_arguments)]
fn slice(
    p: &egui::Painter,
    rect: Rect,
    vertical: bool,
    ta: f32,
    tb: f32,
    lo: f32,
    hi: f32,
    c: Color32,
) {
    let (lo, hi) = (lo.round() as u8, hi.round() as u8);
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

/// The bands [`draw_ramp`] paints for `[t0, t1]` of a bar `len_px` points long: one flat band per
/// ramp segment, subdivided to roughly one per 4 points across a blend (never fewer than two). A
/// flat zone stays one band, so a dim scale costs five rectangles, not a mesh.
fn ramp_bands(t0: f32, t1: f32, len_px: f32, mut band: impl FnMut(f32, f32)) {
    let lo = t0.min(t1).clamp(0.0, 1.0);
    let hi = t0.max(t1).clamp(0.0, 1.0);
    if hi - lo <= 0.0 {
        return;
    }
    for w in 1..RAMP.len() {
        let (a, b) = (RAMP[w - 1], RAMP[w]);
        let (s, e) = (a.max(lo), b.min(hi));
        if e <= s {
            continue;
        }
        let blend = ramp_stop_colour(w - 1) != ramp_stop_colour(w);
        let n = if blend {
            (((e - s) * len_px / 4.0).ceil() as usize).clamp(2, 24)
        } else {
            1
        };
        for k in 0..n {
            let u = s + (e - s) * (k as f32 / n as f32);
            let v = s + (e - s) * ((k + 1) as f32 / n as f32);
            band(u, v);
        }
    }
}

/// Paints `[t0, t1]` of a bar as the Qt traffic-light ramp, in flat bands sampled from
/// [`meter_colour`].
///
/// Flat bands rather than one vertex-coloured mesh: egui interpolates vertex colours in *linear*
/// space while Qt's `Gradient` interpolates in sRGB, so bands of a few points keep the identical
/// blend. There are at least two bands across each blend, so a 14 point horizontal meter still
/// shows green→amber→red instead of three flat rectangles.
#[allow(clippy::too_many_arguments)]
fn draw_ramp(
    p: &egui::Painter,
    rect: Rect,
    vertical: bool,
    t0: f32,
    t1: f32,
    alpha: f32,
    mute_t: f32,
    radius: f32,
    round_tip: bool,
) {
    let len = if vertical {
        rect.height()
    } else {
        rect.width()
    };
    ramp_bands(t0, t1, len, |lo, hi| {
        let round_lo = if lo <= 1e-6 { radius } else { 0.0 };
        let round_hi = if hi >= 1.0 - 1e-6 || (round_tip && (hi - t1).abs() <= 1e-6) {
            radius
        } else {
            0.0
        };
        let c = grey(meter_colour((lo + hi) * 0.5), mute_t).linear_multiply(alpha);
        slice(p, rect, vertical, lo, hi, round_lo, round_hi, c);
    });
}

/// Fixed width of the horizontal meter's peak readout column. It is reserved whether
/// the number is `-60.0`, `-9.0` or `-inf`, so the dB scale never reflows while a
/// meter moves.
const METER_READOUT_W: f32 = 32.0;

/// Where [`meter`] paints, given the rect the caller allocated.
#[derive(Clone, Copy, Debug)]
struct MeterLayout {
    /// The two bars together (the scale's domain).
    bars: Rect,
    /// The clip lamp. In the horizontal layout it is the right-hand end cap; vertical,
    /// it is the strip above the bars.
    clip: Rect,
    /// The dB scale's ticks and labels.
    scale: Rect,
    /// The numeric peak's reserved column.
    readout: Rect,
    b0: Rect,
    b1: Rect,
}

/// The meter's geometry: a pure function of the allocated rect, so the scale and the
/// readout can be tested without a UI.
fn meter_layout(rect: Rect, vertical: bool) -> MeterLayout {
    let bar_w = if vertical { 6.0 } else { 4.0 };
    let gap = 2.0;
    let stack = bar_w * 2.0 + gap;
    let (bars, clip, scale, readout) = if vertical {
        let readout =
            Rect::from_min_max(rect.min, Pos2::new(rect.right(), rect.top() + STRIP_DB_H));
        let clip = Rect::from_min_size(
            Pos2::new(rect.left(), readout.bottom() + GAP_XS),
            Vec2::new(stack, 7.0),
        );
        let bars = Rect::from_min_max(
            Pos2::new(rect.left(), clip.bottom() + GAP_XS),
            Pos2::new(rect.left() + stack, rect.bottom()),
        );
        let scale = Rect::from_min_max(
            Pos2::new(bars.right() + GAP_XS, bars.top()),
            Pos2::new(rect.right(), bars.bottom()),
        );
        (bars, clip, scale, readout)
    } else {
        let readout = Rect::from_min_max(
            Pos2::new(rect.right() - METER_READOUT_W, rect.top()),
            Pos2::new(rect.right(), rect.top() + stack),
        );
        let clip = Rect::from_min_max(
            Pos2::new(readout.left() - GAP_XS - 7.0, rect.top()),
            Pos2::new(readout.left() - GAP_XS, rect.top() + stack),
        );
        let bars = Rect::from_min_max(
            rect.min,
            Pos2::new(
                (clip.left() - GAP_XS).max(rect.left() + 1.0),
                rect.top() + stack,
            ),
        );
        let scale = Rect::from_min_max(
            Pos2::new(bars.left(), bars.bottom() + GAP_XS),
            Pos2::new(bars.right(), rect.bottom()),
        );
        (bars, clip, scale, readout)
    };
    let (b0, b1) = if vertical {
        let w = ((bars.width() - gap) / 2.0).max(1.0);
        (
            Rect::from_min_size(bars.min, Vec2::new(w, bars.height())),
            Rect::from_min_size(
                bars.min + Vec2::new(w + gap, 0.0),
                Vec2::new(w, bars.height()),
            ),
        )
    } else {
        let h = ((bars.height() - gap) / 2.0).max(1.0);
        (
            Rect::from_min_size(bars.min, Vec2::new(bars.width(), h)),
            Rect::from_min_size(
                bars.min + Vec2::new(0.0, h + gap),
                Vec2::new(bars.width(), h),
            ),
        )
    };
    MeterLayout {
        bars,
        clip,
        scale,
        readout,
        b0,
        b1,
    }
}

/// The numeric peak as text: one decimal, or `-inf` at the display floor (a peak at
/// -60 dBFS is digital silence, not a measured -60.0).
fn peak_text(db: f32) -> String {
    if db <= MIN_DB + 0.05 {
        "-inf".to_owned()
    } else {
        format!("{db:.1}")
    }
}

/// Stereo meter with clip light, dB scale and a numeric peak readout. `rect`
/// covers bars, scale and readout.
pub fn meter(
    ui: &mut egui::Ui,
    rect: Rect,
    s: &mut Strip,
    vertical: bool,
    mute_t: f32,
    active: bool,
) {
    let p = ui.painter_at(rect.expand(2.0));
    let m = meter_layout(rect, vertical);
    bar(
        &p, m.b0, vertical, s.peak[0], s.rms[0], s.hold[0], mute_t, active,
    );
    bar(
        &p, m.b1, vertical, s.peak[1], s.rms[1], s.hold[1], mute_t, active,
    );
    // This is what the meter now shows: `needs_frame` measures the next change against it.
    s.note_painted(if vertical {
        m.bars.height()
    } else {
        m.bars.width()
    });

    let clip_on = active && s.clipping();
    let pulse = if clip_on {
        0.75 + 0.25 * (ui.input(|i| i.time) as f32 * 8.0).sin()
    } else {
        0.0
    };
    p.rect_filled(
        m.clip,
        CornerRadius::from(bar_radius(m.clip)),
        if clip_on {
            theme::live().linear_multiply(pulse)
        } else {
            theme::live().linear_multiply(0.12)
        },
    );
    if clip_on && theme::patterns() {
        hatch(&p, m.clip.shrink(1.0), 3.0);
    }

    // The numeric peak, in tabular figures so it doesn't jitter as it falls.
    let peak_db = s.peak[0].max(s.peak[1]).clamp(MIN_DB, 0.0);
    p.text(
        Pos2::new(m.readout.right(), m.readout.center().y),
        Align2::RIGHT_CENTER,
        peak_text(peak_db),
        theme::font_mono(theme::TYPE_MICRO),
        theme::muted(),
    );

    // Scale: ticks every 5 dB, labels every 10 (every 20 when cramped). Labels sit a
    // fixed 4 pt below (or right of) the bars, and the last one is right-aligned to the
    // end of the scale so it cannot run past the meter or into the readout column.
    let font = theme::font_mono(theme::TYPE_MICRO);
    let len = if vertical {
        m.scale.height()
    } else {
        m.scale.width()
    };
    let label_step = if len < 160.0 { 20 } else { 10 };
    for db in (MIN_DB as i32..=0).step_by(5) {
        let t = db_to_meter(db as f32);
        let major = db % label_step == 0;
        if vertical {
            let y = m.bars.bottom() - t * m.bars.height();
            p.line_segment(
                [
                    Pos2::new(m.scale.left(), y),
                    Pos2::new(m.scale.left() + if major { 3.0 } else { 2.0 }, y),
                ],
                Stroke::new(1.0, theme::muted().linear_multiply(0.6)),
            );
            if major {
                p.text(
                    Pos2::new(m.scale.right(), y),
                    Align2::RIGHT_CENTER,
                    scale_label(db as f32),
                    font.clone(),
                    theme::muted(),
                );
            }
        } else {
            let x = m.bars.left() + t * m.bars.width();
            p.line_segment(
                [
                    Pos2::new(x, m.scale.top()),
                    Pos2::new(x, m.scale.top() + if major { 3.0 } else { 2.0 }),
                ],
                Stroke::new(1.0, theme::muted().linear_multiply(0.6)),
            );
            if major {
                let (pos, align) = if db == MIN_DB as i32 {
                    (Pos2::new(m.bars.left(), m.scale.top()), Align2::LEFT_TOP)
                } else if db == 0 {
                    (Pos2::new(m.bars.right(), m.scale.top()), Align2::RIGHT_TOP)
                } else {
                    (Pos2::new(x, m.scale.top()), Align2::CENTER_TOP)
                };
                p.text(
                    pos,
                    align,
                    scale_label(db as f32),
                    font.clone(),
                    theme::muted(),
                );
            }
        }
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
    let track_r = CornerRadius::from(theme::radius_control().min(track_w * 0.5));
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
    // Handle: one fixed 14×10 size in every strip (it does not grow under the pointer,
    // so neighbouring faders never look like different controls). Hover is the thumb's
    // own fill lifted 6 %, pressed 2 % further; a disabled fader is 40 %.
    let size = if vertical {
        Vec2::new(14.0, 10.0)
    } else {
        Vec2::new(10.0, 14.0)
    };
    let h = Rect::from_center_size(hc, size);
    let thumb_r = CornerRadius::from(theme::radius_control().min(5.0));
    let enabled = ui.is_enabled();
    let base = lerp_color(theme::surface(), theme::text(), 0.15);
    let fill = if resp.is_pointer_button_down_on() {
        base.lerp_to_gamma(theme::text(), 0.12)
    } else {
        base.lerp_to_gamma(theme::text(), 0.06 * hover_t)
    };
    p.rect_filled(
        h.translate(Vec2::new(0.0, 1.0)),
        thumb_r,
        Color32::from_black_alpha(90),
    );
    p.rect_filled(
        h,
        thumb_r,
        if enabled { fill } else { theme::disabled(fill) },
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
            CornerRadius::from(theme::radius_control()),
            theme::focus_ring(),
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

// ------------------------------------------------------------------ loudness
//
// The master strip speaks about loudness in plain words first and numbers
// second, the same semantics as the Qt shell's mixer (docs/wip/ui-parity/
// AUDIO-MASTER-LIMITER.md §5): the verdict is derived from the engine's
// integrated reading, an absent or stale reading is `no reading yet` and never
// a fabricated "on target", and INT/TP/LRA keep their engine names only inside
// the Details section, under human labels.
//
// The block is self-contained so the mixer dock's wiring is one call:
// `mixer::loudness::master_loudness(ui, reading, clock)`. `allow(dead_code)` is
// temporary: the call site is in `app.rs` (owned by the main session), so until
// that one line lands this is a complete but unreferenced widget.
#[allow(dead_code)]
/// The master limiter reduction bar's full scale, in dB. The Qt shell uses 12 dB
/// (`ui-qt/mixerbridge.h`: `kLimiterFullScaleDb`), and the audio crate's limiter reports its
/// measured reduction in dB with no ceiling of its own.
pub const LIMITER_FULL_SCALE_DB: f32 = 12.0;

/// How far a change must move the reduction before another frame is worth drawing. Matches the
/// meter's demand-driven gate: a settled limiter arms nothing.
pub const LIMITER_WAKE_STEP_DB: f32 = 0.01;

/// The lit fraction of the limiter bar: `0..=1`, clamped beyond full scale.
pub fn limiter_fraction(reduction_db: f32) -> f32 {
    (reduction_db.max(0.0) / LIMITER_FULL_SCALE_DB).clamp(0.0, 1.0)
}

/// One point of the warn → live ramp. The lit bar's own left edge is the meter's warm amber
/// (`#ffc04d`, the Qt `mockWarn`) and its right edge the meter's red (`#ff4d6d`, `mockLive`); this
/// is the same sRGB blend rule the meter uses, not two flat rectangles. The row paints it with
/// `theme::gradient_rect`; this function pins the endpoints for the tests.
#[allow(dead_code)]
pub fn limiter_ramp_colour(t: f32) -> Color32 {
    theme::meter_warn().lerp_to_gamma(theme::meter_bad(), t.clamp(0.0, 1.0))
}

/// The reduction as speech: `Limiter, 3.2 dB of reduction`, `Limiter, 0.0 dB of reduction`.
pub fn limiter_sentence(reduction_db: f32) -> String {
    format!("Limiter, {:.1} dB of reduction", reduction_db.max(0.0))
}

/// Whether a redraw is worth requesting: only while the reduction is actually moving.
pub fn limiter_needs_frame(previous: f32, current: f32) -> bool {
    (previous - current).abs() > LIMITER_WAKE_STEP_DB
}

/// The master limiter row: `LIMITER` and the current reduction together on one line,
/// a 4 px well with the lit warn→live part below. `master_loudness_with` calls it under
/// the loudness verdict; the classic shell has no separate master fader row, so this is
/// the master block's limiter row.
///
/// The row is 20 pt tall - the same key height as the strip's controls - and sits 8 pt under the
/// block above it. Only the well and the type were polished; the fraction, the ramp and the
/// demand-driven repaint are the measured ones.
fn limiter_row(ui: &mut egui::Ui, reduction_db: f32, threshold_db: f32) {
    let reduction = reduction_db.max(0.0);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), STRIP_CONTROL_H),
        Sense::hover(),
    );
    let p = ui.painter_at(rect.expand(1.0));
    let font = theme::font_mono(theme::TYPE_MICRO);
    let label_colour = theme::faint();
    p.text(
        rect.left_top(),
        Align2::LEFT_TOP,
        "LIMITER",
        font.clone(),
        label_colour,
    );
    let value = if reduction < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("-{reduction:.1} dB")
    };
    // The value is the *current* reduction, so it sits beside its label where the bar
    // starts filling - not at the dock's right edge, where it reads as the gauge's
    // 12 dB end and, on a wide dock, floats hundreds of points away from the label.
    // The well stays full width: the bar is the row's scale, the pair is its header.
    let label_w = p
        .layout_no_wrap("LIMITER".to_owned(), font.clone(), label_colour)
        .size()
        .x;
    p.text(
        Pos2::new(rect.left() + label_w + GAP_S, rect.top()),
        Align2::LEFT_TOP,
        value,
        font,
        if reduction >= 0.05 {
            theme::warn()
        } else {
            theme::muted()
        },
    );
    let bar = Rect::from_min_max(
        Pos2::new(rect.left(), rect.bottom() - 4.0),
        rect.right_bottom(),
    );
    let well = bar;
    p.rect_filled(well, CornerRadius::same(2), theme::bg());
    let fraction = limiter_fraction(reduction);
    if fraction > 0.0 {
        let lit = Rect::from_min_size(
            bar.min,
            Vec2::new((bar.width() * fraction).max(1.0), bar.height()),
        );
        theme::gradient_rect(&p, lit, theme::meter_warn(), theme::meter_bad(), 2.0);
    }
    p.rect_stroke(
        bar,
        CornerRadius::same(2),
        Stroke::new(1.0, theme::line_soft()),
        StrokeKind::Inside,
    );
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::new(egui::Role::Meter);
        info.label = Some(limiter_sentence(reduction));
        info.value = Some(f64::from(reduction));
        info
    });
    let response = resp.on_hover_text(format!(
        "How much the master limiter is pulling the master down. Ceiling {threshold_db:.1} dBFS; \
         the bar fills at {LIMITER_FULL_SCALE_DB:.0} dB of reduction."
    ));
    let _ = response;
    let id = ui.id().with("limiter_reduction");
    let previous: Option<f32> = ui.data_mut(|data| data.get_temp(id));
    if previous.map_or(reduction > 0.0, |previous| {
        limiter_needs_frame(previous, reduction)
    }) {
        // The same demand-driven rule as the meters: a moving limiter asks for the next frame, a
        // settled one requests nothing.
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    ui.data_mut(|data| data.insert_temp(id, reduction));
}

pub mod loudness {
    use super::*;

    /// Loudness presets, in the order the chip cycles them.
    pub const LOUDNESS_STREAMING_TARGET: i32 = -14;
    pub const LOUDNESS_BROADCAST_TARGET: i32 = -23;
    /// The Custom preset starts here; dragging its number replaces it.
    pub const LOUDNESS_CUSTOM_DEFAULT: i32 = -18;
    /// The range the Custom number may take, in LUFS.
    pub const LOUDNESS_TARGET_MIN: i32 = -40;
    pub const LOUDNESS_TARGET_MAX: i32 = -5;
    /// "On target" is ±1 LU around the target (the same band the meter draws).
    pub const LOUDNESS_ON_TARGET_LU: f32 = 1.0;
    /// True peaks above this are worth a warning.
    pub const LOUDNESS_CLIP_DBTP: f32 = -1.0;
    /// A reading older than this (engine clock) is treated as unavailable.
    pub const LOUDNESS_FRESH_MS: u64 = 5_000;
    /// The meter's domain, LUFS: the target range plus the silence floor.
    pub const LOUDNESS_MIN_LUFS: f32 = -40.0;
    pub const LOUDNESS_MAX_LUFS: f32 = 0.0;

    /// Stable id for the persisted target/preset pair. It lives in egui's persisted
    /// memory, the same eframe store that already keeps dock sizes and floating
    /// window positions between runs; nothing new is written by this module.
    const LOUDNESS_TARGET_ID: &str = "ferrous.mixer.loudness_target";

    /// Where the chip sits in its Streaming → Broadcast → Custom cycle.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LoudnessPreset {
        Streaming,
        Broadcast,
        Custom,
    }

    impl LoudnessPreset {
        pub fn index(self) -> u8 {
            match self {
                Self::Streaming => 0,
                Self::Broadcast => 1,
                Self::Custom => 2,
            }
        }

        fn from_index(i: u8) -> Self {
            match i {
                1 => Self::Broadcast,
                2 => Self::Custom,
                _ => Self::Streaming,
            }
        }

        fn next(self) -> Self {
            match self {
                Self::Streaming => Self::Broadcast,
                Self::Broadcast => Self::Custom,
                Self::Custom => Self::Streaming,
            }
        }
    }

    /// The master loudness target: a preset (Streaming -14, Broadcast -23) or a
    /// Custom number. Persisted through [`LoudnessTarget::load`]/[`store`] so a
    /// click is remembered across restarts without a new settings file.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(default)]
    pub struct LoudnessTarget {
        preset_index: u8,
        /// The Custom value only; Streaming/Broadcast ignore it. Kept, so cycling
        /// back to Custom restores the number the user last chose.
        custom: i32,
    }

    impl Default for LoudnessTarget {
        fn default() -> Self {
            Self {
                preset_index: LoudnessPreset::Streaming.index(),
                custom: LOUDNESS_CUSTOM_DEFAULT,
            }
        }
    }

    impl LoudnessTarget {
        pub fn preset(self) -> LoudnessPreset {
            LoudnessPreset::from_index(self.preset_index)
        }

        /// The target in LUFS for the current preset.
        pub fn target(self) -> i32 {
            match self.preset() {
                LoudnessPreset::Streaming => LOUDNESS_STREAMING_TARGET,
                LoudnessPreset::Broadcast => LOUDNESS_BROADCAST_TARGET,
                LoudnessPreset::Custom => self.custom(),
            }
        }

        /// The Custom number, clamped to the editor's range.
        pub fn custom(self) -> i32 {
            self.custom.clamp(LOUDNESS_TARGET_MIN, LOUDNESS_TARGET_MAX)
        }

        /// The chip's text: `Streaming -14`, `Broadcast -23`, `Custom -18`.
        pub fn label(self) -> String {
            match self.preset() {
                LoudnessPreset::Streaming => format!("Streaming {LOUDNESS_STREAMING_TARGET}"),
                LoudnessPreset::Broadcast => format!("Broadcast {LOUDNESS_BROADCAST_TARGET}"),
                LoudnessPreset::Custom => format!("Custom {}", self.custom()),
            }
        }

        /// Streaming → Broadcast → Custom → Streaming.
        pub fn cycle(&mut self) {
            self.preset_index = self.preset().next().index();
        }

        /// A number typed into the Custom editor; writing one selects Custom.
        pub fn set_custom(&mut self, lufs: i32) {
            self.custom = lufs.clamp(LOUDNESS_TARGET_MIN, LOUDNESS_TARGET_MAX);
            self.preset_index = LoudnessPreset::Custom.index();
        }

        pub fn load(ctx: &egui::Context) -> Self {
            let saved: Option<Self> =
                ctx.data_mut(|d| d.get_persisted(egui::Id::new(LOUDNESS_TARGET_ID)));
            saved.unwrap_or_default()
        }

        pub fn store(self, ctx: &egui::Context) {
            ctx.data_mut(|d| d.insert_persisted(egui::Id::new(LOUDNESS_TARGET_ID), self));
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LoudnessState {
        OnTarget,
        Quiet,
        Loud,
        /// No fresh integrated reading: never guessed.
        Unknown,
    }

    /// The plain verdict, plus the numbers behind it.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct LoudnessVerdict {
        pub state: LoudnessState,
        pub integrated: Option<f32>,
        /// `integrated - target`, signed LU; 0 while unknown.
        pub delta: f32,
    }

    impl LoudnessVerdict {
        /// One sentence, one unit: `Loudness: 12 LU under target`. The old
        /// `Loudness: 12 too quiet` left the number unitless and read as a fragment.
        pub fn text(self) -> String {
            match self.state {
                LoudnessState::Unknown => "Loudness: no reading yet".into(),
                LoudnessState::OnTarget => "Loudness: on target".into(),
                LoudnessState::Quiet => {
                    format!("Loudness: {} LU under target", self.magnitude())
                }
                LoudnessState::Loud => format!("Loudness: {} LU over target", self.magnitude()),
            }
        }

        /// Whole LU, never 0 while off target (the band covers ±1).
        fn magnitude(self) -> i32 {
            self.delta.abs().round().max(1.0) as i32
        }
    }

    /// The verdict line as the master block draws it: the sentence, then the reading
    /// in one unit. The parenthetical is added only when it fits `max_w` whole, so a
    /// narrow dock drops the optional number instead of cutting one in half; `measure`
    /// is the row's own text measurement. `Unknown` never gets a parenthetical, so the
    /// fixed row never invents a number.
    pub fn verdict_line(
        verdict: &LoudnessVerdict,
        max_w: f32,
        measure: impl Fn(&str) -> f32,
    ) -> String {
        let sentence = verdict.text();
        if verdict.state == LoudnessState::Unknown {
            return sentence;
        }
        let with_reading = format!("{sentence}  (reading {:+.1} LU)", verdict.delta);
        if measure(&with_reading) <= max_w {
            with_reading
        } else {
            sentence
        }
    }

    /// Whether a snapshot was published recently enough to show. `clock_ms` is the
    /// mixer's loudness clock (`Mixer::loudness_clock_ms`), not wall time.
    fn loudness_fresh(snapshot: &LoudnessSnapshot, clock_ms: u64) -> bool {
        snapshot.updated_ms > 0 && clock_ms.saturating_sub(snapshot.updated_ms) <= LOUDNESS_FRESH_MS
    }

    /// The verdict for `target` at `clock_ms`. Absent/stale/still-gated readings are
    /// [`LoudnessState::Unknown`].
    pub fn loudness_verdict(
        snapshot: Option<&LoudnessSnapshot>,
        target: i32,
        clock_ms: u64,
    ) -> LoudnessVerdict {
        let integrated = snapshot
            .filter(|s| loudness_fresh(s, clock_ms))
            .and_then(|s| s.integrated_lufs);
        let Some(integrated) = integrated else {
            return LoudnessVerdict {
                state: LoudnessState::Unknown,
                integrated: None,
                delta: 0.0,
            };
        };
        let delta = integrated - target as f32;
        let state = if delta.abs() <= LOUDNESS_ON_TARGET_LU {
            LoudnessState::OnTarget
        } else if delta < 0.0 {
            LoudnessState::Quiet
        } else {
            LoudnessState::Loud
        };
        LoudnessVerdict {
            state,
            integrated: Some(integrated),
            delta,
        }
    }

    /// True only while a fresh true peak is above -1 dBTP.
    pub fn loudness_peaks_clipping(snapshot: Option<&LoudnessSnapshot>, clock_ms: u64) -> bool {
        snapshot
            .filter(|s| loudness_fresh(s, clock_ms))
            .and_then(|s| s.true_peak_dbtp)
            .is_some_and(|tp| tp > LOUDNESS_CLIP_DBTP)
    }

    /// The three lines behind Details, in the user's words. Each line says
    /// `no reading yet` on its own when the reading is absent or stale.
    pub fn loudness_details(snapshot: Option<&LoudnessSnapshot>, clock_ms: u64) -> [String; 3] {
        let fresh = snapshot.filter(|s| loudness_fresh(s, clock_ms));
        [
            detail_line(
                "Average loudness",
                fresh.and_then(|s| s.integrated_lufs),
                "LUFS",
            ),
            detail_line(
                "Highest peaks",
                fresh.and_then(|s| s.true_peak_dbtp),
                "dBTP",
            ),
            detail_line("Volume variation", fresh.and_then(|s| s.lra_lu), "LU"),
        ]
    }

    fn detail_line(label: &str, value: Option<f32>, unit: &str) -> String {
        match value {
            Some(v) => format!("{label}: {v:.1} {unit}"),
            None => format!("{label}: no reading yet"),
        }
    }

    fn loudness_colour(state: LoudnessState) -> Color32 {
        // The meter's palette: on target is the ramp's green, loud its amber. Quiet keeps the
        // accent (it is not a meter fill but a "move it up" hint) and no reading stays muted.
        match state {
            LoudnessState::OnTarget => theme::meter_good(),
            LoudnessState::Quiet => theme::accent(),
            LoudnessState::Loud => theme::meter_warn(),
            LoudnessState::Unknown => theme::muted(),
        }
    }

    fn lufs_to_t(lufs: f32) -> f32 {
        ((lufs - LOUDNESS_MIN_LUFS) / (LOUDNESS_MAX_LUFS - LOUDNESS_MIN_LUFS)).clamp(0.0, 1.0)
    }

    /// The 9 pt loudness meter: the reading filled from the floor, the ±1 LU
    /// target band, an accent notch at the target and a bright notch at the
    /// reading, so both are visible without reading a number.
    fn loudness_meter(
        ui: &mut egui::Ui,
        width: f32,
        verdict: &LoudnessVerdict,
        target: i32,
    ) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 9.0), Sense::hover());
        let p = ui.painter_at(rect.expand(2.0));
        let r = bar_radius(rect);
        p.rect_filled(
            rect,
            CornerRadius::from(r),
            theme::bg().lerp_to_gamma(theme::surface(), 0.30),
        );
        if let Some(integrated) = verdict.integrated {
            let t = lufs_to_t(integrated);
            // The same traffic-light ramp as the channel meters, on this bar's own scale. The
            // verdict keeps its own tone in the text and the chip beside it; the fill is the meter.
            draw_ramp(&p, rect, false, 0.0, t, 0.60, 0.0, r, true);
        }
        let band = Rect::from_min_max(
            Pos2::new(
                rect.left() + lufs_to_t(target as f32 - LOUDNESS_ON_TARGET_LU) * rect.width(),
                rect.top(),
            ),
            Pos2::new(
                rect.left() + lufs_to_t(target as f32 + LOUDNESS_ON_TARGET_LU) * rect.width(),
                rect.bottom(),
            ),
        );
        p.rect_filled(
            band,
            CornerRadius::same(0),
            theme::accent().linear_multiply(0.30),
        );
        let tx = rect.left() + lufs_to_t(target as f32) * rect.width();
        p.line_segment(
            [
                Pos2::new(tx, rect.top() - 1.0),
                Pos2::new(tx, rect.bottom() + 1.0),
            ],
            Stroke::new(2.0, theme::accent()),
        );
        if let Some(integrated) = verdict.integrated {
            let x = rect.left() + lufs_to_t(integrated) * rect.width();
            p.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.5, theme::text()),
            );
        }
        p.rect_stroke(
            rect,
            CornerRadius::from(r),
            Stroke::new(1.0, theme::line_soft()),
            StrokeKind::Inside,
        );

        let label = match verdict.integrated {
            Some(v) => format!("Master loudness {v:.1} LUFS, target {target} LUFS"),
            None => "Master loudness, no reading".to_owned(),
        };
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::new(egui::Role::Meter);
            info.label = Some(label.clone());
            info.value = verdict.integrated.map(f64::from);
            info
        });
        resp
    }

    /// A compact chip: visible text, its screen-reader name, a tone and a tooltip.
    fn loudness_chip(
        ui: &mut egui::Ui,
        text: &str,
        accessible: &str,
        tone: Color32,
        tip: &str,
    ) -> egui::Response {
        let font = theme::font_ui(theme::TYPE_MICRO);
        let galley = ui.painter().layout_no_wrap(text.to_owned(), font, tone);
        let size = Vec2::new(galley.size().x + 16.0, STRIP_CONTROL_H);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let r = CornerRadius::from(theme::radius_control().min(size.y * 0.5));
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(resp.id, resp.hovered(), 0.1);
        let p = ui.painter_at(rect.expand(1.0));
        // Resting tint, lifted 6 % on hover (the shared hover step), never accent-only.
        let rest = theme::surface().lerp_to_gamma(tone, 0.06);
        let fill = rest.lerp_to_gamma(theme::hover_fill(), hover_t);
        p.rect_filled(rect, r, fill);
        p.rect_stroke(
            rect,
            r,
            Stroke::new(1.0, theme::border().lerp_to_gamma(tone, 0.55)),
            StrokeKind::Inside,
        );
        let ink = tone.lerp_to_gamma(theme::text(), hover_t * 0.25);
        p.galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            ink,
        );
        if resp.has_focus() {
            p.rect_stroke(rect, r, theme::focus_ring(), StrokeKind::Inside);
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, accessible));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp.on_hover_text(tip)
    }

    /// The master strip's loudness block: one verdict line with the signed delta and
    /// the target-band meter, the target chip (with the Custom editor), a peaks
    /// warning only while the true peak is over -1 dBTP, and the plain-numbered
    /// details behind a `Details` header.
    ///
    /// `snapshot` is `Mixer::master_loudness()` and `clock_ms` is
    /// `Mixer::loudness_clock_ms()` — both are atomic reads the caller already has,
    /// so this adds no timer and no FFI rate. It is a vertical block inside the
    /// strip: a row, an optional warning chip and a collapsible header.
    ///
    /// This entry point persists the target in egui's own store (the eframe file
    /// that already keeps dock sizes and floating windows) and returns the value
    /// it now holds, so a one-line call is enough. A caller that already keeps
    /// [`LoudnessTarget`] in `Settings` should call
    /// [`master_loudness_with`] instead and persist it there.
    pub fn master_loudness(
        ui: &mut egui::Ui,
        snapshot: Option<&LoudnessSnapshot>,
        clock_ms: u64,
    ) -> LoudnessTarget {
        let mut target = LoudnessTarget::load(ui.ctx());
        let before = target;
        master_loudness_with(ui, snapshot, clock_ms, &mut target);
        if target != before {
            target.store(ui.ctx());
        }
        target
    }

    /// [`master_loudness`] without touching egui's store: the caller owns and
    /// persists `target` (e.g. in the profile's `UiSettings`).
    pub fn master_loudness_with(
        ui: &mut egui::Ui,
        snapshot: Option<&LoudnessSnapshot>,
        clock_ms: u64,
        target: &mut LoudnessTarget,
    ) {
        let verdict = loudness_verdict(snapshot, target.target(), clock_ms);
        let clipping = loudness_peaks_clipping(snapshot, clock_ms);
        let mut open_details = false;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP_S;
            let meter_w = (ui.available_width() * 0.30).clamp(48.0, 110.0);
            loudness_meter(ui, meter_w, &verdict, target.target()).on_hover_ui(|ui| {
                // The same numbers as Details, without opening it: the Qt
                // shell puts them on the meter's tooltip too.
                ui.label(verdict.text());
                for line in loudness_details(snapshot, clock_ms) {
                    ui.label(line);
                }
            });
        });
        // The verdict owns a fixed 16 pt row, so `no reading yet` and the sentence sit
        // on the same baseline and the first reading cannot push the limiter row down.
        // The optional reading is dropped rather than cut when the dock is too narrow.
        //
        // The target chip is on this row, a bounded gap after the verdict, not at the dock's far
        // edge: the label and the chip it explains read as one unit however wide the dock is.
        let width = ui.available_width();
        let colour = loudness_colour(verdict.state);
        let font = theme::font_ui(theme::TYPE_BODY);
        let chip_label = target.label();
        // Same geometry `loudness_chip` allocates: the micro galley plus its 8 pt halves.
        let chip_w = ui
            .painter()
            .layout_no_wrap(
                chip_label.clone(),
                theme::font_ui(theme::TYPE_MICRO),
                theme::accent(),
            )
            .size()
            .x
            + 2.0 * theme::SPACE_S;
        let text_width = (width - chip_w - theme::SPACE_M).max(96.0);
        let line = verdict_line(&verdict, text_width, |s| {
            ui.painter()
                .layout_no_wrap(s.to_owned(), font.clone(), colour)
                .size()
                .x
        });
        let galley = wrapped(ui, &line, font, colour, text_width, 1);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_M;
            let (row, _) =
                ui.allocate_exact_size(Vec2::new(galley.size().x, STRIP_DB_H), Sense::hover());
            ui.painter().galley(
                Pos2::new(row.left(), row.center().y - galley.size().y * 0.5),
                galley,
                colour,
            );
            let chip = loudness_chip(
                ui,
                &chip_label,
                &format!("Loudness target: {chip_label}"),
                theme::accent(),
                "Loudness target. Click to cycle Streaming -14, Broadcast -23 and Custom. Choose Custom to type a number.",
            );
            if chip.clicked() {
                target.cycle();
            }
            if target.preset() == LoudnessPreset::Custom {
                let mut custom = target.custom();
                let edit = ui.add(
                    egui::DragValue::new(&mut custom)
                        .range(LOUDNESS_TARGET_MIN..=LOUDNESS_TARGET_MAX)
                        .speed(0.25)
                        .suffix(" LUFS"),
                );
                if edit.changed() {
                    target.set_custom(custom);
                }
            }
        });

        if clipping {
            // Right-aligned to the block's edge, like the target chip above it.
            ui.add_space(GAP_S);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let chip = loudness_chip(
                    ui,
                    "Peaks clipping",
                    "Peaks clipping: true peak above -1 dBTP",
                    theme::warn(),
                    "The highest peaks are above -1 dBTP. Click for the numbers.",
                );
                if chip.clicked() {
                    open_details = true;
                }
            });
        }

        ui.add_space(GAP_S);
        limiter_row(
            ui,
            snapshot.map_or(0.0, |snapshot| snapshot.limiter_reduction_db),
            snapshot.map_or(ferrous_audio::MASTER_LIMITER_THRESHOLD_DB, |snapshot| {
                snapshot.limiter_threshold_db
            }),
        );

        let id = ui.make_persistent_id("mixer_loudness_details");
        let mut state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        if open_details {
            state.set_open(true);
        }
        state
            .show_header(ui, |ui| {
                ui.label(
                    egui::RichText::new("Details")
                        .font(theme::font_ui(theme::TYPE_BODY))
                        .color(theme::muted()),
                );
            })
            .body(|ui| {
                for line in loudness_details(snapshot, clock_ms) {
                    ui.label(
                        egui::RichText::new(line)
                            .font(theme::font_ui(theme::TYPE_BODY))
                            .color(theme::muted()),
                    );
                }
            });
    }
} // mod loudness

// ------------------------------------------------------------- strip chrome
//
// The strip is one grid: a fixed name row, the M/S/monitor row, the fader rack and
// the dB readout. Every row outside the rack has a fixed height and every column in
// the rack a fixed width, so two strips line their faders up whatever their names
// say, and nothing reflows while a meter moves.

/// Smallest and largest width one channel strip may take.
///
/// The floor is arithmetic, not taste. The header's control row is three 20 pt keys
/// (M, S, monitor) with two 4 pt gaps inside the 8 pt card padding on each side
/// (8 + 20 + 4 + 20 + 4 + 20 + 8 = 84), and the fader rack is 20 + 8 + 20 + 4 + 17
/// plus the same padding (85). The wider of the two is the floor; narrower than this
/// a key would overlap or the thumb would crowd the scale, so the strip refuses the
/// width instead of drawing through itself.
pub const STRIP_MIN_W: f32 = 85.0;
pub const STRIP_MAX_W: f32 = 110.0;
/// Edge of a mute/solo/monitor button's square hit area: the design's 20 pt key. The value is
/// [`theme::strip_key`], named once in the theme so the header row and `STRIP_MIN_W` cannot drift.
pub const TOGGLE: f32 = theme::strip_key();

/// Card padding: 8 on every side (the design's `.strip` padding).
const STRIP_PAD: f32 = theme::SPACE_S;
/// The name row: one line, whole name at body or micro before it ellipsises, never
/// two. A second line would push this strip's controls and fader out of line with
/// its neighbours.
pub const STRIP_NAME_H: f32 = 20.0;
/// The mute/solo/monitor row: the design's 20 pt key. Not `control_height()`
/// (28/24): a strip has to fit three keys, a fader and a scale in 85 pt.
pub const STRIP_CONTROL_H: f32 = 20.0;
/// The dB readout under the fader.
pub const STRIP_DB_H: f32 = 16.0;
/// Label → control.
const GAP_XS: f32 = theme::SPACE_XS;
/// Block rhythm: header → rack, rack → readout, loudness rows.
const GAP_S: f32 = theme::SPACE_S;

/// Width of one of the two gradient meters and the gap between them (`.meter`).
const METER_W: f32 = 7.0;
const METER_GAP: f32 = 3.0;
/// The meter column: two bars and their gutter. Fixed, never elastic - it is what
/// makes the meters line up between strips and lets the dB scale stay put.
pub const METER_COL_W: f32 = METER_W * 2.0 + METER_GAP;
/// The fader column: a 20 pt hit area, with the 14 pt thumb centred in it.
pub const FADER_COL_W: f32 = 20.0;
/// The gap between the fader's column and the scale's label column: the thumb is
/// 14 pt inside a 20 pt column, so the nearest label keeps more than 8 pt of air.
const FADER_SCALE_GAP: f32 = GAP_S;
/// The dB scale's label column: `-60` at micro mono, right-aligned.
pub const SCALE_COL_W: f32 = 20.0;
/// The gap between the scale labels and the meter they describe; the ticks live here.
pub const SCALE_GAP: f32 = theme::SPACE_XS;

/// Like [`line`], but wrapping to `rows` lines with an ellipsis instead of a
/// hard cut. The channel name uses one row; everything the strip draws inside a
/// fixed row does, so a long name cannot push the layout.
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

/// The strip's fill and 1 pt outline, on the shell's card radius.
pub fn strip_chrome(p: &egui::Painter, rect: Rect) {
    let r = CornerRadius::from(theme::radius_card());
    p.rect_filled(rect, r, theme::bg());
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, theme::line_soft()),
        StrokeKind::Inside,
    );
}

/// The fixed grid of one channel strip, in screen points.
///
/// Every row outside the fader rack has a fixed height, so two strips of different
/// heights put their faders at the same y and their controls on the same pixels; the
/// scale, fader and meter columns have fixed widths, so a moving meter can never
/// reflow the scale beside it.
#[derive(Clone, Copy, Debug)]
pub struct StripLayout {
    /// The one-line channel name (ellipsised, never wrapped).
    pub name: Rect,
    /// The M / S / monitor row.
    pub controls: Rect,
    /// The dB scale's label column, `None` when the strip is too narrow for a scale.
    pub scale: Option<Rect>,
    /// The fader column.
    pub fader: Rect,
    /// Both meter bars and their gutter (the clip lamp sits above them).
    pub meters: Rect,
    /// The clip lamp above the bars, part of the meter's hit area.
    pub clip: Rect,
    pub bar0: Rect,
    pub bar1: Rect,
    /// The dB readout row under the rack.
    pub db: Rect,
}

impl StripLayout {
    /// The three 20 pt control slots of the header row: mute, solo, monitor.
    pub fn control_slots(&self) -> [Rect; 3] {
        std::array::from_fn(|i| {
            Rect::from_min_size(
                Pos2::new(
                    self.controls.left() + i as f32 * (TOGGLE + GAP_XS),
                    self.controls.top(),
                ),
                Vec2::splat(TOGGLE),
            )
        })
    }
}

/// The strip grid inside `rect`, or `None` when the card cannot hold one: the fixed
/// rows need 92 pt inside the padding and the fixed columns 41 pt.
pub fn strip_layout(rect: Rect) -> Option<StripLayout> {
    let inner = rect.shrink(STRIP_PAD);
    let min_h = STRIP_NAME_H + GAP_XS + STRIP_CONTROL_H + GAP_S + 16.0 + GAP_S + STRIP_DB_H;
    let min_w = FADER_COL_W + GAP_XS + METER_COL_W;
    if inner.width() < min_w || inner.height() < min_h {
        return None;
    }

    let name = Rect::from_min_size(inner.min, Vec2::new(inner.width(), STRIP_NAME_H));
    let controls = Rect::from_min_size(
        Pos2::new(inner.left(), name.bottom() + GAP_XS),
        Vec2::new(inner.width(), STRIP_CONTROL_H),
    );
    let db = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - STRIP_DB_H),
        inner.max,
    );
    let rack_top = controls.bottom() + GAP_S;
    let rack_bottom = db.top() - GAP_S;
    let rack_h = rack_bottom - rack_top;

    // Columns, left to right: the fader, the scale (which describes the meter), then
    // the meter. The scale's right edge is `SCALE_GAP` from the meter; the fader's
    // column is `FADER_SCALE_GAP` from the scale's label column so the thumb never
    // crowds a number. The rack is centred as a block so every strip has the same
    // internal spacing.
    let full_w = FADER_COL_W + FADER_SCALE_GAP + SCALE_COL_W + SCALE_GAP + METER_COL_W;
    let (scale, fader, meters) = if inner.width() >= full_w {
        let left = inner.center().x - full_w * 0.5;
        let fader = Rect::from_min_size(Pos2::new(left, rack_top), Vec2::new(FADER_COL_W, rack_h));
        let scale = Rect::from_min_size(
            Pos2::new(fader.right() + FADER_SCALE_GAP, rack_top),
            Vec2::new(SCALE_COL_W, rack_h),
        );
        let meters = Rect::from_min_size(
            Pos2::new(scale.right() + SCALE_GAP, rack_top),
            Vec2::new(METER_COL_W, rack_h),
        );
        (Some(scale), fader, meters)
    } else {
        // Too narrow for the scale: the fader and meter keep their fixed widths and
        // the space between them absorbs the difference (never below one gap).
        let gap = (inner.width() - FADER_COL_W - METER_COL_W).max(GAP_S);
        let left = inner.center().x - (FADER_COL_W + gap + METER_COL_W) * 0.5;
        let fader = Rect::from_min_size(Pos2::new(left, rack_top), Vec2::new(FADER_COL_W, rack_h));
        let meters = Rect::from_min_size(
            Pos2::new(fader.right() + gap, rack_top),
            Vec2::new(METER_COL_W, rack_h),
        );
        (None, fader, meters)
    };

    let bar_top = meters.top() + GAP_XS;
    let clip = Rect::from_min_size(meters.min, Vec2::new(meters.width(), 3.0));
    let bar_h = (meters.bottom() - bar_top).max(1.0);
    let bar0 = Rect::from_min_size(Pos2::new(meters.left(), bar_top), Vec2::new(METER_W, bar_h));
    let bar1 = Rect::from_min_size(
        Pos2::new(meters.left() + METER_W + METER_GAP, bar_top),
        Vec2::new(METER_W, bar_h),
    );

    Some(StripLayout {
        name,
        controls,
        scale,
        fader,
        meters,
        clip,
        bar0,
        bar1,
        db,
    })
}

/// A square mute/solo/monitor button: `t` is how far it is switched on, so the
/// dock's mute crossfade still reads. The label is centred on both axes.
///
/// On state is a fill plus its contrasting ink, never colour alone; in the
/// colour-blind (`theme::patterns`) mode the fill is also hatched, the same second cue
/// the meter's hot zones use.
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
    let enabled = ui.is_enabled();
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(id.with("hover"), resp.hovered() && enabled, 0.1);
    let r = CornerRadius::from(theme::radius_control().min(side * 0.5));
    // The language's four states, from the tokens: hover is the control fill lifted
    // 6 %, pressed 2 % below it, disabled 40 %.
    let base = if resp.is_pointer_button_down_on() {
        theme::pressed_fill()
    } else {
        theme::control_fill().lerp_to_gamma(theme::hover_fill(), hover_t)
    };
    let t = t.clamp(0.0, 1.0);
    let p = ui.painter_at(rect.expand(1.0));
    let fill = base.lerp_to_gamma(colour, t);
    let fill = if enabled { fill } else { theme::disabled(fill) };
    p.rect_filled(rect, r, fill);
    if t > 0.5 && theme::patterns() {
        hatch(&p, rect.shrink(1.0), 4.0);
    }
    p.rect_stroke(
        rect,
        r,
        Stroke::new(1.0, theme::border().lerp_to_gamma(colour, t)),
        StrokeKind::Inside,
    );
    let ink = theme::muted()
        .lerp_to_gamma(theme::text(), hover_t)
        .lerp_to_gamma(theme::on(colour), t);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font_ui(theme::TYPE_BODY),
        if enabled { ink } else { theme::disabled(ink) },
    );
    if resp.has_focus() {
        p.rect_stroke(rect, r, theme::focus_ring(), StrokeKind::Inside);
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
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

/// The accessible sentence for one channel's meter: the value as text, with the clip state spelled
/// out (colour and the clip lamp are never the only cue). `peak_db` is the hotter of the two sides.
fn meter_sentence(name: &str, peak_db: f32, clipping: bool) -> String {
    let level = if peak_db <= MIN_DB + 0.5 {
        "no signal".to_string()
    } else {
        format!("peak {:.1} dB", peak_db)
    };
    let clip = if clipping { "clipping" } else { "not clipping" };
    format!("{name}, {level}, {clip}")
}

/// A gain in dB for speech, with the same `-inf`/`0.0` wording as the strip footer.
fn db_text(db: f32) -> String {
    if db <= -95.0 {
        "-inf dB".to_string()
    } else if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("{db:+.1} dB")
    }
}

/// A hand-painted toggle is focusable but does not synthesize a click on Enter/Space; the strip
/// honours both, the way a focused egui button would.
fn activated_by_key(ui: &egui::Ui, response: &egui::Response) -> bool {
    response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space))
}

/// One 7 pt gradient meter with a hold line. The bar is filled to its peak;
/// the app keeps advancing `peak`/`hold` in [`Strip::step`].
///
/// The lit ramp and the hold tick are the measured ones and are untouched here; only
/// the well is polished (a token radius and the 1 pt inner edge).
fn gradient_meter(p: &egui::Painter, rect: Rect, peak: f32, hold: f32, mute_t: f32, active: bool) {
    let r = CornerRadius::from(bar_radius(rect));
    p.rect_filled(rect, r, theme::bg().lerp_to_gamma(theme::surface(), 0.22));
    let bar = rect.shrink(1.0);
    let level = if active { db_to_meter(peak) } else { 0.0 };
    if level > 0.0 && bar.height() > 1.0 {
        // The same Qt ramp as the horizontal meter, drawn in bands up to the level (no clip rect:
        // the bands stop where the fill stops).
        draw_ramp(p, bar, true, 0.0, level, 1.0, mute_t, 3.0, false);
    }
    if active && hold > MIN_DB + 0.5 && bar.height() > 1.0 {
        let y = bar.bottom() - db_to_meter(hold) * bar.height();
        let c = theme::peak_hold_tick();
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

/// A dB scale label: one line of micro mono, right-aligned in the scale column.
///
/// Zero is `0`, never `-0` (which is what a naive sign formatter prints for `-0.0`),
/// and the silence floor is spelled `-inf` rather than a made-up number.
fn scale_label(db: f32) -> String {
    if !db.is_finite() {
        "-inf".to_owned()
    } else if db.abs() < 0.05 {
        "0".to_owned()
    } else {
        format!("{db:.0}")
    }
}

/// The dB scale beside the meter: six labels on the meter's own -60..0 dBFS scale,
/// right-aligned in a fixed column, 4 pt from the meter, in micro mono.
///
/// The scale describes the *meter*, not the fader's cubic gain taper, so a label sits
/// at the level it names. It is a function of the meter column's rect alone: a bar
/// moving a thousand times a second cannot reflow it, and the ticks live in the 4 pt gap.
fn fader_scale(p: &egui::Painter, scale: Rect, bars: Rect, colour: Color32) {
    let font = theme::font_mono(theme::TYPE_MICRO);
    // Six 11 pt labels need ~72 pt; below that, label every 20 dB so two numbers
    // cannot sit on top of each other.
    let label_step = if bars.height() >= 96.0 { 10 } else { 20 };
    for db in [0.0, -10.0, -20.0, -30.0, -40.0, -60.0] {
        let t = db_to_meter(db);
        let y = bars.bottom() - t * bars.height();
        p.line_segment(
            [
                Pos2::new(bars.left() - SCALE_GAP + 1.0, y),
                Pos2::new(bars.left(), y),
            ],
            Stroke::new(1.0, colour.linear_multiply(0.55)),
        );
        if (db as i32) % label_step == 0 {
            p.text(
                Pos2::new(scale.right(), y),
                Align2::RIGHT_CENTER,
                scale_label(db),
                font.clone(),
                colour,
            );
        }
    }
}

/// Which of the name row's two sizes the whole name fits at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NameFit {
    /// The whole name at `TYPE_BODY`.
    Body,
    /// The whole name at `TYPE_MICRO` - one size step, never a half-word.
    Micro,
    /// Not even micro: the longest prefix plus `…`.
    Ellipsis,
}

/// The name row's rule: body if the whole name fits, micro if only that fits, and an
/// ellipsis only when even micro cannot hold it.
fn name_fit(body_w: f32, micro_w: f32, max_w: f32) -> NameFit {
    if body_w <= max_w {
        NameFit::Body
    } else if micro_w <= max_w {
        NameFit::Micro
    } else {
        NameFit::Ellipsis
    }
}

/// The longest prefix of `text` that fits with an ellipsis, trailing space trimmed so
/// the ellipsis never floats after a gap. `fits` is asked about the prefix only; the
/// caller's closure already reserved the ellipsis's width.
fn ellipsis_prefix(text: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    let mut end = 0;
    for (i, ch) in text.char_indices() {
        let next = i + ch.len_utf8();
        if !fits(&text[..next]) {
            break;
        }
        end = next;
    }
    format!("{}…", text[..end].trim_end())
}

/// The name row's galley: the whole name at `TYPE_BODY`, else the whole name at
/// `TYPE_MICRO`, else micro with an ellipsis. The name is trimmed first, so a stored
/// trailing space can neither spend a glyph nor sit in front of the ellipsis.
fn fitted_name(
    ui: &egui::Ui,
    text: &str,
    colour: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    let text = text.trim();
    let layout = |s: &str, size: f32| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), theme::font_display(size), colour)
    };
    let body = layout(text, theme::TYPE_BODY);
    let micro = layout(text, theme::TYPE_MICRO);
    match name_fit(body.size().x, micro.size().x, max_w) {
        NameFit::Body => body,
        NameFit::Micro => micro,
        NameFit::Ellipsis => {
            let ell_w = layout("…", theme::TYPE_MICRO).size().x;
            let cut = ellipsis_prefix(text, |prefix| {
                layout(prefix, theme::TYPE_MICRO).size().x + ell_w <= max_w
            });
            layout(&cut, theme::TYPE_MICRO)
        }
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
    // The card itself is a mouse target (context menu) but not a Tab stop: the fader and its
    // toggles are the controls a keyboard user needs.
    let body = ui.interact(rect, state.id, Sense::CLICK);
    body.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, state.active, state.name));
    let p = ui.painter_at(rect.expand(1.0));
    strip_chrome(&p, rect);

    let Some(g) = strip_layout(rect) else {
        return StripResponse {
            fader: body.clone(),
            response: body,
            new_gain: None,
            mute_clicked: false,
            monitor_clicked: false,
        };
    };

    let meter = &mut *state.meter;

    // Header row: the name on one line. It drops one size (body → micro) before it
    // truncates, so "Desktop Audio" is never shown as "Desktop A…"; only a name that
    // is still too wide at micro gets an ellipsis.
    let dot_w = if state.colour.is_some() { 12.0 } else { 0.0 };
    let name_w = (g.name.width() - dot_w).max(1.0);
    let name_colour = if state.active {
        theme::text()
    } else {
        theme::muted().linear_multiply(0.7)
    };
    let name = fitted_name(ui, state.name, name_colour, name_w);
    p.galley(
        Pos2::new(g.name.left(), g.name.center().y - name.size().y * 0.5),
        name,
        name_colour,
    );
    if let Some(c) = state.colour {
        let dot = Pos2::new(g.name.right() - 4.0, g.name.center().y);
        p.circle_filled(dot, 4.0, c);
        p.circle_stroke(
            dot,
            4.0,
            Stroke::new(1.0, theme::bg().lerp_to_gamma(c, 0.45)),
        );
    }

    // One 20 pt control row: mute, solo, monitor.
    let [m_rect, s_rect, mon_rect] = g.control_slots();
    let mute = mute_button(ui, m_rect, state.id.with("mute"), state.muted, state.mute_t);
    mute.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            true,
            state.muted,
            format!("{} mute", state.name),
        )
    });
    let solo = solo_button(
        ui,
        s_rect,
        state.id.with("solo"),
        state.solo,
        if state.solo { 1.0 } else { 0.0 },
    );
    solo.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            true,
            state.solo,
            format!("{} solo", state.name),
        )
    });
    let monitor = monitor_button(ui, mon_rect, state.id.with("monitor"), state.monitor);
    monitor.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            true,
            state.monitor > 0,
            format!("{} monitoring", state.name),
        )
    });

    // The rack: fader, the dB scale, then the meter. The scale is right-aligned
    // against the meter's fixed column, so it reads the meter's own levels.
    if let Some(scale) = g.scale {
        fader_scale(&p, scale, g.meters, theme::faint());
    }
    let clip_on = state.active && meter.clipping();
    let pulse = if clip_on {
        0.75 + 0.25 * (ui.input(|i| i.time) as f32 * 8.0).sin()
    } else {
        0.0
    };
    p.rect_filled(
        g.clip,
        CornerRadius::same(2),
        if clip_on {
            theme::live().linear_multiply(pulse)
        } else {
            theme::live().linear_multiply(0.12)
        },
    );
    if clip_on && theme::patterns() {
        // Colour is not the only cue the lamp is allowed: hatch it like the hot zones.
        hatch(&p, g.clip.shrink(1.0), 3.0);
    }

    gradient_meter(
        &p,
        g.bar0,
        meter.peak[0],
        meter.hold[0],
        state.mute_t,
        state.active,
    );
    gradient_meter(
        &p,
        g.bar1,
        meter.peak[1],
        meter.hold[1],
        state.mute_t,
        state.active,
    );
    // This is what the strip now shows: `needs_frame` measures the next change against it.
    meter.note_painted(g.bar0.height());

    // The lamp is part of the meter: one hit area from the lamp to the bottom of the bars.
    let meter_rect = Rect::from_min_max(g.clip.min, g.bar1.max);
    let meter_resp = ui.interact(meter_rect, state.id.with("meter"), Sense::hover());
    let peak = meter.peak[0].max(meter.peak[1]);
    meter_resp.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Meter,
            state.active,
            meter_sentence(state.name, peak, clip_on),
        )
    });

    let db = lin_to_db(state.gain);
    let f = fader(
        ui,
        g.fader,
        state.id.with("fader"),
        meter,
        state.gain,
        true,
        state.mute_t,
    );
    f.response.widget_info(|| {
        egui::WidgetInfo::slider(
            true,
            db.max(MIN_DB) as f64,
            format!(
                "{}, {}{}",
                state.name,
                db_text(db),
                if state.muted { ", Muted" } else { "" }
            ),
        )
    });

    // The value under the fader: micro mono, tabular, right-aligned to the meter
    // column's right edge so it grows leftwards and never shifts the layout.
    let db_colour = if state.active {
        theme::muted()
    } else {
        theme::muted().linear_multiply(0.4)
    };
    let db_g = wrapped(
        ui,
        &db_text(db),
        theme::font_mono(theme::TYPE_MICRO),
        db_colour,
        g.db.width(),
        1,
    );
    p.galley(
        Pos2::new(
            g.meters.right() - db_g.size().x,
            g.db.center().y - db_g.size().y * 0.5,
        ),
        db_g,
        db_colour,
    );

    StripResponse {
        response: body,
        fader: f.response,
        new_gain: f.new_gain,
        mute_clicked: mute.clicked() || activated_by_key(ui, &mute),
        monitor_clicked: monitor.clicked() || activated_by_key(ui, &monitor),
    }
}

#[cfg(test)]
mod tests {
    use super::loudness::*;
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

    /// One second of a steady level, drawn every frame: the meter is settled.
    fn settled(level: f32, bar_px: f32) -> Strip {
        let mut s = Strip::default();
        let l = Levels {
            peak: [level; 2],
            rms: [level; 2],
        };
        for _ in 0..60 {
            s.step(Some(l), 1.0, 1.0 / 60.0);
            s.note_painted(bar_px);
        }
        s
    }

    #[test]
    fn a_settled_meter_asks_for_no_frame() {
        // A steady -20 dBFS tone on a 200 point bar: nothing will be painted differently.
        let s = settled(db_to_lin(-20.0), 200.0);
        assert!(
            !s.needs_frame(1.0),
            "peak {}, rms {}, hold {}",
            s.peak[0],
            s.rms[0],
            s.hold[0]
        );
        // Digital silence is settled too (this is the case the old `animating` never reached:
        // it armed a 33 ms wake for anything above -59.99 dBFS).
        let quiet = settled(0.0, 200.0);
        assert!(!quiet.needs_frame(1.0));
    }

    #[test]
    fn a_bar_moving_less_than_half_a_db_asks_for_no_frame() {
        let mut s = settled(db_to_lin(-20.0), 200.0);
        // +0.2 dB: the peak attacks instantly, and 0.2 dB is under the painted threshold.
        let l = Levels {
            peak: [db_to_lin(-19.8); 2],
            rms: [db_to_lin(-19.8); 2],
        };
        s.step(Some(l), 1.0, 1.0 / 60.0);
        s.note_painted(200.0);
        assert!(!s.needs_frame(1.0));
        // The same on a short bar (12 points: ~5 dB per point) is not even a pixel.
        let mut short = settled(db_to_lin(-20.0), 12.0);
        let l = Levels {
            peak: [db_to_lin(-18.0); 2],
            rms: [db_to_lin(-18.0); 2],
        };
        short.step(Some(l), 1.0, 1.0 / 60.0);
        short.note_painted(12.0);
        assert!(!short.needs_frame(1.0), "2 dB is a third of a pixel");
    }

    #[test]
    fn a_falling_peak_keeps_asking_until_it_settles() {
        let mut s = settled(db_to_lin(-20.0), 200.0);
        s.step(None, 1.0, 1.0 / 30.0);
        s.note_painted(200.0);
        assert!(s.needs_frame(1.0), "a bar falling 20.5 dB/s is moving");
        // Once it is at the floor and the hold has decayed, it stops asking.
        for _ in 0..200 {
            s.step(None, 1.0, 1.0 / 30.0);
            s.note_painted(200.0);
        }
        assert!(!s.needs_frame(1.0));
    }

    #[test]
    fn a_strip_nobody_drew_asks_for_no_frame() {
        // A collapsed group's strips still advance their ballistics; they must not keep the window
        // awake while they settle off screen.
        let mut s = Strip::default();
        s.step(lv(1.0, 0.5), 1.0, 1.0 / 60.0); // never painted
        assert!(!s.needs_frame(1.0));
    }

    #[test]
    fn a_moving_fader_and_a_clip_pulse_ask_for_a_frame() {
        let mut s = settled(db_to_lin(-20.0), 200.0);
        // A hotkey sets -inf while the fader is still up: it eases, so frames are needed.
        let mut f = s.clone();
        f.step(None, 0.0, 1.0 / 60.0);
        f.note_painted(200.0);
        assert!(f.needs_frame(0.0));
        // The clip light latches for two seconds and pulses.
        let l = Levels {
            peak: [1.0; 2],
            rms: [0.7; 2],
        };
        s.step(Some(l), 1.0, 1.0 / 60.0);
        s.note_painted(200.0);
        assert!(s.clipping() && s.needs_frame(1.0));
    }

    /// Rec. 601 luma, used only to pin the "amber gets hotter, then red is darker but still red"
    /// shape of the ramp.
    fn luma(c: Color32) -> f32 {
        0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b())
    }

    #[test]
    fn the_ramp_returns_the_qt_stop_colours_at_the_stops() {
        if theme::patterns() {
            return; // the colour-blind ramp swaps the hues on purpose
        }
        // ChannelStrip.qml:770-775, bottom to top.
        let stops: [(f32, (u8, u8, u8)); 6] = [
            (0.00, (0x37, 0xe0, 0xa0)),
            (0.58, (0x37, 0xe0, 0xa0)),
            (0.66, (0xff, 0xc0, 0x4d)),
            (0.82, (0xff, 0xc0, 0x4d)),
            (0.90, (0xff, 0x4d, 0x6d)),
            (1.00, (0xff, 0x4d, 0x6d)),
        ];
        for (t, (r, g, b)) in stops {
            assert_eq!(
                meter_colour(t),
                Color32::from_rgb(r, g, b),
                "stop at {t} (default theme, no patterns)"
            );
        }
    }

    #[test]
    fn the_ramp_blends_between_its_stops_in_srgb() {
        if theme::patterns() {
            return; // the colour-blind ramp swaps the hues on purpose
        }
        // The gaps are the blends: green→amber over 0.58..0.66, amber→red over 0.82..0.90.
        for (a, b) in [(0.58, 0.66), (0.82, 0.90)] {
            let mid = meter_colour((a + b) * 0.5);
            let (lo, hi) = (meter_colour(a), meter_colour(b));
            let mean = |x: u8, y: u8| ((u16::from(x) + u16::from(y)) as f32 / 2.0).round() as i32;
            for (got, want) in [
                (mid.r(), mean(lo.r(), hi.r())),
                (mid.g(), mean(lo.g(), hi.g())),
                (mid.b(), mean(lo.b(), hi.b())),
            ] {
                assert!(
                    (i32::from(got) - want).abs() <= 1,
                    "midpoint of {a}..{b}: got {mid:?}, want mean of {lo:?} and {hi:?}"
                );
            }
        }
        // And the amber→red gap darkens monotonically (red is the hot colour by hue, not by luma).
        let mut prev = f32::INFINITY;
        for step in 0..=16 {
            let t = 0.82 + 0.08 * step as f32 / 16.0;
            let l = luma(meter_colour(t));
            assert!(
                l <= prev + 0.51,
                "luma rose inside the amber→red blend at {t}"
            );
            prev = l;
        }
    }

    #[test]
    fn the_ramp_is_drawn_in_bands_across_each_blend() {
        // A 40 point bar: each blend is 3.2 points, still at least two bands, so it cannot render
        // as three flat rectangles; the flat zones stay one band each.
        let mut bands = Vec::new();
        ramp_bands(0.0, 1.0, 40.0, |a, b| bands.push((a, b)));
        let in_gap = |x: f32, a: f32, b: f32| x > a + 1e-6 && x < b - 1e-6;
        for (a, b) in [(0.58, 0.66), (0.82, 0.90)] {
            let inside = bands
                .iter()
                .filter(|(lo, hi)| in_gap(*lo, a, b) || in_gap(*hi, a, b))
                .count();
            assert!(inside >= 2, "blend {a}..{b} got {inside} band(s)");
        }
        // Contiguous and inside the bar.
        for pair in bands.windows(2) {
            assert!((pair[0].1 - pair[1].0).abs() < 1e-6 || pair[0].1 <= pair[1].0);
        }
        assert!((bands.first().unwrap().0 - 0.0).abs() < 1e-6);
        assert!((bands.last().unwrap().1 - 1.0).abs() < 1e-6);
        // A fill that stops early only covers its own part of the ramp.
        let mut half = Vec::new();
        ramp_bands(0.0, 0.7, 600.0, |a, b| half.push((a, b)));
        assert!(half.iter().all(|(_, hi)| *hi <= 0.7 + 1e-6));
    }

    #[test]
    fn zones_start_at_the_qt_amber_and_red_points() {
        // Ramp 0.66 and 0.90 on the -60..0 dBFS scale: -20.4 and -6.0 dBFS.
        let db_at = |t: f32| MIN_DB + t * -MIN_DB;
        assert!((db_at(RAMP[2]) + 20.4).abs() < 1e-4);
        assert!((db_at(RAMP[4]) + 6.0).abs() < 1e-4);
        // The dB scale is the bar length: 1 dB is 1/60 of it, so the conversions round-trip.
        assert!((db_to_meter(db_at(RAMP[2])) - RAMP[2]).abs() < 1e-5);
        assert!((db_to_meter(db_at(RAMP[4])) - RAMP[4]).abs() < 1e-5);
        // A tenth of a dB either side of each point lands in the right zone.
        assert_eq!(meter_zone(-20.5), Zone::Good);
        assert_eq!(meter_zone(-20.3), Zone::Warn);
        assert_eq!(meter_zone(-6.1), Zone::Warn);
        assert_eq!(meter_zone(-5.9), Zone::Bad);
        assert_eq!(meter_zone(MIN_DB), Zone::Good);
        assert_eq!(meter_zone(0.0), Zone::Bad);
        assert_eq!(zone_colour(Zone::Good), theme::meter_good());
        assert_eq!(zone_colour(Zone::Warn), theme::meter_warn());
        assert_eq!(zone_colour(Zone::Bad), theme::meter_bad());
    }

    #[test]
    fn strip_width_clamps_to_its_constants() {
        assert_eq!(strip_width(0.0), STRIP_MIN_W);
        assert_eq!(strip_width(-50.0), STRIP_MIN_W);
        assert_eq!(strip_width(1.0), STRIP_MIN_W);
        assert_eq!(strip_width(90.0), 90.0);
        assert_eq!(strip_width(STRIP_MAX_W + 40.0), STRIP_MAX_W);
        assert_eq!(strip_width(f32::INFINITY), STRIP_MAX_W);
        // The floor is the three 20 pt keys + two 4 pt gaps + the card padding.
        const { assert!(STRIP_MIN_W >= 3.0 * TOGGLE + 2.0 * GAP_XS + 2.0 * STRIP_PAD) };
        // ...and the fader/scale/meter rack plus the padding (85 pt).
        const {
            assert!(
                STRIP_MIN_W
                    >= 2.0 * STRIP_PAD
                        + FADER_COL_W
                        + FADER_SCALE_GAP
                        + SCALE_COL_W
                        + SCALE_GAP
                        + METER_COL_W
            )
        };
    }

    fn card(w: f32, h: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))
    }

    /// Overlap that tolerates a shared edge (two rects may touch).
    fn overlap(a: Rect, b: Rect) -> bool {
        a.left() < b.right() - 0.001
            && b.left() < a.right() - 0.001
            && a.top() < b.bottom() - 0.001
            && b.top() < a.bottom() - 0.001
    }

    #[test]
    fn one_grid_is_shared_by_every_strip_width() {
        for w in [STRIP_MIN_W, 86.0, STRIP_MAX_W] {
            let inner = card(w, 240.0).shrink(STRIP_PAD);
            let g = strip_layout(card(w, 240.0)).expect("an allowed strip holds the grid");
            assert_eq!(g.name.height(), STRIP_NAME_H);
            assert_eq!(g.controls.height(), STRIP_CONTROL_H);
            assert_eq!(g.db.height(), STRIP_DB_H);
            // Fixed rows sit on the 4/8 pt rhythm and never overlap.
            assert!((g.controls.top() - (g.name.bottom() + GAP_XS)).abs() < 1e-4);
            assert!((g.fader.top() - (g.controls.bottom() + GAP_S)).abs() < 1e-4);
            assert!((g.db.top() - (g.meters.bottom() + GAP_S)).abs() < 1e-4);
            assert!(!overlap(g.name, g.controls));
            assert!(!overlap(g.controls, g.fader));
            assert!(!overlap(g.controls, g.meters));
            assert!(!overlap(g.fader, g.db));
            assert!(!overlap(g.meters, g.db));
            // Fixed columns: a wider card does not make the fader or the meter wider.
            assert_eq!(g.fader.width(), FADER_COL_W);
            assert_eq!(g.meters.width(), METER_COL_W);
            let scale = g.scale.expect("every allowed strip width has the scale");
            assert_eq!(scale.width(), SCALE_COL_W);
            // The fader's column is 8 pt from the scale's label column...
            assert!((scale.left() - (g.fader.right() + FADER_SCALE_GAP)).abs() < 1e-4);
            assert!((FADER_SCALE_GAP - 8.0).abs() < 1e-6);
            // ...so the 14 pt thumb (centred in 20) keeps 11 pt of air from a label.
            let thumb_right = g.fader.center().x + 7.0;
            assert!(scale.left() - thumb_right >= 8.0);
            // Exactly the 4 pt gap from the labels to the meter, and no more.
            assert!((g.meters.left() - (scale.right() + SCALE_GAP)).abs() < 1e-4);
            assert!((SCALE_GAP - 4.0).abs() < 1e-6);
            // The lamp is above the bars; the bars fill the meter column.
            assert!(g.clip.bottom() <= g.bar0.top() + 1e-4);
            assert!(g.bar0.right() <= g.bar1.left());
            assert!(g.bar1.right() <= g.meters.right() + 1e-4);
            // Nothing leaves the card's padding, so nothing clips mid-glyph.
            for r in [
                g.name, g.controls, g.fader, g.meters, g.db, g.clip, g.bar0, g.bar1,
            ] {
                assert!(
                    r.left() >= inner.left() - 1e-4 && r.right() <= inner.right() + 1e-4,
                    "{r:?} leaves the inner card {w}"
                );
                assert!(
                    r.top() >= inner.top() - 1e-4 && r.bottom() <= inner.bottom() + 1e-4,
                    "{r:?} leaves the inner card {w}"
                );
            }
        }
    }

    #[test]
    fn the_control_row_holds_three_keys_without_overlap() {
        for w in [STRIP_MIN_W, 86.0, STRIP_MAX_W] {
            let inner = card(w, 240.0).shrink(STRIP_PAD);
            let g = strip_layout(card(w, 240.0)).unwrap();
            let [m, s, mon] = g.control_slots();
            for r in [m, s, mon] {
                assert_eq!(r.width(), TOGGLE);
                assert_eq!(r.height(), TOGGLE);
                assert!(r.right() <= inner.right() + 1e-4);
            }
            assert!(!overlap(m, s) && !overlap(s, mon));
            assert!((s.left() - (m.right() + GAP_XS)).abs() < 1e-4);
            assert!((mon.left() - (s.right() + GAP_XS)).abs() < 1e-4);
        }
    }

    #[test]
    fn faders_line_up_whatever_the_strip_height() {
        let tall = strip_layout(card(86.0, 420.0)).unwrap();
        let short = strip_layout(card(86.0, 240.0)).unwrap();
        // Everything above the rack is pinned to the card's top...
        assert_eq!(tall.name, short.name);
        assert_eq!(tall.controls, short.controls);
        // ...so the fader starts at the same y and only its length changes.
        assert_eq!(tall.fader.top(), short.fader.top());
        assert_eq!(tall.meters.top(), short.meters.top());
        assert!(tall.fader.height() > short.fader.height());
        // The readout is pinned to the bottom.
        assert!((tall.db.bottom() - (420.0 - STRIP_PAD)).abs() < 1e-4);
    }

    /// The narrowest dock this lane can find evidence for: the mixer dock's own
    /// ~250 pt note in this file. Two 86 pt strips plus their 4 pt gap and the dock
    /// body padding must fit, and each strip must keep its 8 pt card padding.
    #[test]
    fn two_strips_fit_the_narrowest_mixer_dock() {
        let dock = 250.0;
        let body = dock - 2.0 * theme::pad();
        let strip = strip_width(86.0);
        assert!(
            2.0 * strip + GAP_XS <= body,
            "two strips and their gap need {} of {body}",
            2.0 * strip + GAP_XS
        );
        let g = strip_layout(card(strip, 240.0)).unwrap();
        let inner = card(strip, 240.0).shrink(STRIP_PAD);
        assert_eq!(inner.left(), STRIP_PAD);
        assert!(inner.width() >= 3.0 * TOGGLE + 2.0 * GAP_XS);
        assert!(
            inner.width() >= FADER_COL_W + FADER_SCALE_GAP + SCALE_COL_W + SCALE_GAP + METER_COL_W
        );
        // The scale still fits beside the fader and the meter at the app's width.
        assert!(g.scale.is_some());
    }

    #[test]
    fn the_name_drops_one_size_before_it_ellipsises() {
        // Whole name at body (12) when it fits, exactly included.
        assert_eq!(name_fit(60.0, 55.0, 60.0), NameFit::Body);
        // Body does not fit, but the whole name at micro (11) does.
        assert_eq!(name_fit(61.0, 55.0, 60.0), NameFit::Micro);
        assert_eq!(name_fit(61.0, 60.0, 60.0), NameFit::Micro);
        // Not even micro: only then an ellipsis.
        assert_eq!(name_fit(61.0, 61.0, 60.0), NameFit::Ellipsis);
    }

    #[test]
    fn the_ellipsis_never_floats_after_a_space() {
        // `fits` is about the prefix; the ellipsis is the extra character.
        let six = |s: &str| s.chars().count() < 6;
        assert_eq!(ellipsis_prefix("Soundboard", six), "Sound…");
        assert_eq!(ellipsis_prefix("Desktop Audio", six), "Deskt…");
        // The cut lands on the space after "Desktop": it is trimmed, not kept.
        let nine = |s: &str| s.chars().count() < 9;
        assert_eq!(ellipsis_prefix("Desktop Audio", nine), "Desktop…");
        // A stored trailing space is never a glyph of the name.
        assert_eq!(ellipsis_prefix("Desktop ", nine), "Desktop…");
    }

    /// The strip is `max(dock body height, 240)` tall in `app.rs`; the readout is the
    /// last 16 pt inside the 8 pt padding, so at the smallest strip the app draws the
    /// `0.0 dB` line is inside the card, and it stays inside on a shorter card.
    #[test]
    fn the_readout_is_inside_the_smallest_strip_the_app_draws() {
        let g = strip_layout(card(86.0, 240.0)).unwrap();
        assert!((g.db.bottom() - (240.0 - STRIP_PAD)).abs() < 1e-4);
        assert!((g.db.top() - (g.meters.bottom() + GAP_S)).abs() < 1e-4);
        assert!(g.fader.height() >= 16.0);
        // A caller that hands the strip less than 240 still keeps every row inside it
        // (the rack shrinks; the fixed rows do not move).
        let g = strip_layout(card(86.0, 140.0)).unwrap();
        assert!((g.db.bottom() - (140.0 - STRIP_PAD)).abs() < 1e-4);
        assert!(g.db.top() > g.controls.bottom());
        assert!(g.fader.height() > 0.0);
    }

    #[test]
    fn the_scale_labels_every_ten_db_and_handles_zero_and_silence() {
        for (db, want) in [
            (0.0, "0"),
            (-10.0, "-10"),
            (-20.0, "-20"),
            (-30.0, "-30"),
            (-40.0, "-40"),
            (-60.0, "-60"),
        ] {
            assert_eq!(scale_label(db), want);
        }
        // Unity is never "-0", and the silence floor is named rather than faked.
        assert_eq!(scale_label(-0.0), "0");
        assert_eq!(scale_label(f32::NEG_INFINITY), "-inf");
        assert_eq!(peak_text(MIN_DB), "-inf");
        assert_eq!(peak_text(-12.34), "-12.3");
    }

    #[test]
    fn the_horizontal_meter_reserves_a_fixed_peak_column() {
        for width in [120.0, 236.0] {
            let m = meter_layout(card(width, 26.0), false);
            assert_eq!(m.readout.width(), METER_READOUT_W);
            assert_eq!(m.readout.right(), width);
            assert!(!overlap(m.bars, m.clip));
            assert!(!overlap(m.bars, m.readout));
            assert!(!overlap(m.clip, m.readout));
            // A fixed 4 pt gap from the bars to the scale and from the bars to the lamp.
            assert!((m.scale.top() - (m.bars.bottom() + GAP_XS)).abs() < 1e-4);
            assert!((m.clip.left() - (m.bars.right() + GAP_XS)).abs() < 1e-4);
            assert!((m.readout.left() - (m.clip.right() + GAP_XS)).abs() < 1e-4);
            // The scale is a function of the bars alone: the number beside it cannot reflow it.
            assert!((m.scale.width() - m.bars.width()).abs() < 1e-4);
        }
        // 11 pt labels under a 4 pt gap still fit the 26 pt row app.rs allocates.
        let m = meter_layout(card(236.0, 26.0), false);
        assert!(m.scale.top() + 14.0 <= 26.0 + 2.0);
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

    fn reading(integrated: Option<f32>, peak: Option<f32>, lra: Option<f32>) -> LoudnessSnapshot {
        LoudnessSnapshot {
            integrated_lufs: integrated,
            short_term_lufs: integrated,
            true_peak_dbtp: peak,
            lra_lu: lra,
            updated_ms: 1_000,
            limiter_reduction_db: 0.0,
            limiter_threshold_db: -0.8,
        }
    }

    #[test]
    fn loudness_verdict_speaks_plainly_and_uses_the_band() {
        let s = reading(Some(-14.0), Some(-3.0), Some(2.0));
        let v = loudness_verdict(Some(&s), -14, 2_000);
        assert_eq!(v.state, LoudnessState::OnTarget);
        assert_eq!(v.text(), "Loudness: on target");
        assert!(v.delta.abs() < 1e-4);

        let s = reading(Some(-26.0), None, None);
        let v = loudness_verdict(Some(&s), -14, 2_000);
        assert_eq!(v.state, LoudnessState::Quiet);
        assert_eq!(v.text(), "Loudness: 12 LU under target");
        assert!((v.delta + 12.0).abs() < 1e-4);

        let s = reading(Some(-9.0), None, None);
        let v = loudness_verdict(Some(&s), -14, 2_000);
        assert_eq!(v.state, LoudnessState::Loud);
        assert_eq!(v.text(), "Loudness: 5 LU over target");

        // Just inside/outside the ±1 LU band.
        let band = reading(Some(-15.0), None, None);
        assert_eq!(
            loudness_verdict(Some(&band), -14, 2_000).state,
            LoudnessState::OnTarget
        );
        let outside = reading(Some(-15.1), None, None);
        assert_eq!(
            loudness_verdict(Some(&outside), -14, 2_000).state,
            LoudnessState::Quiet
        );

        // No snapshot, no integrated value, and a stale reading are all unknown.
        let unknown = loudness_verdict(None, -14, 2_000);
        assert_eq!(unknown.state, LoudnessState::Unknown);
        assert_eq!(unknown.text(), "Loudness: no reading yet");
        assert_eq!(unknown.delta, 0.0);
        assert_eq!(
            loudness_verdict(Some(&reading(None, None, None)), -14, 2_000).state,
            LoudnessState::Unknown
        );
        assert_eq!(
            loudness_verdict(Some(&s), -14, 1_000 + LOUDNESS_FRESH_MS + 1).state,
            LoudnessState::Unknown
        );
        // Boundary: exactly 5 s old still counts.
        assert_eq!(
            loudness_verdict(Some(&s), -14, 1_000 + LOUDNESS_FRESH_MS).state,
            LoudnessState::Loud
        );
    }

    #[test]
    fn the_verdict_line_is_one_sentence_with_one_unit() {
        // The drawn line: the sentence, then the reading in LU. No bare numbers and
        // no second unit; Unknown never gets a parenthetical.
        let roomy = |_: &str| 0.0;
        let quiet = loudness_verdict(Some(&reading(Some(-26.3), None, None)), -14, 2_000);
        assert_eq!(
            verdict_line(&quiet, 300.0, roomy),
            "Loudness: 12 LU under target  (reading -12.3 LU)"
        );
        let loud = loudness_verdict(Some(&reading(Some(-9.0), None, None)), -14, 2_000);
        assert_eq!(
            verdict_line(&loud, 300.0, roomy),
            "Loudness: 5 LU over target  (reading +5.0 LU)"
        );
        let on_target = loudness_verdict(Some(&reading(Some(-14.0), None, None)), -14, 2_000);
        assert_eq!(
            verdict_line(&on_target, 300.0, roomy),
            "Loudness: on target  (reading +0.0 LU)"
        );
        let unknown = loudness_verdict(None, -14, 2_000);
        assert_eq!(
            verdict_line(&unknown, 300.0, roomy),
            "Loudness: no reading yet"
        );

        // A row too narrow for the parenthetical keeps the sentence whole instead of
        // drawing half a number: the sentence is 153 pt, the full line 252 pt at 12 pt.
        let tight = |s: &str| if s.contains("reading") { 252.4 } else { 153.1 };
        assert_eq!(
            verdict_line(&quiet, 226.0, tight),
            "Loudness: 12 LU under target"
        );
        assert_eq!(
            verdict_line(&quiet, 253.0, tight),
            "Loudness: 12 LU under target  (reading -12.3 LU)"
        );
        // Unknown stays the sentence even when the row is wide.
        assert_eq!(
            verdict_line(&unknown, 900.0, tight),
            "Loudness: no reading yet"
        );
    }

    #[test]
    fn loudness_peaks_warn_only_above_minus_one_and_only_when_fresh() {
        let at = reading(Some(-14.0), Some(LOUDNESS_CLIP_DBTP), None);
        assert!(!loudness_peaks_clipping(Some(&at), 2_000));
        let over = reading(Some(-14.0), Some(-0.9), None);
        assert!(loudness_peaks_clipping(Some(&over), 2_000));
        assert!(!loudness_peaks_clipping(None, 2_000));
        assert!(!loudness_peaks_clipping(
            Some(&over),
            1_000 + LOUDNESS_FRESH_MS + 1
        ));
    }

    #[test]
    fn loudness_target_cycles_presets_and_remembers_custom() {
        let mut t = LoudnessTarget::default();
        assert_eq!(t.label(), "Streaming -14");
        assert_eq!(t.target(), LOUDNESS_STREAMING_TARGET);

        t.cycle();
        assert_eq!(t.preset(), LoudnessPreset::Broadcast);
        assert_eq!(t.label(), "Broadcast -23");
        assert_eq!(t.target(), LOUDNESS_BROADCAST_TARGET);

        t.cycle();
        assert_eq!(t.preset(), LoudnessPreset::Custom);
        assert_eq!(t.label(), "Custom -18");
        assert_eq!(t.target(), LOUDNESS_CUSTOM_DEFAULT);

        t.set_custom(-20);
        assert_eq!(t.label(), "Custom -20");
        assert_eq!(t.target(), -20);

        // Cycling away and back restores the custom number.
        t.cycle();
        assert_eq!(t.preset(), LoudnessPreset::Streaming);
        t.cycle();
        t.cycle();
        assert_eq!(t.label(), "Custom -20");

        // The editor clamps rather than accepting a nonsense target.
        t.set_custom(-100);
        assert_eq!(t.target(), LOUDNESS_TARGET_MIN);
        t.set_custom(10);
        assert_eq!(t.target(), LOUDNESS_TARGET_MAX);
    }

    #[test]
    fn loudness_details_use_human_labels_and_admit_missing_readings() {
        let s = reading(Some(-26.0), Some(-1.5), Some(6.0));
        let d = loudness_details(Some(&s), 2_000);
        assert_eq!(d[0], "Average loudness: -26.0 LUFS");
        assert_eq!(d[1], "Highest peaks: -1.5 dBTP");
        assert_eq!(d[2], "Volume variation: 6.0 LU");

        // Every line says so on its own rather than borrowing a neighbour.
        for line in loudness_details(Some(&s), 1_000 + LOUDNESS_FRESH_MS + 1) {
            assert!(line.ends_with("no reading yet"), "{line}");
        }
        for line in loudness_details(None, 2_000) {
            assert!(line.ends_with("no reading yet"), "{line}");
        }
    }

    #[test]
    fn loudness_target_survives_serialization_and_missing_fields() {
        let mut t = LoudnessTarget::default();
        t.cycle();
        t.set_custom(-19);
        let json = serde_json::to_string(&t).expect("target serializes");
        let back: LoudnessTarget = serde_json::from_str(&json).expect("target deserializes");
        assert_eq!(back, t);
        assert_eq!(back.label(), "Custom -19");

        // An old profile without the fields gets the documented default.
        let back: LoudnessTarget = serde_json::from_str("{}").expect("empty object is valid");
        assert_eq!(back, LoudnessTarget::default());
        assert_eq!(back.label(), "Streaming -14");
    }

    fn linear(byte: u8) -> f64 {
        let channel = byte as f64 / 255.0;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    fn zone_luminance(color: Color32) -> f64 {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// The tick is black with alpha; composite it over the zone before measuring.
    fn tick_ratio(zone: Color32) -> f64 {
        let alpha = theme::peak_hold_tick().a() as f64 / 255.0;
        let tick = (1.0 - alpha) * zone_luminance(zone);
        let background = zone_luminance(zone);
        (background.max(tick) + 0.05) / (background.min(tick) + 0.05)
    }

    #[test]
    fn peak_hold_tick_is_visible_on_green_amber_and_red() {
        for (name, zone) in [
            ("green", theme::meter_good()),
            ("amber", theme::meter_warn()),
            ("red", theme::meter_bad()),
        ] {
            let measured = tick_ratio(zone);
            assert!(
                measured >= 3.0,
                "peak-hold tick on {name}: {measured:.2}:1 (UI floor 3.0)"
            );
        }
    }

    #[test]
    fn focus_ring_is_visible_on_the_dock_surface_and_mixer_well() {
        for palette in theme::PALETTES {
            let accent = zone_luminance(palette.accent);
            for (name, background) in [("surface", palette.surface), ("bg", palette.bg)] {
                let ratio = {
                    let background = zone_luminance(background);
                    (accent.max(background) + 0.05) / (accent.min(background) + 0.05)
                };
                assert!(
                    ratio >= 3.0,
                    "{} focus ring on {name}: {ratio:.2}:1",
                    palette.name
                );
            }
        }
    }

    #[test]
    fn meter_sentences_spell_out_the_value_and_clip_state() {
        assert_eq!(
            meter_sentence("Microphone", MIN_DB, false),
            "Microphone, no signal, not clipping"
        );
        assert_eq!(
            meter_sentence("Microphone", -6.0, false),
            "Microphone, peak -6.0 dB, not clipping"
        );
        assert_eq!(
            meter_sentence("Microphone", 0.0, true),
            "Microphone, peak 0.0 dB, clipping"
        );
        // Colour is never the only signal: the clip lamp is named in the sentence.
        assert!(!meter_sentence("Microphone", 0.0, true).contains("green"));
    }

    #[test]
    fn strip_names_are_human_and_never_internal() {
        let names = [
            "Microphone mute".to_string(),
            "Microphone solo".to_string(),
            "Microphone monitoring".to_string(),
            format!("Microphone, {}", db_text(-6.3)),
        ];
        for name in names {
            assert!(!name.trim().is_empty());
            assert!(!name.contains('_'));
            assert!(!name.to_lowercase().contains("strip"));
            assert!(!name.to_lowercase().contains("fader"));
        }
        assert_eq!(db_text(-6.3), "-6.3 dB");
        assert_eq!(db_text(-100.0), "-inf dB");
        assert_eq!(db_text(0.0), "0.0 dB");
    }

    #[test]
    fn limiter_bar_fraction_is_clamped_at_full_scale() {
        assert_eq!(limiter_fraction(0.0), 0.0);
        assert_eq!(limiter_fraction(6.0), 0.5);
        assert_eq!(limiter_fraction(12.0), 1.0);
        assert_eq!(limiter_fraction(20.0), 1.0);
        assert_eq!(limiter_fraction(-3.0), 0.0);
    }

    #[test]
    fn limiter_ramp_starts_at_warn_and_ends_at_live() {
        assert_eq!(limiter_ramp_colour(0.0), theme::meter_warn());
        assert_eq!(limiter_ramp_colour(1.0), theme::meter_bad());
        // The middle is a blend, not one of the two ends.
        let middle = limiter_ramp_colour(0.5);
        assert_ne!(middle, theme::meter_warn());
        assert_ne!(middle, theme::meter_bad());
    }

    #[test]
    fn limiter_reduction_is_its_accessibility_sentence() {
        assert_eq!(limiter_sentence(0.0), "Limiter, 0.0 dB of reduction");
        assert_eq!(limiter_sentence(3.2), "Limiter, 3.2 dB of reduction");
        assert_eq!(limiter_sentence(14.0), "Limiter, 14.0 dB of reduction");
        // Negative values are not a thing the engine reports; the row clamps them.
        assert_eq!(limiter_sentence(-2.0), "Limiter, 0.0 dB of reduction");
    }

    #[test]
    fn a_settled_limiter_asks_for_no_frame() {
        assert!(!limiter_needs_frame(0.0, 0.0));
        assert!(!limiter_needs_frame(3.2, 3.2));
        assert!(!limiter_needs_frame(3.2, 3.205));
        assert!(limiter_needs_frame(3.2, 3.3));
        assert!(limiter_needs_frame(3.2, 0.0));
    }
}
