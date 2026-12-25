//! Eric, the pre-stream helper's body: the **Box**.
//!
//! One character, drawn from egui primitives only — rounded rectangles, circles, lines, one
//! ellipse and one gradient mesh. No texture, no image, no blur, no font glyph. The geometry is
//! authored in a 150×150 design space (body 116×92, radius 22) and scaled to 48 px in the panel,
//! where the fine chassis detail is dropped and the silhouette, face, antenna and mouth carry.
//!
//! The parts are produced as a testable display list ([`Part`]) in design coordinates and painted
//! through one transform, so a tilt/sway rotates the whole figure without rotating any
//! individual rectangle. [`parts_for`] is pure; the tests assert the mood → shape mapping, not
//! pixels.
//!
//! Life: a 0.5 Hz sway (±1.5°) with a counter-phase 1 px bob, a blink every 2–5 s (90 ms close +
//! 60 ms open), a 120 ms twitch every 6–14 s (2° jolt + antenna wobble), a bulb breathing
//! 0.35–0.7 at ~1 Hz, and pupils that ease toward the pointer over 60 ms. The schedule comes
//! from a tiny LCG held in [`Eric`] — never `rand`, never a per-frame random call.
//!
//! Budget: ~30 primitives per frame when detailed (22 at 48 px), no textures, one small gradient
//! mesh; per-frame work is a handful of floats, the blink/twitch schedule and one pupil lerp.
//! The host calls [`Eric::show`] only while the panel is on screen and it asks for its own next
//! repaint: 16 ms while moving, 33 ms with reduce-motion (blink only), none when frozen. Closing
//! the panel stops the loop because nothing reschedules.
//!
//! Accessibility: the figure is allocated with [`egui::Sense::hover`] and given no widget info,
//! so it never enters the accessibility tree. Quips are ordinary labels and carry the words.

#![allow(dead_code)] // the app.rs lane wires Prefs::from_settings (see docs/archive/APP-ERIC.md)

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Color32, Mesh, Pos2, Rect, RichText, Shape, Stroke, Vec2};

use crate::theme;

const DESIGN: f32 = 150.0;
/// Below this rect height the chassis detail (vents, rivets, badge, cheeks, sheen) is skipped.
const DETAIL_MIN_PX: f32 = 96.0;
/// Blink: 90 ms close + 60 ms open.
const BLINK_SECS: f64 = 0.15;
const CLOSE_SECS: f64 = 0.09;
/// Twitch: 120 ms.
const TWITCH_SECS: f64 = 0.12;
/// Pupils move at most this far, in design units (≈3 px at 48 px).
const PUPIL_MAX: f32 = 9.0;

/// What the shell's settings say about the character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// `settings.ui.eric_animated` (default on): off freezes him completely, blinking included.
    pub animated: bool,
    /// `settings.ui.eric_quips` (default on): off leaves the plain explanations only.
    pub quips: bool,
    /// `settings.ui.reduce_motion`: no sway, no twitch, no bulb breathing; blinking stays.
    pub reduce_motion: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            animated: true,
            quips: true,
            reduce_motion: false,
        }
    }
}

impl Prefs {
    /// Read the three switches out of a profile.
    pub fn from_settings(s: &ferrous_core::Settings) -> Self {
        Self {
            animated: s.ui.eric_animated,
            quips: s.ui.eric_quips,
            // The shell's legacy accessibility flag. (`ui.motion` is no longer a control and
            // defaults to 0, so treating it as "reduce motion" would freeze every new profile.)
            reduce_motion: s.ui.reduce_motion,
        }
    }

    /// Sway, twitch and bulb breathing are allowed.
    pub fn motion(self) -> bool {
        self.animated && !self.reduce_motion
    }
}

/// The eight poses the Box knows. A mood is numbers (brows, mouth, arms, bulb, tilt); the painter
/// reads it once per frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Idle,
    Blink,
    Look,
    Warning,
    Talking,
    Celebrate,
    Think,
    Sleepy,
}

