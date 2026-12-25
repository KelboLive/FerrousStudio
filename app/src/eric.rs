//! Eric, the helper: a small streaming robot with a headset and a glowing face.
//!
//! Drawn from egui shapes only, in a 150 x 150 design space scaled to wherever he stands, so he is
//! sharp at every size and takes the theme's accent. [`face_for`] decides what a mood looks like and
//! is what the tests read; [`paint`] draws it.
//!
//! Life: a slow sway and bob, a blink every 2 to 5 s, a small twitch every 6 to 14 s, a breathing
//! light, and eyes that ease toward the pointer. The schedule comes from a tiny generator held in
//! [`Eric`]. The host calls [`Eric::show`] only while he is on screen, and he asks for his own next
//! frame at 30 a second; frozen, he asks for none.
//!
//! Accessibility: the figure is allocated with [`egui::Sense::hover`] and given no widget info, so it
//! never enters the accessibility tree. His words are ordinary labels.

#![allow(dead_code)] // the app.rs lane wires Prefs::from_settings (see docs/archive/APP-ERIC.md)

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Color32, Mesh, Pos2, Rect, Shape, Stroke, Vec2};

use crate::{quips, theme};

const DESIGN: f32 = 150.0;
/// Below this rect height the finest detail (the glass' reflection, the cheeks) is skipped.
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

/// The shape his eyes make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eyes {
    Open,
    /// Two arches: pleased.
    Happy,
    /// Open, the outer corners sloping down: concerned, not cross.
    Worried,
    /// One narrower than the other.
    Curious,
    /// Two lines.
    Resting,
    /// One open, one arched.
    Wink,
    /// Shut tight, like > and <.
    Squeezed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouth {
    Smile,
    Grin,
    /// Speaking.
    Open,
    Unsure,
    Small,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Ok,
    Warn,
    Dim,
}

/// What being clicked, or a moment of boredom, does to his face for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum React {
    Giggle,
    Wink,
    Dizzy,
}

/// The small things he does by himself every 6 to 14 seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Antic {
    Twitch,
    Wink,
    /// Looks to one side, then the other.
    Glance,
    Hop,
}

impl Antic {
    fn secs(self) -> f64 {
        match self {
            Self::Twitch => TWITCH_SECS,
            Self::Wink => 0.45,
            Self::Glance => 1.8,
            Self::Hop => 0.5,
        }
    }
}

/// How long he waves when he appears.
const WAVE_SECS: f64 = 1.7;
/// How long a reaction to a click lasts.
const REACT_SECS: f64 = 1.6;
/// How long a line stays over his head.
const BUBBLE_SECS: f64 = 3.6;
/// This many clicks in a row make him dizzy.
const DIZZY_AFTER: u32 = 4;