impl Mood {
    /// The extra body tilt this mood adds, in degrees.
    pub fn tilt(self) -> f32 {
        match self {
            Self::Idle | Self::Blink => 0.0,
            Self::Look => 1.5,
            Self::Warning => -6.0,
            Self::Talking => 3.0,
            Self::Celebrate => -2.0,
            Self::Think => 7.0,
            Self::Sleepy => 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowStyle {
    Flat,
    Angry,
    OneUp,
    Happy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouthKind {
    Smile,
    Flat,
    Open,
    Grin,
    Small,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulbColor {
    Ok,
    Warn,
    Dim,
}

/// One drawable piece, in design coordinates (0,0 = body centre, 150×150 box). The painter
/// applies sway/tilt; tests read this list.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Shadow {
        center: Pos2,
        radius: Vec2,
    },
    Foot {
        rect: Rect,
        top: Rect,
    },
    Arm {
        side: i8,
        shoulder: Pos2,
        elbow: Pos2,
        hand: Pos2,
        spec: Pos2,
        raised: bool,
    },
    SideCap {
        rect: Rect,
    },
    Body {
        rect: Rect,
        radius: f32,
    },
    Seam {
        a: Pos2,
        b: Pos2,
    },
    Vent {
        a: Pos2,
        b: Pos2,
    },
    Rivet {
        center: Pos2,
    },
    Badge {
        rect: Rect,
        play: [Pos2; 3],
    },
    FacePlate {
        rect: Rect,
    },
    Screen {
        rect: Rect,
        sheen: Option<[Pos2; 4]>,
    },
    Eye {
        rect: Rect,
        open: f32,
        pupil: Pos2,
        spec: Pos2,
    },
    Eyelid {
        rect: Rect,
    },
    Brow {
        style: BrowStyle,
        points: Vec<Pos2>,
    },
    Mouth {
        kind: MouthKind,
        rect: Rect,
        tongue: Option<Rect>,
    },
    Cheek {
        center: Pos2,
        radius: f32,
    },
    AntennaJoint {
        center: Pos2,
        radius: f32,
    },
    AntennaStem {
        a: Pos2,
        b: Pos2,
    },
    BulbRing {
        center: Pos2,
        radius: f32,
        alpha: f32,
    },
    Bulb {
        center: Pos2,
        radius: f32,
        glow: f32,
        color: BulbColor,
        spec: Pos2,
    },
}

/// One frame of the character. `mood` is the effective pose; the floats are the continuous life
/// layered on top of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub mood: Mood,
    /// Sway, degrees.
    pub lean: f32,
    /// Vertical bob, design units.
    pub bob: f32,
    /// Twitch jolt, degrees.
    pub jolt: f32,
    /// Antenna sideways offset, design units.
    pub antenna: f32,
    /// 0 = closed, 1 = open.
    pub eye_open: f32,
    /// Pupil offset from each eye's centre, design units (capped at ±9).
    pub pupil: Vec2,
    /// The speaking mouth is in its open half-frame.
    pub mouth_open: bool,
    /// Bulb glow, 0.35–0.7.
    pub bulb: f32,
}

impl Pose {
    pub const fn rest(mood: Mood) -> Self {
        Self {
            mood,
            lean: 0.0,
            bob: 0.0,
            jolt: 0.0,
            antenna: 0.0,
            eye_open: 1.0,
            pupil: Vec2::ZERO,
            mouth_open: false,
            bulb: 0.5,
        }
    }
}

/// True when the box is drawn large enough for the fine chassis detail.
pub fn shows_detail(rect: Rect) -> bool {
    rect.height() >= DETAIL_MIN_PX
}

#[derive(Clone, Debug)]
pub struct Eric {
    rng: u64,
    first: Option<f64>,
    next_blink: f64,
    blink_start: Option<f64>,
    next_twitch: f64,
    twitch_start: Option<f64>,
    speaking_until: f64,
    last_voice: Option<&'static str>,
    last_seen: f64,
    last_tick: f64,
    last_input: f64,
    last_pointer: Option<Pos2>,
    pupil: Vec2,
}

impl Default for Eric {
    fn default() -> Self {
        Self::new(0x0F_E2_20_25)
    }
}

impl Eric {
    pub fn new(seed: u64) -> Self {
        Self {
            // Mixing the seed once keeps 0 as usable as any other value.
            rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1),
            first: None,
            next_blink: 0.0,
            blink_start: None,
            next_twitch: 0.0,
            twitch_start: None,
            speaking_until: -1.0,
            last_voice: None,
            last_seen: -1.0,
            last_tick: 0.0,
            last_input: 0.0,
            last_pointer: None,
            pupil: Vec2::ZERO,
        }
    }

    /// Seeded from the wall clock once per run: Eric differs between sessions but never
    /// re-rolls within one.
    pub fn seeded_now() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x0FE2_2025);
        Self::new(seed)
    }

    fn next_u32(&mut self) -> u32 {
        self.rng = self
            .rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.rng >> 33) as u32
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        let unit = self.next_u32() as f64 / u32::MAX as f64;
        lo + unit * (hi - lo)
    }

    fn speaking(&self, now: f64) -> bool {
        now < self.speaking_until
    }

    /// Advances the schedules and returns the pose at `now` (egui's seconds-since-start clock).
    pub fn tick(
        &mut self,
        now: f64,
        prefs: Prefs,
        pointer: Option<Pos2>,
        rect: Rect,
        mood: Mood,
    ) -> Pose {
        if !prefs.animated {
            // A frozen Eric keeps no clock: unfreezing starts cleanly instead of firing the
            // twitch that was due an hour ago.
            self.first = None;
            self.blink_start = None;
            self.twitch_start = None;
            self.last_voice = None;
            let mut rest = Pose::rest(mood);
            if mood == Mood::Blink {
                rest.eye_open = 0.0;
            }
            return rest;
        }

        if self.first.is_none() {
            self.first = Some(now);
            self.next_blink = now + self.range(2.0, 5.0);
            self.next_twitch = now + self.range(6.0, 14.0);
            self.last_tick = now;
            self.last_input = now;
        }
        let first = self.first.unwrap_or(now);

        if now >= self.next_blink {
            self.blink_start = Some(now);
            self.next_blink = now + self.range(2.0, 5.0);
        }
        if prefs.motion() && now >= self.next_twitch {
            self.twitch_start = Some(now);
            self.next_twitch = now + self.range(6.0, 14.0);
        }

        let t = (now - first) as f32;
        let motion = prefs.motion();
        let mut antenna = if motion {
            (std::f32::consts::PI * t + 1.1).sin() * 1.4
        } else {
            0.0
        };
        let mut jolt = 0.0;
        if motion {
            if let Some(start) = self.twitch_start {
                let p = ((now - start) / TWITCH_SECS) as f32;
                if (0.0..1.0).contains(&p) {
                    let env = (std::f32::consts::PI * p).sin();
                    jolt = 2.0 * env;
                    antenna += 3.0 * env;
                }
            }
        }
        let bulb = if motion {
            // 1 Hz, alpha 0.35–0.7.
            0.525 + 0.175 * (std::f32::consts::TAU * t).sin()
        } else {
            0.5
        };

        // Pupils: 60 ms ease toward the pointer, capped at 3 px at the 48 px render.
        let s = (rect.height() / DESIGN).max(0.001);
        let body = rect.center() + vec2(0.0, 9.0 * s);
        let target = pointer
            .map(|p| (p - body) / s)
            .map(|v| {
                if v.length() > PUPIL_MAX {
                    v * (PUPIL_MAX / v.length())
                } else {
                    v
                }
            })
            .unwrap_or(Vec2::ZERO);
        let dt = (now - self.last_tick).clamp(0.0, 0.1);
        self.last_tick = now;
        let k = (1.0 - (-dt / 0.06).exp()) as f32;
        self.pupil += (target - self.pupil) * k;

        if let Some(p) = pointer {
            if self.last_pointer.is_none_or(|q| q.distance(p) > 0.5) {
                self.last_pointer = Some(p);
                self.last_input = now;
            }
        }
        let over_robot = pointer.is_some_and(|p| rect.contains(p));
        let idle = now - self.last_input;
        let effective = if matches!(
            mood,
            Mood::Warning | Mood::Celebrate | Mood::Think | Mood::Sleepy | Mood::Look | Mood::Blink
        ) {
            mood
        } else if self.speaking(now) {
            Mood::Talking
        } else if over_robot {
            Mood::Think
        } else if idle > 25.0 {
            Mood::Sleepy
        } else if self.pupil.length() > 1.5 {
            Mood::Look
        } else {
            mood
        };
        // Two mouth frames per ~250 ms while a quip is being delivered.
        let mouth_open = self.speaking(now) && ((now * 8.0) as i64) % 2 == 0;

        let mut pose = Pose {
            mood: effective,
            lean: if motion {
                (std::f32::consts::PI * t).sin() * 1.5
            } else {
                0.0
            },
            bob: if motion {
                -(std::f32::consts::PI * t).sin() * 1.0
            } else {
                0.0
            },
            jolt,
            antenna,
            eye_open: blink_curve(now, self.blink_start),
            pupil: self.pupil,
            mouth_open,
            bulb,
        };
        if effective == Mood::Blink {
            pose.eye_open = 0.0;
        }
        pose
    }

    /// Opens the mouth for a moment when a quip appears. Called by the panel when the top
    /// advice changes; never once per frame, so he does not flap forever. A gap of more than
    /// three quarters of a second means the card was closed and reopened, so the same advice
    /// greets the person again.
    pub fn say(&mut self, now: f64, voice: Option<&'static str>) {
        let reopened = now - self.last_seen > 0.75;
        if voice != self.last_voice || (voice.is_some() && reopened) {
            self.last_voice = voice;
            if voice.is_some() {
                self.speaking_until = now + 2.4;
            }
        }
        self.last_seen = now;
    }

    /// Draws the Box into `rect` (about 56×56 points). `mood` is the base pose; the character
    /// may switch to Talking, Think, Look, Sleepy or Blink itself from the pointer and the clock.
    /// `pointing` is the hovered advice row's centre relative to the robot's, in screen points.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        prefs: Prefs,
        mood: Mood,
        pointing: Option<f32>,
        voice: Option<&'static str>,
    ) {
        let now = ui.input(|i| i.time);
        self.say(now, voice);
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let pose = self.tick(now, prefs, pointer, rect, mood);
        let point = pointing.map(|dy| dy / (rect.height() / DESIGN).max(0.001));
        let parts = parts_for(&pose, shows_detail(rect), point);
        paint(ui, rect, &pose, &parts);
        if prefs.animated {
            let ms = if prefs.motion() { 16 } else { 33 };
            ui.ctx().request_repaint_after(Duration::from_millis(ms));
        }
    }
}

fn blink_curve(now: f64, start: Option<f64>) -> f32 {
    if let Some(s) = start {
        let p = now - s;
        if (0.0..BLINK_SECS).contains(&p) {
            return if p < CLOSE_SECS {
                1.0 - (p / CLOSE_SECS) as f32
            } else {
                ((p - CLOSE_SECS) / (BLINK_SECS - CLOSE_SECS)) as f32
            };
        }
    }
    1.0
}

fn blink_active(now: f64, start: Option<f64>) -> bool {
    start.is_some_and(|s| (0.0..BLINK_SECS).contains(&(now - s)))
}

// ---------------------------------------------------------------------------------------------
// Mood → parts

fn brow_style(mood: Mood) -> BrowStyle {
    match mood {
        Mood::Warning => BrowStyle::Angry,
        Mood::Celebrate => BrowStyle::Happy,
        Mood::Think => BrowStyle::OneUp,
        _ => BrowStyle::Flat,
    }
}

fn bulb_color(mood: Mood) -> BulbColor {
    match mood {
        Mood::Warning => BulbColor::Warn,
        Mood::Think | Mood::Sleepy => BulbColor::Dim,
        _ => BulbColor::Ok,
    }
}

fn bulb_rgb(color: BulbColor) -> Color32 {
    match color {
        BulbColor::Ok => theme::meter_good(),
        BulbColor::Warn => theme::meter_warn(),
        BulbColor::Dim => theme::accent().linear_multiply(0.5),
    }
}

fn mouth_kind(mood: Mood, open: bool) -> MouthKind {
    if open && !matches!(mood, Mood::Think | Mood::Sleepy) {
        return MouthKind::Open;
    }
    match mood {
        Mood::Warning => MouthKind::Flat,
        Mood::Celebrate => MouthKind::Grin,
        Mood::Talking => MouthKind::Open,
        Mood::Think | Mood::Sleepy => MouthKind::Small,
        _ => MouthKind::Smile,
    }
}

fn mouth_rect(kind: MouthKind) -> Rect {
    let size = match kind {
        MouthKind::Smile => vec2(18.0, 8.0),
        MouthKind::Flat => vec2(14.0, 4.0),
        MouthKind::Open => vec2(18.0, 12.0),
        MouthKind::Grin => vec2(28.0, 11.0),
        MouthKind::Small => vec2(5.0, 4.0),
    };
    Rect::from_center_size(pos2(0.0, 9.0), size)
}

fn brow_points(mood: Mood) -> (Vec<Pos2>, Vec<Pos2>) {
    let flat_l = vec![pos2(-32.0, -24.0), pos2(-14.0, -24.0)];
    let flat_r = vec![pos2(14.0, -24.0), pos2(32.0, -24.0)];
    match mood {
        Mood::Warning => (
            vec![pos2(-32.0, -27.0), pos2(-14.0, -21.0)],
            vec![pos2(32.0, -27.0), pos2(14.0, -21.0)],
        ),
        Mood::Celebrate => (
            vec![pos2(-32.0, -23.0), pos2(-23.0, -27.0), pos2(-14.0, -23.0)],
            vec![pos2(14.0, -23.0), pos2(23.0, -27.0), pos2(32.0, -23.0)],
        ),
        Mood::Think => (flat_l, vec![pos2(14.0, -28.0), pos2(32.0, -28.0)]),
        _ => (flat_l, flat_r),
    }
}

/// (shoulder, elbow, hand) for one arm, in design units.
fn arm_points(side: i8, mood: Mood, point: Option<f32>) -> (Pos2, Pos2, Pos2) {
    let x = side as f32;
    let shoulder = pos2(59.0 * x, 16.0);
    let idle = (shoulder, pos2(70.0 * x, 24.0), pos2(64.0 * x, 34.0));
    match mood {
        Mood::Warning | Mood::Talking | Mood::Think if side > 0 => {
            let (hx, hy) = match mood {
                Mood::Warning => (76.0, point.unwrap_or(-26.0)),
                Mood::Talking => (78.0, point.unwrap_or(4.0)),
                _ => (74.0, 6.0),
            };
            let hy = hy.clamp(-42.0, 30.0);
            let ey = 16.0 + (hy - 16.0) * 0.3;
            (shoulder, pos2(72.0, ey), pos2(hx, hy))
        }
        Mood::Celebrate => (shoulder, pos2(72.0 * x, -8.0), pos2(64.0 * x, -34.0)),
        Mood::Sleepy => (shoulder, pos2(70.0 * x, 26.0), pos2(64.0 * x, 36.0)),
        _ => idle,
    }
}