/// What a pose looks like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub eyes: Eyes,
    pub mouth: Mouth,
    pub light: Light,
    /// Where his hands float, left then right, in design units.
    pub hands: [Pos2; 2],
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
    pub react: Option<React>,
    /// Where his waving hand is in its swing, -1 to 1, while he waves.
    pub wave: Option<f32>,
    /// Seconds he has been here, for what drifts by; 0 when he does not move.
    pub clock: f32,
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
            react: None,
            wave: None,
            clock: 0.0,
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
    last_frame: u64,
    last_tick: f64,
    last_input: f64,
    last_pointer: Option<Pos2>,
    pupil: Vec2,
    /// When he last came into view.
    appeared: f64,
    antic: Antic,
    react: Option<(React, f64)>,
    pokes: u32,
    last_poke: Option<f64>,
    dozing: bool,
    /// Where he starts in each topic's lines, so he does not open with the same one every day.
    start: u32,
    /// How often he has talked about each topic.
    said: Vec<(&'static str, u32)>,
    /// His line on the card he stands on.
    card_line: Option<&'static str>,
    /// What he is saying over his head, and until when.
    bubble: Option<(&'static str, f64)>,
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
            last_frame: 0,
            last_seen: -1.0,
            last_tick: 0.0,
            last_input: 0.0,
            last_pointer: None,
            pupil: Vec2::ZERO,
            appeared: f64::NEG_INFINITY,
            antic: Antic::Twitch,
            react: None,
            pokes: 0,
            last_poke: None,
            dozing: false,
            start: (seed ^ (seed >> 17)) as u32 % 1000,
            said: Vec::new(),
            card_line: None,
            bubble: None,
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
            self.antic = match self.next_u32() % 5 {
                0 => Antic::Wink,
                1 | 2 => Antic::Glance,
                3 => Antic::Hop,
                _ => Antic::Twitch,
            };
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
        let mut hop = 0.0;
        let mut glance = None;
        let mut react = self.react.filter(|r| now < r.1).map(|r| r.0);
        if motion {
            if let Some(poked) = self.last_poke.filter(|_| react.is_some()) {
                let p = (now - poked) as f32;
                let size = if react == Some(React::Dizzy) {
                    9.0
                } else {
                    5.0
                };
                jolt = size * (p * 22.0).sin() * (1.0 - p / 0.9).max(0.0);
            }
            if let Some(start) = self.twitch_start {
                let p = ((now - start) / self.antic.secs()) as f32;
                if (0.0..1.0).contains(&p) {
                    let env = (std::f32::consts::PI * p).sin();
                    match self.antic {
                        Antic::Twitch => {
                            jolt += 2.0 * env;
                            antenna += 3.0 * env;
                        }
                        Antic::Hop => hop = -7.0 * env,
                        // Only at ease: a wink next to a problem reads as a joke about it.
                        Antic::Wink => {
                            if !matches!(mood, Mood::Warning | Mood::Sleepy) {
                                react = react.or(Some(React::Wink));
                            }
                        }
                        Antic::Glance => {
                            let side = if p < 0.5 { -1.0 } else { 1.0 };
                            glance = Some(vec2(side * PUPIL_MAX, 0.0));
                        }
                    }
                }
            }
        }
        let since = now - self.appeared;
        let wave = (motion && mood != Mood::Warning && (0.0..WAVE_SECS).contains(&since))
            .then(|| (since as f32 * 11.0).sin());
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
            .or(glance)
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
        self.dozing = effective == Mood::Sleepy;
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
                -(std::f32::consts::PI * t).sin() * 1.0 + hop
            } else {
                0.0
            },
            jolt,
            antenna,
            eye_open: blink_curve(now, self.blink_start),
            pupil: self.pupil,
            mouth_open,
            bulb,
            react,
            wave,
            clock: if motion { t } else { 0.0 },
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
        if reopened {
            self.appeared = now;
        }
        if voice != self.last_voice || (voice.is_some() && reopened) {
            self.last_voice = voice;
            self.card_line = voice.and_then(|topic| self.next_line(topic));
            if voice.is_some() {
                self.speaking_until = now + 2.4;
            }
        }
        self.last_seen = now;
    }

    /// Notes that he is on screen in this frame. A slow frame is not a card that was closed, so the
    /// time between two frames in a row does not count.
    fn seen(&mut self, ui: &egui::Ui, now: f64) {
        let frame = ui.ctx().cumulative_frame_nr();
        if frame.saturating_sub(self.last_frame) <= 2 {
            self.last_seen = now;
        }
        self.last_frame = frame;
    }

    /// The next thing he has to say about `topic`: all of it once before any of it again.
    fn next_line(&mut self, topic: &'static str) -> Option<&'static str> {
        let at = match self.said.iter().position(|(t, _)| *t == topic) {
            Some(at) => at,
            None => {
                self.said.push((topic, 0));
                self.said.len() - 1
            }
        };
        let turn = self.start + self.said[at].1;
        self.said[at].1 += 1;
        quips::line(topic, turn)
    }

    /// Somebody clicked him.
    pub fn poke(&mut self, now: f64) {
        self.pokes = match self.last_poke {
            Some(last) if now - last < 2.5 => self.pokes + 1,
            _ => 1,
        };
        let first = self.last_poke.is_none();
        self.last_poke = Some(now);
        self.last_input = now;
        let (topic, react) = if self.dozing {
            ("woken", React::Giggle)
        } else if self.pokes >= DIZZY_AFTER {
            ("poked-a-lot", React::Dizzy)
        } else if first {
            ("hello", React::Wink)
        } else {
            ("poke", React::Giggle)
        };
        self.react = Some((react, now + REACT_SECS));
        self.bubble = self.next_line(topic).map(|l| (l, now + BUBBLE_SECS));
    }

    /// What he has to say about `topic` on the card he stands on: one line for as long as the card is
    /// up, another the next time.
    pub fn remark(ui: &egui::Ui, topic: &'static str) -> Option<&'static str> {
        let mut eric = Self::shared(ui);
        let now = ui.input(|i| i.time);
        eric.seen(ui, now);
        eric.say(now, Some(topic));
        let line = eric.card_line;
        ui.data_mut(|d| d.insert_temp(Self::id(), eric));
        line
    }

    fn id() -> egui::Id {
        egui::Id::new("eric-character")
    }

    fn shared(ui: &egui::Ui) -> Self {
        ui.data(|d| d.get_temp(Self::id()))
            .unwrap_or_else(Self::seeded_now)
    }

    /// The line over his head, after a click.
    fn speak_up(&mut self, ui: &egui::Ui, rect: Rect, now: f64) {
        let Some((line, until)) = self.bubble else {
            return;
        };
        if now >= until {
            self.bubble = None;
            return;
        }
        let shown = ((now - (until - BUBBLE_SECS)) / 0.12).min((until - now) / 0.25);
        let fill = theme::accent();
        egui::Area::new(Self::id().with("bubble"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(pos2(rect.left() + rect.width() * 0.30, rect.top() - 5.0))
            .show(ui.ctx(), |ui| {
                ui.set_opacity(shown.clamp(0.0, 1.0) as f32);
                let r = egui::Frame::new()
                    .fill(fill)
                    .corner_radius(12)
                    .inner_margin(egui::Margin::symmetric(13, 9))
                    .show(ui, |ui| {
                        ui.set_max_width(290.0);
                        let words = egui::RichText::new(line)
                            .font(theme::font_display(theme::TYPE_BODY))
                            .color(theme::on_accent());
                        ui.add(egui::Label::new(words).wrap());
                    })
                    .response
                    .rect;
                let x = r.left() + 20.0;
                let tail = vec![
                    pos2(x, r.bottom() - 1.0),
                    pos2(x + 13.0, r.bottom() - 1.0),
                    pos2(x + 2.0, r.bottom() + 8.0),
                ];
                ui.painter()
                    .add(Shape::convex_polygon(tail, fill, Stroke::NONE));
            });
    }

    /// [`Self::show`] for a card that keeps no Eric of its own.
    pub fn stand(
        ui: &mut egui::Ui,
        rect: Rect,
        prefs: Prefs,
        mood: Mood,
        pointing: Option<f32>,
        voice: Option<&'static str>,
    ) {
        let mut eric = Self::shared(ui);
        eric.show(ui, rect, prefs, mood, pointing, voice);
        ui.data_mut(|d| d.insert_temp(Self::id(), eric));
    }

    /// Draws him into `rect`. `mood` is the base pose; he may switch to talking, thinking, looking,
    /// resting or blinking himself, from the pointer and the clock. `pointing` is the middle of the
    /// row to point at, relative to his own, in screen points.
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
        self.seen(ui, now);
        self.say(now, voice);
        // Clicks only: a drag still moves the card he is on, and Tab passes him by.
        let r = ui.interact(rect, ui.id().with("eric"), egui::Sense::CLICK);
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.poke(now);
        }
        if prefs.quips {
            self.speak_up(ui, rect, now);
        }
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let pose = self.tick(now, prefs, pointer, rect, mood);
        let point = pointing.map(|dy| dy / (rect.height() / DESIGN).max(0.001));
        paint(ui, rect, &pose, &face_for(&pose, point), shows_detail(rect));
        if prefs.animated {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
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
// Mood → face

/// What `pose` looks like; `point` is the height to point at, in design units.
pub fn face_for(pose: &Pose, point: Option<f32>) -> Face {
    let mood = pose.mood;
    let eyes = match mood {
        Mood::Celebrate => Eyes::Happy,
        Mood::Warning => Eyes::Worried,
        Mood::Think => Eyes::Curious,
        Mood::Sleepy => Eyes::Resting,
        _ => Eyes::Open,
    };
    let mouth = match mood {
        Mood::Think | Mood::Sleepy => Mouth::Small,
        _ if pose.mouth_open => Mouth::Open,
        Mood::Warning => Mouth::Unsure,
        Mood::Celebrate => Mouth::Grin,
        _ => Mouth::Smile,
    };
    let (eyes, mouth) = match pose.react {
        Some(React::Giggle) => (Eyes::Happy, Mouth::Grin),
        Some(React::Wink) => (Eyes::Wink, Mouth::Grin),
        Some(React::Dizzy) => (Eyes::Squeezed, Mouth::Unsure),
        None => (eyes, mouth),
    };
    let light = match mood {
        Mood::Warning => Light::Warn,
        Mood::Think | Mood::Sleepy => Light::Dim,
        _ => Light::Ok,
    };
    let (mut left, mut right) = (pos2(-55.0, 50.0), pos2(55.0, 50.0));
    match mood {
        Mood::Celebrate => (left, right) = (pos2(-69.0, -40.0), pos2(69.0, -40.0)),
        Mood::Warning => right = pos2(72.0, point.unwrap_or(18.0).clamp(-40.0, 52.0)),
        Mood::Talking => right = pos2(70.0, point.unwrap_or(28.0).clamp(-40.0, 52.0)),
        Mood::Think => right = pos2(30.0, 38.0),
        _ => {}
    }
    if let Some(swing) = pose.wave {
        right = pos2(71.0 + 7.0 * swing, -34.0 - 3.0 * swing.abs());
    }
    Face {
        eyes,
        mouth,
        light,
        hands: [left, right],
    }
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

/// The glass is dark in every theme: his face is a light behind it.
const GLASS_TOP: Color32 = Color32::from_rgb(34, 37, 58);
const GLASS_BOTTOM: Color32 = Color32::from_rgb(13, 14, 24);

fn paint(ui: &egui::Ui, rect: Rect, pose: &Pose, face: &Face, detail: bool) {
    let s = (rect.height() / DESIGN).max(0.001);
    let o = rect.center() + vec2(0.0, (7.0 + pose.bob * 1.6) * s);
    let xf = Xf {
        o,
        s,
        pivot: pos2(0.0, 60.0),
        angle: pose.lean + pose.jolt + pose.mood.tilt(),
    };
    let p = ui.painter();
    let accent = theme::accent();
    let shell_top = Color32::from_rgb(250, 251, 255).lerp_to_gamma(accent, 0.04);
    let shell_bottom = Color32::from_rgb(178, 184, 214).lerp_to_gamma(accent, 0.24);
    let deep = accent.lerp_to_gamma(Color32::from_rgb(18, 18, 38), 0.42);
    let glow = match face.light {
        Light::Warn => theme::meter_warn(),
        _ => accent.lerp_to_gamma(Color32::from_rgb(150, 240, 255), 0.55),
    };
    let ink = glow.lerp_to_gamma(Color32::WHITE, 0.45);

    // The shadow stays on the ground while he bobs.
    let ground = rect.center() + vec2(0.0, 73.0 * s);
    for (r, a) in [(38.0, 22), (30.0, 30), (21.0, 38)] {
        p.add(Shape::ellipse_filled(
            ground,
            vec2(r, r * 0.13) * s,
            Color32::from_black_alpha(a),
        ));
    }

    // Body: a small pod under the head, with a light in it.
    solid(
        p,
        &xf,
        Rect::from_center_size(pos2(0.0, 47.0), vec2(54.0, 34.0)),
        15.0,
        // Darkest under the chin, where the head's shadow falls.
        shell_bottom.lerp_to_gamma(deep, 0.55),
        shell_bottom.lerp_to_gamma(Color32::WHITE, 0.10),
    );
    let lamp = match face.light {
        Light::Ok => theme::meter_good(),
        Light::Warn => theme::meter_warn(),
        Light::Dim => accent.linear_multiply(0.7),
    };
    let at = xf.p(pos2(0.0, 53.0));
    let around = Rect::from_center_size(pos2(0.0, 53.0), Vec2::splat(2.0));
    halo(p, &xf, around, lamp.gamma_multiply(2.0 * pose.bulb));
    p.circle_filled(at, 3.4 * s, lamp);

    // The headset's band goes over the head, its cups sit on the sides.
    let band = curve(
        &xf,
        pos2(-57.0, -14.0),
        pos2(0.0, -101.0),
        pos2(57.0, -14.0),
    );
    p.add(Shape::line(band.clone(), Stroke::new(8.5 * s, deep)));
    p.add(Shape::line(
        band,
        Stroke::new(3.0 * s, accent.lerp_to_gamma(Color32::WHITE, 0.12)),
    ));

    // Head.
    solid(
        p,
        &xf,
        Rect::from_center_size(pos2(0.0, -6.0), vec2(108.0, 82.0)),
        34.0,
        shell_top,
        shell_bottom,
    );

    for side in [-1.0f32, 1.0] {
        let cup = Rect::from_center_size(pos2(side * 57.0, -5.0), vec2(17.0, 38.0));
        solid(
            p,
            &xf,
            cup,
            8.0,
            accent.lerp_to_gamma(Color32::WHITE, 0.16),
            deep,
        );
    }

    // Face.
    let glass = Rect::from_center_size(pos2(0.0, -5.0), vec2(88.0, 56.0));
    solid(p, &xf, glass, 23.0, GLASS_TOP, GLASS_BOTTOM);
    if detail {
        let shine = curve(
            &xf,
            pos2(-34.0, -14.0),
            pos2(-33.0, -28.0),
            pos2(-14.0, -28.0),
        );
        p.add(Shape::line(
            shine,
            Stroke::new(2.6 * s, Color32::from_white_alpha(30)),
        ));
    }

    // He looks by moving his whole face behind the glass, as a face on a ball would turn.
    let look = pose.pupil * 0.62;
    // A line of light, round at its ends, in a soft halo.
    let light = |c: Pos2, half: Vec2, up: bool, w: f32| {
        halo(p, &xf, Rect::from_center_size(c, half * 2.0), glow);
        let points = arch(&xf, c, half, up);
        for end in [points[0], points[points.len() - 1]] {
            p.circle_filled(end, w * 0.5 * s, ink);
        }
        p.add(Shape::line(points, Stroke::new(w * s, ink)));
    };
    for side in [-1.0f32, 1.0] {
        let c = pos2(side * 20.0, -9.0) + look;
        match face.eyes {
            Eyes::Wink if side > 0.0 => light(c, vec2(8.5, 4.0), true, 5.0),
            Eyes::Squeezed => {
                halo(p, &xf, Rect::from_center_size(c, Vec2::splat(13.0)), glow);
                let tip = c - vec2(side * 6.0, 0.0);
                for y in [-6.5, 6.5] {
                    let end = c + vec2(side * 6.0, y);
                    p.add(Shape::line_segment(
                        [xf.p(tip), xf.p(end)],
                        Stroke::new(4.6 * s, ink),
                    ));
                    p.circle_filled(xf.p(end), 2.3 * s, ink);
                }
                p.circle_filled(xf.p(tip), 2.3 * s, ink);
            }
            Eyes::Happy => light(c, vec2(8.5, 4.5), true, 5.5),
            Eyes::Resting => light(c + vec2(0.0, 3.0), vec2(8.0, 2.5), false, 4.4),
            _ => {
                let narrow = face.eyes == Eyes::Curious && side < 0.0;
                let tall = if narrow { 11.0 } else { 21.0 };
                let h = (tall * pose.eye_open.clamp(0.0, 1.0)).max(4.0);
                let eye = Rect::from_center_size(c, vec2(13.5, h));
                halo(p, &xf, eye, glow);
                let mut points = rounded(eye, 6.75);
                if face.eyes == Eyes::Worried {
                    // The top slopes down to the outside.
                    for q in &mut points {
                        let out = (q.x - c.x) * side / 6.75;
                        q.y = q.y.max(eye.top() + (2.8 + 3.0 * out).min(h - 4.0));
                    }
                }
                let points = points.into_iter().map(|q| xf.p(q)).collect();
                p.add(Shape::convex_polygon(points, ink, Stroke::NONE));
            }
        }
        if detail && face.eyes == Eyes::Happy {
            let cheek = Rect::from_center_size(c + vec2(side * 10.0, 14.0), vec2(5.0, 3.0));
            halo(p, &xf, cheek, theme::hue::pink());
            halo(p, &xf, cheek, theme::hue::pink());
        }
    }
    let m = pos2(0.0, 11.0) + look * 0.8;
    match face.mouth {
        Mouth::Smile => light(m, vec2(6.5, 2.6), false, 3.6),
        Mouth::Grin => light(m + vec2(0.0, 0.5), vec2(9.0, 5.0), false, 4.2),
        Mouth::Unsure => light(m + vec2(0.0, 1.0), vec2(5.5, 1.9), true, 3.6),
        Mouth::Open => {
            let r = Rect::from_center_size(m + vec2(0.0, 1.0), vec2(11.0, 8.5));
            halo(p, &xf, r, glow);
            solid(p, &xf, r, 4.2, ink, ink);
        }
        Mouth::Small => {
            p.circle_filled(xf.p(m), 2.6 * s, ink);
        }
    }

    // The microphone, on its arm from the left cup.
    let arm = curve(&xf, pos2(-57.0, 14.0), pos2(-55.0, 37.0), pos2(-29.0, 31.0));
    p.add(Shape::line(arm, Stroke::new(4.0 * s, deep)));
    let mic = xf.p(pos2(-27.0, 30.0));
    p.circle_filled(mic, 5.6 * s, deep);
    p.circle_filled(mic, 3.0 * s, accent.lerp_to_gamma(Color32::WHITE, 0.2));

    if pose.mood == Mood::Sleepy && pose.react.is_none() {
        for i in 0..3 {
            let up = (pose.clock * 0.35 + i as f32 / 3.0).fract();
            p.text(
                xf.p(pos2(52.0 + 16.0 * up, -44.0 - 26.0 * up)),
                egui::Align2::CENTER_CENTER,
                "z",
                theme::font_display((10.0 + 12.0 * up) * s),
                accent.gamma_multiply((up * 5.0).min(1.0) * (1.0 - up)),
            );
        }
    }

    for hand in face.hands {
        let r = Rect::from_center_size(hand, Vec2::splat(18.0));
        solid(p, &xf, r, 9.0, shell_top, shell_bottom);
    }
}

/// A rounded rectangle as a ring of points. Every rectangle gives the same number, so two can be
/// joined.
fn rounded(rect: Rect, radius: f32) -> Vec<Pos2> {
    use std::f32::consts::FRAC_PI_2;
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let inner = rect.shrink(r);
    let corners = [
        (inner.left_top(), 2.0),
        (inner.right_top(), 3.0),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), 1.0),
    ];
    let mut out = Vec::with_capacity(4 * 9);
    for (centre, quarter) in corners {
        for i in 0..=8 {
            let a = FRAC_PI_2 * (quarter + i as f32 / 8.0);
            out.push(centre + vec2(a.cos(), a.sin()) * r);
        }
    }
    out
}

/// A rounded rectangle lit from above, its edge fading out over one screen pixel.
fn solid(p: &egui::Painter, xf: &Xf, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let half = 0.5 / (xf.s * p.pixels_per_point());
    faded(p, xf, (rect.shrink(half), radius), half * 2.0, |y| {
        top.lerp_to_gamma(bottom, y)
    });
}

/// Light falling off around `rect`.
fn halo(p: &egui::Painter, xf: &Xf, rect: Rect, color: Color32) {
    faded(p, xf, (rect, 7.0), 11.0, |_| color.gamma_multiply(0.30));
}

/// A rounded rectangle coloured by its height (0 at the top, 1 at the bottom), then nothing `fade`
/// further out.
fn faded(
    p: &egui::Painter,
    xf: &Xf,
    (rect, radius): (Rect, f32),
    fade: f32,
    color: impl Fn(f32) -> Color32,
) {
    let inner = rounded(rect, radius);
    let outer = rounded(rect.expand(fade), radius + fade);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(xf.p(rect.center()), color(0.5));
    for (a, b) in inner.iter().zip(&outer) {
        let y = ((a.y - rect.top()) / rect.height().max(0.01)).clamp(0.0, 1.0);
        mesh.colored_vertex(xf.p(*a), color(y));
        mesh.colored_vertex(xf.p(*b), Color32::TRANSPARENT);
    }
    let n = inner.len() as u32;
    for i in 0..n {
        let (a, b) = (1 + 2 * i, 1 + 2 * ((i + 1) % n));
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    p.add(Shape::mesh(mesh));
}

/// Half an ellipse around `c`: over it, or under it.
fn arch(xf: &Xf, c: Pos2, half: Vec2, up: bool) -> Vec<Pos2> {
    let dir = if up { -1.0 } else { 1.0 };
    (0..=16)
        .map(|i| {
            let a = std::f32::consts::PI * (1.0 - i as f32 / 16.0);
            let y = (a.sin() * 2.0 - 1.0) * half.y * dir;
            xf.p(c + vec2(a.cos() * half.x, y))
        })
        .collect()
}

fn curve(xf: &Xf, from: Pos2, bend: Pos2, to: Pos2) -> Vec<Pos2> {
    (0..=14)
        .map(|i| {
            let t = i as f32 / 14.0;
            let u = 1.0 - t;
            let q =
                from.to_vec2() * (u * u) + bend.to_vec2() * (2.0 * u * t) + to.to_vec2() * (t * t);
            xf.p(q.to_pos2())
        })
        .collect()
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

    #[test]
    fn each_mood_has_its_face() {
        let of = |mood| {
            let f = face_for(&posed(mood), None);
            (f.eyes, f.mouth, f.light)
        };
        assert_eq!(of(Mood::Idle), (Eyes::Open, Mouth::Smile, Light::Ok));
        assert_eq!(of(Mood::Look), (Eyes::Open, Mouth::Smile, Light::Ok));
        assert_eq!(
            of(Mood::Warning),
            (Eyes::Worried, Mouth::Unsure, Light::Warn)
        );
        assert_eq!(of(Mood::Celebrate), (Eyes::Happy, Mouth::Grin, Light::Ok));
        assert_eq!(of(Mood::Think), (Eyes::Curious, Mouth::Small, Light::Dim));
        assert_eq!(of(Mood::Sleepy), (Eyes::Resting, Mouth::Small, Light::Dim));
        // Any awake mood can speak.
        for mood in [Mood::Idle, Mood::Talking, Mood::Warning, Mood::Celebrate] {
            let mut pose = posed(mood);
            pose.mouth_open = true;
            assert_eq!(face_for(&pose, None).mouth, Mouth::Open, "{mood:?}");
        }
        let cheer = face_for(&posed(Mood::Celebrate), None);
        assert!(cheer.hands.iter().all(|h| h.y < 0.0), "both hands are up");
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
                paint(ui, big, &pose, &face_for(&pose, Some(12.0)), true);
                let small = Rect::from_center_size(pos2(300.0, 120.0), vec2(48.0, 48.0));
                paint(ui, small, &pose, &face_for(&pose, None), false);
            }
        });
        out.textures_delta.clear();
        assert!(!out.shapes.is_empty(), "the painter produced no shapes");
    }

    #[test]
    fn pointing_moves_the_right_hand() {
        let hand = |point| face_for(&Pose::rest(Mood::Warning), point).hands[1].y;
        assert!(hand(Some(-40.0)) < hand(None));
        assert!(hand(Some(40.0)) > hand(Some(-40.0)));
        // However far down the list is, his hand stays by him.
        assert_eq!(hand(Some(900.0)), 52.0);
    }

    #[test]
    fn a_line_stays_while_the_card_is_up_and_changes_next_time() {
        let mut e = Eric::new(1);
        e.say(10.0, Some("mic"));
        let first = e.card_line;
        assert!(first.is_some());
        for i in 0..200 {
            e.say(10.0 + f64::from(i) / 60.0, Some("mic"));
        }
        // Clicking him does not change what the card says, nor use up its lines.
        for i in 0..9 {
            e.poke(13.4 + f64::from(i) * 0.01);
        }
        assert_eq!(e.card_line, first);
        e.say(60.0, Some("mic"));
        assert_ne!(e.card_line, first);
    }

    #[test]
    fn he_waves_when_he_appears_but_not_about_a_problem() {
        for (mood, waves) in [(Mood::Idle, true), (Mood::Warning, false)] {
            let mut e = Eric::new(1);
            e.say(10.0, None);
            assert_eq!(e.tick(10.2, FULL, None, rect(), mood).wave.is_some(), waves);
            assert!(e.tick(13.0, FULL, None, rect(), mood).wave.is_none());
        }
        let mut calm = Eric::new(1);
        calm.say(10.0, None);
        let pose = calm.tick(10.2, CALM, None, rect(), Mood::Idle);
        assert!(pose.wave.is_none());
    }

    #[test]
    fn clicking_him_makes_him_react_and_too_much_makes_him_dizzy() {
        let mut e = Eric::new(1);
        e.say(10.0, None);
        e.poke(10.0);
        let said = e.bubble.expect("he answers").0;
        let hello = quips::LINES.iter().find(|(t, _)| *t == "hello").unwrap().1;
        assert!(hello.contains(&said));
        let pose = e.tick(10.1, FULL, None, rect(), Mood::Idle);
        assert_eq!(pose.react, Some(React::Wink));
        for i in 1..DIZZY_AFTER {
            e.poke(10.0 + f64::from(i) * 0.4);
        }
        assert_eq!(e.react.map(|r| r.0), Some(React::Dizzy));
        // Left alone, he forgets it.
        e.poke(30.0);
        assert_eq!(e.react.map(|r| r.0), Some(React::Giggle));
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