/// The pure display list for a pose. `detail` adds the chassis parts (vents, rivets, badge,
/// cheeks, screen sheen); `point` is the hovered row's height in design units, for the pointing
/// arm.
pub fn parts_for(pose: &Pose, detail: bool, point: Option<f32>) -> Vec<Part> {
    let mood = pose.mood;
    let mut v = Vec::with_capacity(if detail { 38 } else { 24 });

    // 1. ground shadow
    v.push(Part::Shadow {
        center: pos2(0.0, 66.0),
        radius: vec2(46.0, 7.0),
    });

    // 2. feet
    for side in [-1.0f32, 1.0] {
        let rect = Rect::from_center_size(pos2(side * 24.0, 52.0), vec2(22.0, 14.0));
        let top = Rect::from_min_max(rect.left_top(), pos2(rect.right(), rect.top() + 4.0));
        v.push(Part::Foot { rect, top });
    }

    // 3. arms
    for side in [-1i8, 1] {
        let (shoulder, elbow, hand) = arm_points(side, mood, point);
        v.push(Part::Arm {
            side,
            shoulder,
            elbow,
            hand,
            spec: hand + vec2(-1.2, -1.2),
            raised: hand.y < shoulder.y - 2.0,
        });
    }

    // 4. side caps (ear blocks)
    for side in [-1.0f32, 1.0] {
        v.push(Part::SideCap {
            rect: Rect::from_center_size(pos2(side * 63.0, 0.0), vec2(12.0, 26.0)),
        });
    }

    // 5. body
    v.push(Part::Body {
        rect: Rect::from_center_size(Pos2::ZERO, vec2(116.0, 92.0)),
        radius: 22.0,
    });
    v.push(Part::Seam {
        a: pos2(-54.0, 30.0),
        b: pos2(54.0, 30.0),
    });
    if detail {
        for side in [-1.0f32, 1.0] {
            for y in [24.0, 30.0, 36.0] {
                v.push(Part::Vent {
                    a: pos2(side * 34.0, y),
                    b: pos2(side * 46.0, y),
                });
            }
        }
        for (x, y) in [(-50.0, -36.0), (50.0, -36.0), (-50.0, 38.0), (50.0, 38.0)] {
            v.push(Part::Rivet { center: pos2(x, y) });
        }
        let badge = Rect::from_center_size(pos2(0.0, 32.0), vec2(30.0, 12.0));
        v.push(Part::Badge {
            rect: badge,
            play: [pos2(-4.0, 29.0), pos2(6.0, 32.0), pos2(-4.0, 35.0)],
        });
    }

    // 6. face plate, screen, sheen
    v.push(Part::FacePlate {
        rect: Rect::from_center_size(pos2(0.0, -8.0), vec2(94.0, 50.0)),
    });
    v.push(Part::Screen {
        rect: Rect::from_center_size(pos2(0.0, -8.0), vec2(86.0, 42.0)),
        sheen: detail.then_some([
            pos2(-40.0, -28.0),
            pos2(6.0, -28.0),
            pos2(36.0, -2.0),
            pos2(-12.0, -2.0),
        ]),
    });

    // 7. eyes and eyelids
    for side in [-1.0f32, 1.0] {
        let eye = Rect::from_center_size(pos2(side * 22.0, -9.0), vec2(22.0, 24.0));
        let open = pose.eye_open.clamp(0.0, 1.0);
        v.push(Part::Eye {
            rect: eye,
            open,
            pupil: eye.center() + pose.pupil,
            spec: pos2(eye.center().x - 5.5, eye.center().y - 6.5),
        });
        if open < 0.995 {
            v.push(Part::Eyelid {
                rect: Rect::from_min_max(
                    eye.left_top(),
                    pos2(eye.right(), eye.top() + eye.height() * (1.0 - open)),
                ),
            });
        }
    }

    // 8. brows
    let style = brow_style(mood);
    let left_style = if mood == Mood::Think {
        BrowStyle::Flat
    } else {
        style
    };
    let (left, right) = brow_points(mood);
    v.push(Part::Brow {
        style: left_style,
        points: left,
    });
    v.push(Part::Brow {
        style,
        points: right,
    });

    // 9. mouth
    let kind = mouth_kind(mood, pose.mouth_open);
    let rect = mouth_rect(kind);
    let tongue = (kind == MouthKind::Open).then(|| {
        Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 3.0), vec2(7.0, 4.0))
    });
    v.push(Part::Mouth { kind, rect, tongue });

    // 10. cheeks (warning only, and only where they read)
    if detail && mood == Mood::Warning {
        for side in [-1.0f32, 1.0] {
            v.push(Part::Cheek {
                center: pos2(side * 40.0, 4.0),
                radius: 5.0,
            });
        }
    }

    // 11. antenna — drawn last so it sits over the body's top edge.
    v.push(Part::AntennaJoint {
        center: pos2(0.0, -46.0),
        radius: 4.0,
    });
    v.push(Part::AntennaStem {
        a: pos2(0.0, -46.0),
        b: pos2(pose.antenna, -64.0),
    });
    let bulb_at = pos2(pose.antenna, -70.0);
    for (radius, base) in [(10.0, 0.90), (13.0, 0.55), (16.0, 0.30)] {
        v.push(Part::BulbRing {
            center: bulb_at,
            radius,
            alpha: base * pose.bulb,
        });
    }
    v.push(Part::Bulb {
        center: bulb_at,
        radius: 6.5,
        glow: pose.bulb,
        color: bulb_color(mood),
        spec: bulb_at + vec2(-2.0, -2.0),
    });

    v
}

// ---------------------------------------------------------------------------------------------
// Painting

struct Xf {
    o: Pos2,
    s: f32,
    pivot: Pos2,
    angle: f32,
}

impl Xf {
    fn p(&self, p: Pos2) -> Pos2 {
        let q = p - self.pivot;
        let r = egui::emath::Rot2::from_angle(self.angle.to_radians()) * q;
        self.o + (self.pivot.to_vec2() + r) * self.s
    }
}

fn paint(ui: &egui::Ui, rect: Rect, pose: &Pose, parts: &[Part]) {
    let s = (rect.height() / DESIGN).max(0.001);
    let o = rect.center() + vec2(0.0, (9.0 + pose.bob) * s);
    let xf = Xf {
        o,
        s,
        pivot: pos2(0.0, 60.0),
        angle: pose.lean + pose.jolt + pose.mood.tilt(),
    };
    let p = ui.painter();
    let accent = theme::accent();
    let body_top = accent.lerp_to_gamma(Color32::WHITE, 0.16);
    let body_bottom = accent.linear_multiply(0.42);
    let dark_blue = accent.linear_multiply(0.38);
    let arm_blue = accent.linear_multiply(0.55);
    let joint = accent.linear_multiply(0.34);
    let rim = Color32::from_white_alpha(140);
    let plate = theme::surface();
    let bezel = theme::border().lerp_to_gamma(accent, 0.35);
    let screen = theme::bg();
    let bulb = bulb_rgb(bulb_color(pose.mood));

    for part in parts {
        match part {
            Part::Shadow { center, radius } => {
                let c = o + center.to_vec2() * s;
                p.add(Shape::ellipse_filled(
                    c,
                    vec2(radius.x * s, radius.y * s),
                    Color32::from_black_alpha(90),
                ));
            }
            Part::Foot { rect, top } => {
                fill_rounded(p, &xf, *rect, 4.0, dark_blue);
                fill_rounded(p, &xf, *top, 2.0, accent.linear_multiply(0.62));
            }
            Part::Arm {
                shoulder,
                elbow,
                hand,
                spec,
                ..
            } => {
                let w = 6.0 * s;
                p.circle_filled(xf.p(*shoulder), 4.0 * s, joint);
                p.add(Shape::line_segment(
                    [xf.p(*shoulder), xf.p(*elbow)],
                    Stroke::new(w, arm_blue),
                ));
                p.circle_filled(xf.p(*elbow), 3.4 * s, joint);
                p.add(Shape::line_segment(
                    [xf.p(*elbow), xf.p(*hand)],
                    Stroke::new(w, arm_blue),
                ));
                p.circle_filled(xf.p(*hand), 5.0 * s, accent);
                p.circle_filled(xf.p(*spec), 1.1 * s, Color32::from_white_alpha(220));
            }
            Part::SideCap { rect } => {
                fill_rounded(p, &xf, *rect, 5.0, dark_blue);
            }
            Part::Body { rect, radius } => {
                let pts = rounded_world(&xf, *rect, *radius);
                gradient_polygon(p, &pts, body_top, body_bottom);
                p.add(Shape::closed_line(pts, Stroke::new(3.2 * s, rim)));
            }
            Part::Seam { a, b } => {
                p.add(Shape::line_segment(
                    [xf.p(*a), xf.p(*b)],
                    Stroke::new(2.2 * s, theme::border()),
                ));
            }
            Part::Vent { a, b } => {
                p.add(Shape::line_segment(
                    [xf.p(*a), xf.p(*b)],
                    Stroke::new(2.6 * s, accent.linear_multiply(0.26)),
                ));
            }
            Part::Rivet { center } => {
                p.circle_filled(xf.p(*center), 1.7 * s, theme::muted());
            }
            Part::Badge { rect, play } => {
                fill_rounded(p, &xf, *rect, 4.0, theme::bg());
                let pts = play.iter().map(|q| xf.p(*q)).collect();
                p.add(Shape::convex_polygon(pts, theme::accent2(), Stroke::NONE));
            }
            Part::FacePlate { rect } => {
                fill_rounded_stroked(p, &xf, *rect, 14.0, plate, Stroke::new(3.6 * s, bezel));
            }
            Part::Screen { rect, sheen } => {
                fill_rounded(p, &xf, *rect, 10.0, screen);
                if let Some(poly) = sheen {
                    let pts = poly.iter().map(|q| xf.p(*q)).collect();
                    p.add(Shape::convex_polygon(
                        pts,
                        Color32::from_white_alpha(9),
                        Stroke::NONE,
                    ));
                }
            }
            Part::Eye {
                rect,
                open,
                pupil,
                spec,
            } => {
                let open = open.clamp(0.0, 1.0);
                if open > 0.02 {
                    let visible_h = (rect.height() * open).max(1.5);
                    let vis = Rect::from_min_max(
                        pos2(rect.left(), rect.bottom() - visible_h),
                        rect.right_bottom(),
                    );
                    fill_rounded(p, &xf, vis, 7.0, theme::text());
                    if open > 0.35 {
                        p.circle_filled(xf.p(*pupil), 4.2 * s, screen);
                        p.circle_filled(xf.p(*spec), 2.1 * s, Color32::from_white_alpha(220));
                    }
                }
            }
            Part::Eyelid { rect } => {
                fill_rounded(p, &xf, *rect, 7.0, plate);
                let bottom = pos2(rect.left(), rect.bottom());
                p.add(Shape::line_segment(
                    [xf.p(bottom), xf.p(pos2(rect.right(), rect.bottom()))],
                    Stroke::new(1.6 * s, accent.linear_multiply(0.5)),
                ));
            }
            Part::Brow { points, .. } => {
                let pts: Vec<Pos2> = points.iter().map(|q| xf.p(*q)).collect();
                p.add(Shape::line(pts, Stroke::new(5.0 * s, theme::text())));
            }
            Part::Mouth { kind, rect, tongue } => {
                let green = theme::meter_good();
                match kind {
                    MouthKind::Smile | MouthKind::Grin => {
                        let l = pos2(rect.left(), rect.top() + 2.0);
                        let c = pos2(rect.center().x, rect.bottom() + 6.0);
                        let r = pos2(rect.right(), rect.top() + 2.0);
                        p.add(Shape::line(
                            arc_world(&xf, l, c, r),
                            Stroke::new(6.0 * s, green),
                        ));
                        if *kind == MouthKind::Grin {
                            p.add(Shape::line_segment(
                                [
                                    xf.p(pos2(rect.center().x - 7.0, rect.bottom() + 2.0)),
                                    xf.p(pos2(rect.center().x + 7.0, rect.bottom() + 2.0)),
                                ],
                                Stroke::new(3.0 * s, green),
                            ));
                        }
                    }
                    MouthKind::Flat => {
                        p.add(Shape::line_segment(
                            [xf.p(rect.left_center()), xf.p(rect.right_center())],
                            Stroke::new(5.0 * s, theme::meter_warn()),
                        ));
                    }
                    MouthKind::Open => {
                        fill_rounded_stroked(
                            p,
                            &xf,
                            *rect,
                            4.0,
                            screen,
                            Stroke::new(4.0 * s, green),
                        );
                        if let Some(t) = tongue {
                            fill_rounded(p, &xf, *t, 2.0, theme::meter_bad().linear_multiply(0.8));
                        }
                    }
                    MouthKind::Small => {
                        fill_rounded(p, &xf, *rect, 2.0, accent);
                    }
                }
            }
            Part::Cheek { center, radius } => {
                p.circle_filled(
                    xf.p(*center),
                    radius * s,
                    with_alpha(theme::meter_warn(), 128),
                );
            }
            Part::AntennaJoint { center, radius } => {
                p.circle_filled(xf.p(*center), radius * s, joint);
                p.add(Shape::circle_stroke(
                    xf.p(*center),
                    radius * s,
                    Stroke::new(1.4 * s, bezel),
                ));
            }
            Part::AntennaStem { a, b } => {
                p.add(Shape::line_segment(
                    [xf.p(*a), xf.p(*b)],
                    Stroke::new(5.0 * s, accent.linear_multiply(0.6)),
                ));
            }
            Part::BulbRing {
                center,
                radius,
                alpha,
            } => {
                p.add(Shape::circle_stroke(
                    xf.p(*center),
                    radius * s,
                    Stroke::new(
                        2.4 * s,
                        with_alpha(bulb, (alpha.clamp(0.0, 1.0) * 255.0) as u8),
                    ),
                ));
            }
            Part::Bulb {
                center,
                radius,
                spec,
                color,
                ..
            } => {
                p.circle_filled(xf.p(*center), radius * s, bulb_rgb(*color));
                p.circle_filled(xf.p(*spec), 2.0 * s, Color32::from_white_alpha(230));
            }
        }
    }
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Rounded rectangle as a design-space point ring, so one transform rotates it.
fn rounded_points(rect: Rect, radius: f32) -> Vec<Pos2> {
    let r = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let corners = [
        (pos2(rect.left() + r, rect.top() + r), std::f32::consts::PI),
        (
            pos2(rect.right() - r, rect.top() + r),
            std::f32::consts::PI * 1.5,
        ),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (
            pos2(rect.left() + r, rect.bottom() - r),
            std::f32::consts::PI * 0.5,
        ),
    ];
    let mut out = Vec::with_capacity(20);
    for (centre, start) in corners {
        for i in 0..=4 {
            let a = start + (std::f32::consts::PI * 0.5) * (i as f32 / 4.0);
            out.push(centre + vec2(a.cos(), a.sin()) * r);
        }
    }
    out
}

fn rounded_world(xf: &Xf, rect: Rect, radius: f32) -> Vec<Pos2> {
    rounded_points(rect, radius)
        .into_iter()
        .map(|q| xf.p(q))
        .collect()
}

fn fill_rounded(p: &egui::Painter, xf: &Xf, rect: Rect, radius: f32, fill: Color32) {
    let pts = rounded_world(xf, rect, radius);
    p.add(Shape::convex_polygon(pts, fill, Stroke::NONE));
}

fn fill_rounded_stroked(
    p: &egui::Painter,
    xf: &Xf,
    rect: Rect,
    radius: f32,
    fill: Color32,
    stroke: Stroke,
) {
    let pts = rounded_world(xf, rect, radius);
    p.add(Shape::convex_polygon(pts, fill, stroke));
}

fn arc_world(xf: &Xf, l: Pos2, c: Pos2, r: Pos2) -> Vec<Pos2> {
    let mut out = Vec::with_capacity(7);
    for i in 0..=6 {
        let t = i as f32 / 6.0;
        let u = 1.0 - t;
        let p = l.to_vec2() * (u * u) + c.to_vec2() * (2.0 * u * t) + r.to_vec2() * (t * t);
        out.push(xf.p(p.to_pos2()));
    }
    out
}

/// One gradient mesh through a (possibly rotated) rounded polygon.
fn gradient_polygon(p: &egui::Painter, pts: &[Pos2], top: Color32, bottom: Color32) {
    if pts.len() < 3 {
        return;
    }
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for q in pts {
        min_y = min_y.min(q.y);
        max_y = max_y.max(q.y);
    }
    let span = (max_y - min_y).max(1.0);
    let colour = |y: f32| top.lerp_to_gamma(bottom, ((y - min_y) / span).clamp(0.0, 1.0));
    let centroid = pts.iter().fold(Vec2::ZERO, |a, q| a + q.to_vec2()) / pts.len() as f32;
    let centre = centroid.to_pos2();
    let mut mesh = Mesh::default();
    mesh.colored_vertex(centre, colour(centre.y));
    for q in pts {
        mesh.colored_vertex(*q, colour(q.y));
    }
    let n = pts.len() as u32;
    for i in 1..=n {
        mesh.add_triangle(0, i, if i == n { 1 } else { i + 1 });
    }
    p.add(Shape::mesh(mesh));
}

/// Eric's voice. One rule id, two or three lines; the line is chosen by a stable hash of the
/// id, so it never changes from frame to frame or between runs. Each line is short on purpose
/// and the plain [`crate::helper::Advice::detail`] always follows it.
pub const QUIPS: &[(&str, &[&str])] = &[
    (
        "destination",
        &[
            "No key, no stream. Even I cannot improvise a destination.",
            "The internet is big, but it still needs an address, chief.",
        ],
    ),
    (
        "key-space",
        &[
            "That key has spaces in it. It is a key, not a poem.",
            "Stream keys do not breathe. Trim the whitespace, please.",
        ],
    ),
    (
        "scene-empty",
        &[
            "A blank canvas is art. A blank stream is a help ticket.",
            "Nothing in this scene. The viewers will love the wallpaper.",
        ],
    ),
    (
        "scene-hidden",
        &[
            "Everything is hidden. Bold strategy. Nobody will see it.",
            "The eye icons are all crossed out. That is one way to go dark.",
        ],
    ),
    (
        "scene-unavailable",
        &[
            "Your display capture ghosted us. Check the monitor.",
            "That capture is not answering. It might have moved to another screen.",
        ],
    ),
    (
        "ffmpeg",
        &[
            "No FFmpeg, no encode. I can wave, but I am not a codec.",
            "The encoder binary is missing. That is the whole engine, chief.",
        ],
    ),
    (
        "encoder",
        &[
            "They asked for NVENC. You are giving them x264 and a space heater.",
            "That encoder failed its audition. The CPU is the understudy.",
            "Hardware asked, software delivered. My circuits are embarrassed.",
        ],
    ),
    (
        "twitch-codec",
        &[
            "Twitch speaks H.264. HEVC is a different dialect, and they hang up.",
            "Twitch will look at HEVC and quietly close the door.",
        ],
    ),
    (
        "bitrate-low",
        &[
            "4500 kbps for 1080p60? That is thinner than my patience, chief.",
            "At this bitrate, fast motion turns into modern art.",
            "The bitrate is on a diet. The picture is eating the consequences.",
        ],
    ),
    (
        "bitrate-high",
        &[
            "Twitch will take one look at that number and faint.",
            "That bitrate is a lovely dream. Twitch caps dreams at 8500.",
        ],
    ),
    (
        "4k-software",
        &[
            "4K on x264: your CPU has entered its villain arc.",
            "Software encoding 4K60 is a marathon. Your CPU trained for a sprint.",
        ],
    ),
    (
        "audio-muted",
        &[
            "Silence is golden. Streaming silence is just awkward.",
            "Every fader is down. The viewers came for sound, not mime.",
        ],
    ),
    (
        "audio-unrouted",
        &[
            "Track 2 is a lonely place. Nothing is routed there.",
            "You picked a track nobody feeds. It is very quiet.",
        ],
    ),
    (
        "canvas-scale",
        &[
            "You are drawing one size and shipping another. My neck hurts.",
            "Scaling every frame: small cost, softer pixels. Your call.",
        ],
    ),
    (
        "fps-high",
        &[
            "120 fps into a 60 fps door. Half of them are not invited.",
            "The service takes 60. The other 60 are just cardio.",
        ],
    ),
    (
        "keyframe",
        &[
            "A keyframe every ten seconds? New viewers get the mosaic tour.",
            "Two seconds is the polite interval, chief.",
        ],
    ),
    (
        "vertical-off",
        &[
            "A vertical destination with no vertical canvas. Landscape in a trench coat.",
            "You want 9:16 but packed a 16:9 canvas. Bold tailoring.",
        ],
    ),
    (
        "record-same",
        &[
            "Recording the stream copy is a photocopy of a photocopy, chief.",
            "Same as stream means stream quality and a hefty file. Pick one.",
        ],
    ),
    (
        "replay-headroom",
        &[
            "Replay armed on top of a fat stream. Your encoder is doing calf raises.",
            "Two encoders, one GPU. I hope they like sharing.",
        ],
    ),
    (
        "no-hotkeys",
        &["F9 through F12 land in an empty room. Nothing is bound to answer."],
    ),
];

fn stable_hash(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The quip for a rule id, or `None` for an id Eric has nothing to say about.
pub fn quip(id: &str) -> Option<&'static str> {
    let lines = QUIPS.iter().find(|(k, _)| *k == id).map(|(_, l)| *l)?;
    if lines.is_empty() {
        return None;
    }
    Some(lines[(stable_hash(id) as usize) % lines.len()])
}

/// Draws a short quip as an ordinary label (screen readers get the same text). Nothing when
/// the person asked for the plain explanations only.
pub fn quip_label(ui: &mut egui::Ui, id: &str, prefs: Prefs) {
    if !prefs.quips {
        return;
    }
    if let Some(q) = quip(id) {
        ui.label(RichText::new(q).italics().color(theme::accent()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Prefs = Prefs {
        animated: true,
        quips: true,
        reduce_motion: false,
    };
    const CALM: Prefs = Prefs {
        animated: true,
        quips: true,
        reduce_motion: true,
    };
    const FROZEN: Prefs = Prefs {
        animated: false,
        quips: true,
        reduce_motion: false,
    };

    fn rect() -> Rect {
        Rect::from_center_size(pos2(0.0, 0.0), vec2(150.0, 150.0))
    }

    fn posed(mood: Mood) -> Pose {
        let mut p = Pose::rest(mood);
        match mood {
            Mood::Blink => p.eye_open = 0.0,
            Mood::Sleepy => p.eye_open = 0.45,
            _ => {}
        }
        p
    }

    fn count(parts: &[Part], f: impl Fn(&Part) -> bool) -> usize {
        parts.iter().filter(|p| f(p)).count()
    }

    fn index(parts: &[Part], f: impl Fn(&Part) -> bool) -> usize {
        parts.iter().position(f).unwrap_or(usize::MAX)
    }

    #[test]
    fn parts_are_back_to_front() {
        let parts = parts_for(&posed(Mood::Warning), true, None);
        let order = [
            index(&parts, |p| matches!(p, Part::Shadow { .. })),
            index(&parts, |p| matches!(p, Part::Foot { .. })),
            index(&parts, |p| matches!(p, Part::Arm { .. })),
            index(&parts, |p| matches!(p, Part::SideCap { .. })),
            index(&parts, |p| matches!(p, Part::Body { .. })),
            index(&parts, |p| matches!(p, Part::FacePlate { .. })),
            index(&parts, |p| matches!(p, Part::Screen { .. })),
            index(&parts, |p| matches!(p, Part::Eye { .. })),
            index(&parts, |p| matches!(p, Part::Brow { .. })),
            index(&parts, |p| matches!(p, Part::Mouth { .. })),
            index(&parts, |p| matches!(p, Part::Cheek { .. })),
            index(&parts, |p| matches!(p, Part::Bulb { .. })),
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    }

    #[test]
    fn each_mood_maps_to_its_face() {
        let idle = parts_for(&posed(Mood::Idle), true, None);
        assert_eq!(count(&idle, |p| matches!(p, Part::Eye { .. })), 2);
        assert_eq!(count(&idle, |p| matches!(p, Part::Arm { .. })), 2);
        assert!(matches!(
            idle.iter().find(|p| matches!(p, Part::Mouth { .. })),
            Some(Part::Mouth {
                kind: MouthKind::Smile,
                ..
            })
        ));
        assert!(matches!(
            idle.iter().find(|p| matches!(p, Part::Bulb { .. })),
            Some(Part::Bulb {
                color: BulbColor::Ok,
                ..
            })
        ));

        let warning = parts_for(&posed(Mood::Warning), true, None);
        assert_eq!(count(&warning, |p| matches!(p, Part::Cheek { .. })), 2);
        assert!(warning.iter().any(|p| matches!(
            p,
            Part::Brow {
                style: BrowStyle::Angry,
                ..
            }
        )));
        assert!(warning.iter().any(|p| matches!(
            p,
            Part::Mouth {
                kind: MouthKind::Flat,
                ..
            }
        )));
        assert!(warning.iter().any(|p| matches!(
            p,
            Part::Bulb {
                color: BulbColor::Warn,
                ..
            }
        )));
        let right = warning.iter().find_map(|p| match p {
            Part::Arm {
                side: 1, raised, ..
            } => Some(*raised),
            _ => None,
        });
        assert_eq!(right, Some(true));

        let celebrate = parts_for(&posed(Mood::Celebrate), true, None);
        let raised = celebrate
            .iter()
            .filter(|p| matches!(p, Part::Arm { raised: true, .. }))
            .count();
        assert_eq!(raised, 2);
        assert!(celebrate.iter().any(|p| matches!(
            p,
            Part::Brow {
                style: BrowStyle::Happy,
                ..
            }
        )));
        assert!(celebrate.iter().any(|p| matches!(
            p,
            Part::Mouth {
                kind: MouthKind::Grin,
                ..
            }
        )));

        let think = parts_for(&posed(Mood::Think), true, None);
        assert_eq!(
            count(&think, |p| matches!(
                p,
                Part::Brow {
                    style: BrowStyle::OneUp,
                    ..
                }
            )),
            1
        );
        assert!(think.iter().any(|p| matches!(
            p,
            Part::Mouth {
                kind: MouthKind::Small,
                ..
            }
        )));
        assert!(think.iter().any(|p| matches!(
            p,
            Part::Bulb {
                color: BulbColor::Dim,
                ..
            }
        )));

        let talking = parts_for(&posed(Mood::Talking), true, None);
        assert!(talking.iter().any(|p| matches!(
            p,
            Part::Mouth {
                kind: MouthKind::Open,
                ..
            }
        )));

        let sleepy = parts_for(&posed(Mood::Sleepy), true, None);
        assert_eq!(count(&sleepy, |p| matches!(p, Part::Eyelid { .. })), 2);
        assert!(sleepy.iter().any(|p| matches!(
            p,
            Part::Mouth {
                kind: MouthKind::Small,
                ..
            }
        )));

        let blink = parts_for(&posed(Mood::Blink), true, None);
        assert_eq!(count(&blink, |p| matches!(p, Part::Eyelid { .. })), 2);
        assert!(blink
            .iter()
            .all(|p| { !matches!(p, Part::Eye { open, .. } if *open > 0.01) }));

        assert_eq!(Mood::Look.tilt(), 1.5);
        assert_eq!(Mood::Warning.tilt(), -6.0);
        assert_eq!(Mood::Think.tilt(), 7.0);
    }

    #[test]
    fn small_render_drops_chassis_detail() {
        let small = parts_for(&Pose::rest(Mood::Idle), false, None);
        assert!(!shows_detail(Rect::from_center_size(
            Pos2::ZERO,
            vec2(48.0, 48.0)
        )));
        assert!(shows_detail(rect()));
        assert_eq!(count(&small, |p| matches!(p, Part::Vent { .. })), 0);
        assert_eq!(count(&small, |p| matches!(p, Part::Rivet { .. })), 0);
        assert_eq!(count(&small, |p| matches!(p, Part::Badge { .. })), 0);
        assert_eq!(count(&small, |p| matches!(p, Part::Cheek { .. })), 0);
        assert_eq!(count(&small, |p| matches!(p, Part::Eye { .. })), 2);
        assert!(small.iter().any(|p| matches!(p, Part::Mouth { .. })));
        assert!(small.iter().any(|p| matches!(p, Part::Bulb { .. })));
        assert!(small.len() <= 26, "{} parts at 48 px", small.len());
        let full = parts_for(&Pose::rest(Mood::Idle), true, None);
        assert!(full.len() >= 32, "{} parts detailed", full.len());
    }

    #[test]
    fn painting_every_mood_is_panic_free() {
        // Headless egui: records the paint calls without a window or a GPU.
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 320.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            for mood in [
                Mood::Idle,
                Mood::Blink,
                Mood::Look,
                Mood::Warning,
                Mood::Talking,
                Mood::Celebrate,
                Mood::Think,
                Mood::Sleepy,
            ] {
                let pose = posed(mood);
                let big = Rect::from_center_size(pos2(120.0, 120.0), vec2(150.0, 150.0));
                paint(ui, big, &pose, &parts_for(&pose, true, Some(12.0)));
                let small = Rect::from_center_size(pos2(300.0, 120.0), vec2(48.0, 48.0));
                paint(ui, small, &pose, &parts_for(&pose, false, None));
            }
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty(), "the painter produced no shapes");
    }

    #[test]
    fn pointing_moves_the_right_hand() {
        let start = parts_for(&Pose::rest(Mood::Warning), true, None);
        let up = parts_for(&Pose::rest(Mood::Warning), true, Some(-40.0));
        let down = parts_for(&Pose::rest(Mood::Warning), true, Some(10.0));
        let hand = |parts: &[Part]| {
            parts.iter().find_map(|p| match p {
                Part::Arm { side: 1, hand, .. } => Some(*hand),
                _ => None,
            })
        };
        assert!(hand(&up).unwrap().y < hand(&start).unwrap().y);
        assert!(hand(&down).unwrap().y > hand(&up).unwrap().y);
    }

    #[test]
    fn quips_are_stable_and_short() {
        for (id, lines) in QUIPS {
            assert!(!lines.is_empty(), "{id} has no lines");
            assert!(lines.len() <= 3, "{id} has more than three lines");
            let first = quip(id);
            assert_eq!(first, quip(id));
            assert_eq!(first, quip(id));
            assert!(first.is_some_and(|q| q.chars().count() <= 90));
            for line in *lines {
                assert!(
                    line.chars().count() <= 90,
                    "{id}: {} chars: {line}",
                    line.chars().count()
                );
            }
        }
        assert!(quip("not-a-rule").is_none());
    }

    #[test]
    fn blink_and_twitch_schedule_is_deterministic_and_in_bounds() {
        let mut a = Eric::new(42);
        let mut b = Eric::new(42);
        let mut last_blink = 0.0;
        let mut last_twitch = 0.0;
        let mut blinks = 0;
        let mut twitches = 0;
        let mut max_jolt = 0.0f32;
        let mut t = 0.0;
        while t < 120.0 {
            let pa = a.tick(t, FULL, None, rect(), Mood::Idle);
            let pb = b.tick(t, FULL, None, rect(), Mood::Idle);
            assert_eq!(pa, pb);
            if let Some(s) = a.blink_start {
                if s > last_blink {
                    last_blink = s;
                    let gap = a.next_blink - s;
                    assert!((2.0..=5.0).contains(&gap), "blink gap {gap}");
                    blinks += 1;
                }
            }
            if let Some(s) = a.twitch_start {
                if s > last_twitch {
                    last_twitch = s;
                    let gap = a.next_twitch - s;
                    assert!((6.0..=14.0).contains(&gap), "twitch gap {gap}");
                    twitches += 1;
                }
            }
            max_jolt = max_jolt.max(pa.jolt.abs());
            t += 1.0 / 60.0;
        }
        assert!(blinks >= 10, "only {blinks} blinks in two minutes");
        assert!(twitches >= 5, "only {twitches} twitches in two minutes");
        assert!(max_jolt <= 2.01, "jolt {max_jolt}");
    }

    #[test]
    fn blink_lasts_ninety_plus_sixty_millis() {
        let mut e = Eric::new(7);
        let mut closed = 0;
        let mut t = 0.0;
        while t < 10.0 {
            let p = e.tick(t, FULL, None, rect(), Mood::Idle);
            if p.eye_open < 0.99 {
                closed += 1;
            }
            t += 1.0 / 240.0;
        }
        // 150 ms at 240 Hz ≈ 36 frames; two blinks in ten seconds is at least ~40.
        assert!(closed >= 36, "only {closed} closed frames in ten seconds");
    }

    #[test]
    fn frozen_eric_does_not_move() {
        let mut e = Eric::new(7);
        let p1 = e.tick(10.0, FROZEN, None, rect(), Mood::Idle);
        let p2 = e.tick(10.4, FROZEN, None, rect(), Mood::Idle);
        let p3 = e.tick(30.0, FROZEN, None, rect(), Mood::Idle);
        assert_eq!(p1, Pose::rest(Mood::Idle));
        assert_eq!(p1, p2);
        assert_eq!(p1, p3);
    }

    #[test]
    fn calm_eric_sits_still_but_blinks() {
        let mut e = Eric::new(7);
        let mut blinked = false;
        let mut t = 0.0;
        while t < 20.0 {
            let p = e.tick(t, CALM, None, rect(), Mood::Idle);
            assert_eq!(p.lean, 0.0);
            assert_eq!(p.jolt, 0.0);
            assert_eq!(p.bulb, 0.5);
            blinked |= p.eye_open < 0.99;
            t += 1.0 / 60.0;
        }
        assert!(blinked, "a calm Eric should still blink");
        assert!(blink_active(20.0, Some(19.95)));
    }

    #[test]
    fn pupils_cap_and_ease() {
        let mut e = Eric::new(3);
        let far = pos2(5000.0, 5000.0);
        let mut p = Pose::rest(Mood::Idle);
        for i in 0..60 {
            p = e.tick(10.0 + i as f64 / 60.0, FULL, Some(far), rect(), Mood::Idle);
        }
        assert!(p.pupil.length() <= PUPIL_MAX + 0.01);
        assert!(p.pupil.length() > 8.0);
        // Back toward the centre over 60 ms.
        for i in 0..20 {
            p = e.tick(11.0 + i as f64 / 240.0, FULL, None, rect(), Mood::Idle);
        }
        assert!(p.pupil.length() < PUPIL_MAX * 0.5);
    }

    #[test]
    fn speaking_pulses_the_mouth_and_talks() {
        let mut e = Eric::new(11);
        e.say(10.0, Some("keyframe"));
        let mut open = false;
        let mut closed = false;
        for i in 0..30 {
            let p = e.tick(10.0 + i as f64 / 60.0, FULL, None, rect(), Mood::Idle);
            assert_eq!(p.mood, Mood::Talking);
            open |= p.mouth_open;
            closed |= !p.mouth_open;
        }
        assert!(open && closed, "the mouth should pulse, not freeze");
        let after = e.tick(13.0, FULL, None, rect(), Mood::Idle);
        assert_ne!(after.mood, Mood::Talking);
    }

    #[test]
    fn hovering_the_box_makes_him_think_and_silence_makes_him_sleepy() {
        let mut e = Eric::new(5);
        let _first = e.tick(10.0, FULL, Some(pos2(0.0, 0.0)), rect(), Mood::Idle);
        let p = e.tick(10.1, FULL, Some(pos2(0.0, 0.0)), rect(), Mood::Idle);
        assert_eq!(p.mood, Mood::Think);
        // No pointer for 26 s: Sleepy (the pointer is gone, so no Think).
        let mut q = Pose::rest(Mood::Idle);
        for i in 0..40 {
            q = e.tick(10.2 + i as f64 * 0.7, FULL, None, rect(), Mood::Idle);
        }
        assert_eq!(q.mood, Mood::Sleepy);
    }
}
