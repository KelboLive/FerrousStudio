//! Rehearse: pretend to be live for half a minute, then watch it the way viewers would have.
//!
//! One click, three seconds to get ready, and the whole app stays usable while it runs: Eric's
//! prompts stand in the strip under the picture and nowhere else. Afterwards a window plays it back,
//! says what was wrong and puts right what it can. What is measured and how is in
//! [`crate::rehearsal`]; the file is made by the engine, like the stream, and never leaves this PC.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use ferrous_audio::rehearse::{Playback, StemTap};
use ferrous_audio::AudioChannel;
use ferrous_core::filters::{Filter, VideoFilters};
use ferrous_engine::{RehearsalPlan, StartCancel, StopCompletion};

use super::*;
use crate::eric::{Eric, Mood, Prefs};
use crate::rehearsal::{self, Cam, Finding, Notes, Picture, Reel, Report, LENGTH};
use crate::{kit, sheet};

/// Time to get ready.
const COUNT: f32 = 3.0;
/// The sound is kept a little longer than the picture is asked for.
const TAP_SECS: usize = LENGTH as usize + 5;
/// How tall the strip under the picture has to be for the buttons in it.
const BAR_W: f32 = 760.0;

pub(super) struct Rehearsal {
    stage: Stage,
    eric: Eric,
    /// The strip under the picture showed the bar this frame.
    in_strip: bool,
}

enum Stage {
    /// Counting down, while the encoder already gets going.
    Counting {
        since: Instant,
        cancel: StartCancel,
        start: Receiver<Result<RehearsalPlan, String>>,
        ready: Option<RehearsalPlan>,
    },
    Running(Box<Take>),
    /// Being saved and gone over.
    Wrapping(Receiver<Result<Report, String>>),
    Review(Box<Review>),
}

/// A rehearsal while it runs.
struct Take {
    began: Instant,
    plan: RehearsalPlan,
    tap: Arc<StemTap>,
    scene: usize,
    spoke: bool,
    played: bool,
    switched: bool,
    looked: Option<Instant>,
    notes: Notes,
}

/// A rehearsal while it is watched.
struct Review {
    report: Report,
    size: (usize, usize),
    fps: u32,
    ffmpeg: PathBuf,
    playback: Arc<Playback>,
    reel: Option<Reel>,
    /// Play as soon as the first picture is there.
    wanted: bool,
    shown: Option<Picture>,
    texture: Option<egui::TextureHandle>,
    /// What to put back, while the fixes are in.
    undo: Option<Vec<Undo>>,
    after: bool,
    phone: bool,
    /// There is no device to hear it on.
    deaf: bool,
}

/// How one thing was before its fix.
enum Undo {
    Volume(String, f32),
    Muted(String),
    Filters(u64, VideoFilters),
}

/// What was asked for in the window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Ask {
    Close,
    Again,
    GoLive,
    Fix,
    Undo,
    Settings(&'static str),
}

/// The words on one card.
struct Card {
    good: bool,
    title: String,
    text: String,
    /// Where to see it, or hear it.
    at: Option<f32>,
    sound: bool,
    /// A page of the settings, when no click here helps.
    page: Option<(&'static str, &'static str)>,
}

fn clock(t: f32) -> String {
    let t = t.max(0.0) as u32;
    format!("{}:{:02}", t / 60, t % 60)
}

fn card_of(finding: &Finding, at: Option<f32>, fixed: bool) -> Card {
    let (title, text, page) = match (finding, fixed) {
        (Finding::Drowned { .. }, false) => (
            "The game drowns you out",
            "Your voice was quieter than everything else.".to_string(),
            None,
        ),
        (Finding::Drowned { .. }, true) => (
            "Game turned down",
            "Your voice is now clearly on top.".into(),
            None,
        ),
        (Finding::Silent { muted: true }, false) => (
            "Nobody can hear you",
            "Your microphone was muted.".into(),
            None,
        ),
        (Finding::Silent { muted: true }, true) => (
            "Microphone is on",
            "Rehearse again to hear yourself.".into(),
            None,
        ),
        (Finding::Silent { muted: false }, _) => (
            "No voice came through",
            "Say something next time, or check that the right microphone is chosen.".into(),
            Some(("audio", "Open Audio settings")),
        ),
        (Finding::Quiet { .. }, true) if finding.can_fix() => (
            "Turned up",
            if finding.still_short() < 4.0 {
                "About as loud as other streams now.".into()
            } else {
                "Better, but still quieter than other streams. Turn up the microphone or the game itself too."
                    .into()
            },
            None,
        ),
        (Finding::Quiet { short, .. }, _) => (
            "Quieter than other streams",
            if finding.can_fix() {
                // 10 dB more sounds about twice as loud.
                let times = if *short < 14.0 { "twice" } else { "three times" };
                format!("It can be heard, but others are about {times} as loud. People would have to turn you up.")
            } else {
                "The faders are all the way up. Turn up the microphone or the game itself.".into()
            },
            None,
        ),
        (Finding::Dark { .. }, false) => (
            "Your webcam is dark",
            "Viewers can hardly see your face.".into(),
            None,
        ),
        (Finding::Dark { .. }, true) => (
            "Webcam brightened",
            "Your face is easier to see.".into(),
            None,
        ),
        (Finding::Black, _) => (
            "The picture is black",
            "Check that your sources are shown, and that the game or screen is captured.".into(),
            None,
        ),
        (Finding::Stutter { missed }, _) => (
            "The picture stuttered",
            format!("{missed} pictures were missed. Lower the quality a little, or close other programs."),
            Some(("stream", "Open Stream settings")),
        ),
    };
    Card {
        good: fixed && finding.can_fix(),
        title: title.into(),
        text,
        at,
        sound: matches!(finding, Finding::Drowned { .. }),
        page,
    }
}

/// One card for everything that was fine.
fn good_card(findings: &[(Finding, Option<f32>)], switched: bool) -> Option<Card> {
    let has = |f: fn(&Finding) -> bool| findings.iter().any(|(x, _)| f(x));
    let black = has(|f| matches!(f, Finding::Black));
    let mut good = Vec::new();
    if !black && !has(|f| matches!(f, Finding::Stutter { .. })) {
        good.push("smooth picture");
    }
    if !has(|f| matches!(f, Finding::Silent { .. } | Finding::Drowned { .. })) {
        good.push("clear voice");
    }
    if !has(|f| matches!(f, Finding::Quiet { .. } | Finding::Silent { .. })) {
        good.push("good volume");
    }
    if switched && !black {
        good.push("clean scene switch");
    }
    let (first, rest) = good.split_first()?;
    let mut text = first[..1].to_uppercase() + &first[1..];
    for g in rest {
        text.push_str(", ");
        text.push_str(g);
    }
    text.push('.');
    Some(Card {
        good: true,
        title: if findings.is_empty() {
            "All good"
        } else {
            "Everything else is good"
        }
        .into(),
        text,
        at: None,
        sound: false,
        page: None,
    })
}

fn headline(findings: usize, left: usize, fixed: bool) -> (String, &'static str) {
    let before = "This is what your viewers would have seen and heard.";
    match (findings, left, fixed) {
        (0, ..) => ("That looked great. You are ready".into(), before),
        (_, 0, true) => (
            "Much better. You are ready".into(),
            "Flip between Before and After to see and hear the difference.",
        ),
        (_, _, true) => (
            "Better. Something is left for you".into(),
            "Flip between Before and After to see and hear the difference.",
        ),
        (1, ..) => ("One quick thing before you go live".into(), before),
        (2, ..) => ("Two quick things before you go live".into(), before),
        (3, ..) => ("Three quick things before you go live".into(), before),
        (n, ..) => (format!("{n} quick things before you go live"), before),
    }
}

fn fix_label(fixable: usize) -> &'static str {
    match fixable {
        1 => "Fix it for me",
        2 => "Fix both for me",
        _ => "Fix them all for me",
    }
}

/// What Eric says while it runs.
fn prompt(spoke: bool, played: bool, switched: bool, scenes: usize) -> &'static str {
    if !spoke {
        "Say hi to your viewers"
    } else if !played {
        "Now play something, loud is good"
    } else if !switched && scenes > 1 {
        "Try switching a scene"
    } else {
        "Lovely. Keep going"
    }
}

/// The size to decode at: as large as it is watched, and never more than it has.
fn reel_size((w, h): (u32, u32)) -> (usize, usize) {
    let scale = (960.0 / w.max(1) as f32)
        .min(720.0 / h.max(1) as f32)
        .min(1.0);
    let even = |v: u32| ((v as f32 * scale / 2.0).round() as usize * 2).max(2);
    (even(w), even(h))
}

impl Review {
    fn new(report: Report, plan: RehearsalPlan, fps: u32, ffmpeg: PathBuf, deaf: bool) -> Self {
        let mut report = report;
        let playback = Arc::new(Playback::new(
            std::mem::take(&mut report.before),
            std::mem::take(&mut report.after),
        ));
        let mut r = Self {
            report,
            size: reel_size(plan.size),
            fps: fps.clamp(1, 60),
            ffmpeg,
            playback,
            reel: None,
            wanted: true,
            shown: None,
            texture: None,
            undo: None,
            after: false,
            phone: false,
            deaf,
        };
        r.go(0.0);
        r
    }

    /// Goes on from `t`; what was playing goes on playing.
    fn go(&mut self, t: f32) {
        let t = f64::from(t.clamp(0.0, (self.report.seconds - 0.2).max(0.0)));
        self.wanted |= self.playback.playing();
        self.playback.set_playing(false);
        self.playback.seek(t);
        self.reel = None; // the old one ends before the next starts
        self.reel = Reel::open(
            &self.ffmpeg,
            &self.report.path,
            (self.report.lead, t),
            self.size,
            self.fps,
        )
        .map_err(|e| log::warn!("rehearsal: no playback: {e}"))
        .ok();
    }

    fn playing(&self) -> bool {
        self.wanted || self.playback.playing()
    }

    fn toggle(&mut self) {
        if self.playing() {
            self.wanted = false;
            self.playback.set_playing(false);
        } else if self.reel.is_some() && self.shown.is_some() {
            self.playback.set_playing(true);
        } else {
            self.wanted = true;
        }
    }

    fn side(&mut self, after: bool) {
        self.after = after;
        self.playback.use_second(after);
        self.texture = None; // the same picture, drawn again
    }

    /// Takes the picture that is due and keeps the window going while it plays.
    fn step(&mut self, ctx: &egui::Context) {
        let mut now = self.playback.seconds();
        if self.playback.playing() && now >= f64::from(self.report.seconds) {
            self.playback.set_playing(false);
            self.go(0.0);
            now = 0.0;
        }
        let playing = self.playback.playing();
        // Paused after a jump, the picture that was jumped to is still wanted.
        let fresh = self
            .reel
            .as_mut()
            .and_then(|r| r.due(if playing { now } else { now + 0.02 }));
        if let Some(p) = fresh {
            self.shown = Some(p);
            self.texture = None;
            if std::mem::take(&mut self.wanted) {
                self.playback.set_playing(true);
            }
        }
        if self.wanted && self.reel.as_ref().is_none_or(Reel::ended) {
            // Nothing to show from here: let it be heard rather than wait for ever.
            self.wanted = false;
            self.playback.set_playing(true);
        }
        if let (None, Some(p)) = (&self.texture, &self.shown) {
            let (w, h) = self.size;
            let mut rgba = p.rgba.clone();
            if self.after {
                self.report.look.apply(&mut rgba, self.size, p.at as f32);
            }
            let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
            self.texture = Some(ctx.load_texture("rehearsal", image, egui::TextureOptions::LINEAR));
        }
        if self.playing() {
            ctx.request_repaint_after(Duration::from_secs_f64(0.5 / f64::from(self.fps)));
        } else if self.shown.is_none() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

/// Where a picture of `size` sits in `area`, as large as it fits.
fn fitted(area: Rect, (w, h): (usize, usize), most: f32) -> Rect {
    let size = Vec2::new(w.max(1) as f32, h.max(1) as f32);
    let scale = (area.width() / size.x).min(area.height() / size.y) * most;
    Rect::from_center_size(area.center(), size * scale)
}

/// Two words to choose between, over the picture.
fn sides(ui: &mut egui::Ui, at: Pos2, after: bool) -> Option<bool> {
    let each = Vec2::new(82.0, 36.0);
    let back = Rect::from_min_size(at, Vec2::new(each.x * 2.0 + 6.0, each.y + 6.0));
    ui.painter()
        .rect_filled(back, theme::radius_control(), theme::panel());
    let mut pick = None;
    for (i, (name, value)) in [("Before", false), ("After", true)].into_iter().enumerate() {
        let min = back.min + Vec2::new(3.0 + i as f32 * each.x, 3.0);
        let r = Rect::from_min_size(min, each);
        let resp = ui.interact(r, ui.id().with(name), Sense::click());
        let on = value == after;
        let fill = if on {
            theme::selected_fill()
        } else {
            Color32::TRANSPARENT.lerp_to_gamma(theme::hover_fill(), kit::lit(ui, &resp))
        };
        ui.painter().rect_filled(r, theme::radius_sm(), fill);
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            name,
            theme::font_display(theme::TYPE_BODY),
            if on { theme::accent() } else { theme::text() },
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                r,
                theme::radius_sm(),
                theme::focus_ring(),
                StrokeKind::Inside,
            );
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            pick = Some(value);
        }
    }
    pick
}

/// Play, or the two bars of a pause: the icon font has none.
fn play_button(ui: &mut egui::Ui, playing: bool) -> egui::Response {
    if !playing {
        return kit::icon_button(ui, Icon::Play, "Play");
    }
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(kit::FIELD_H), Sense::click());
    let fill = theme::control_fill().lerp_to_gamma(theme::hover_fill(), kit::lit(ui, &resp));
    let p = ui.painter();
    p.rect_filled(r, theme::radius_control(), fill);
    for x in [-4.0, 4.0] {
        let bar = Rect::from_center_size(r.center() + Vec2::new(x, 0.0), Vec2::new(4.0, 14.0));
        p.rect_filled(bar, 1.5, theme::text());
    }
    if resp.has_focus() {
        p.rect_stroke(
            r,
            theme::radius_control(),
            theme::focus_ring(),
            StrokeKind::Inside,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Pause"));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The line to jump along, with a dot where something was wrong. Returns where to go.
fn timeline(ui: &mut egui::Ui, now: f32, length: f32, marks: &[f32]) -> Option<f32> {
    let size = Vec2::new(ui.available_width(), 36.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let line = r.shrink2(Vec2::new(9.0, 0.0));
    let length = length.max(0.1);
    let x = |t: f32| line.left() + line.width() * (t / length).clamp(0.0, 1.0);
    let p = ui.painter();
    let track = Rect::from_center_size(line.center(), Vec2::new(line.width(), 6.0));
    p.rect_filled(track, 3.0, theme::control_fill());
    p.rect_filled(track.with_max_x(x(now)), 3.0, theme::accent());
    for m in marks {
        let c = egui::pos2(x(*m), line.center().y);
        p.circle_filled(c, 9.0, theme::panel());
        p.circle_filled(c, 6.5, theme::warn());
    }
    p.circle_filled(egui::pos2(x(now), line.center().y), 8.0, theme::text());
    if resp.has_focus() {
        p.rect_stroke(
            r,
            theme::radius_sm(),
            theme::focus_ring(),
            StrokeKind::Inside,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::slider(true, f64::from(now), "Where in the rehearsal"));
    let at = resp.interact_pointer_pos().filter(|_| {
        // While dragging only now and then: every jump starts the decoder again.
        resp.clicked() || resp.drag_stopped()
    })?;
    // A dot is easy to hit.
    let near = marks.iter().copied().find(|m| (x(*m) - at.x).abs() < 12.0);
    Some(near.unwrap_or((at.x - line.left()) / line.width() * length))
}

/// One finding. Returns where to jump, or a page to open.
fn card_ui(ui: &mut egui::Ui, card: &Card) -> (Option<f32>, Option<&'static str>) {
    let (mut jump, mut open) = (None, None);
    egui::Frame::new()
        .fill(theme::card_fill())
        .corner_radius(theme::radius_card() as u8)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (icon, hue, word) = if card.good {
                    (Icon::Check, theme::ok(), "Good")
                } else {
                    (Icon::Warn, theme::warn(), "To fix")
                };
                icons::tile_ui(ui, 34.0, icon, hue)
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, word));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let title = RichText::new(&card.title)
                        .font(theme::font_display(theme::TYPE_TITLE))
                        .color(theme::text());
                    ui.add(egui::Label::new(title).wrap());
                    let text = RichText::new(&card.text)
                        .font(theme::font_ui(theme::TYPE_BODY))
                        .color(theme::muted());
                    ui.add(egui::Label::new(text).wrap());
                    let link = |ui: &mut egui::Ui, words: String| {
                        let words = RichText::new(words)
                            .font(theme::font_display(theme::TYPE_BODY))
                            .color(theme::accent());
                        ui.add(
                            egui::Button::new(words)
                                .frame(false)
                                .min_size(Vec2::new(0.0, 28.0)),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    };
                    if let Some(t) = card.at {
                        if link(
                            ui,
                            format!(
                                "{} it at {}",
                                if card.sound { "Hear" } else { "See" },
                                clock(t)
                            ),
                        ) {
                            jump = Some(t);
                        }
                    }
                    if let Some((page, label)) = card.page {
                        if link(ui, label.into()) {
                            open = Some(page);
                        }
                    }
                });
            });
        });
    (jump, open)
}

/// The window's body.
fn review_ui(
    ui: &mut egui::Ui,
    r: &mut Review,
    eric: &mut Eric,
    prefs: Prefs,
    switched: bool,
) -> Option<Ask> {
    let mut ask = None;
    ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_M);
    let fixed = r.undo.is_some();
    let found = &r.report.findings;
    let fixable = found.iter().filter(|(f, _)| f.can_fix()).count();
    let left = if fixed {
        found.len() - fixable
    } else {
        found.len()
    };
    let (title, sub) = headline(found.len(), left, fixed);

    // Eric, how it went, and the way out.
    let (top, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 76.0), Sense::hover());
    let face = Rect::from_min_size(top.min, Vec2::splat(76.0));
    let mood = if left == 0 {
        Mood::Celebrate
    } else {
        Mood::Warning
    };
    eric.show(ui, face, prefs, mood, None, None);
    let x = face.right() + theme::SPACE_L;
    let room = top.right() - x - kit::FIELD_H - theme::SPACE_M;
    for (text, dy, font, ink) in [
        (
            title.as_str(),
            -13.0,
            theme::font_display(theme::TYPE_FIGURE),
            theme::text(),
        ),
        (sub, 15.0, theme::font_ui(theme::TYPE_TITLE), theme::muted()),
    ] {
        kit::one_line(
            ui.painter(),
            egui::pos2(x, top.center().y + dy),
            text,
            font,
            ink,
            room,
        );
    }
    let corner = Rect::from_min_size(
        egui::pos2(top.right() - kit::FIELD_H, top.top()),
        Vec2::splat(kit::FIELD_H),
    );
    let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(corner));
    if kit::icon_button(&mut slot, Icon::Close, "Close").clicked() {
        ask = Some(Ask::Close);
    }

    let mut jump = None;
    let body = ui.available_rect_before_wrap();
    let side = (body.width() * 0.3).clamp(250.0, 340.0);
    let watch = body.with_max_x(body.right() - side - theme::SPACE_XL);
    let cards = body.with_min_x(body.right() - side);

    // The picture, and under it where in it we are.
    let mut ui_l = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(watch)
            .id_salt("rehearsal-watch"),
    );
    let foot = 44.0;
    let screen = watch.with_max_y(watch.bottom() - foot);
    ui_l.painter()
        .rect_filled(screen, theme::radius_control(), Color32::BLACK);
    let most = if r.phone { 0.46 } else { 1.0 };
    let at = fitted(screen, r.size, most);
    if let Some(t) = &r.texture {
        let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let round = if r.phone {
            14.0
        } else {
            theme::radius_control()
        };
        if r.phone {
            ui_l.painter()
                .rect_filled(at.expand(8.0), 20.0, theme::control_fill());
        }
        ui_l.painter().add(
            egui::epaint::RectShape::filled(at, round, Color32::WHITE).with_texture(t.id(), uv),
        );
    } else {
        let wheel = Rect::from_center_size(screen.center(), Vec2::splat(28.0));
        ui_l.put(wheel, egui::Spinner::new().color(theme::muted()));
    }
    let over = ui_l.interact(screen, ui_l.id().with("picture"), Sense::CLICK);
    if over.clicked() {
        r.toggle();
    }
    if fixed {
        let at = screen.min + Vec2::splat(theme::SPACE_M);
        if let Some(after) = sides(&mut ui_l, at, r.after) {
            r.side(after);
        }
    }
    let row = Rect::from_min_max(
        egui::pos2(watch.left(), watch.bottom() - 36.0),
        watch.right_bottom(),
    );
    let mut ui_f = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(row)
            .layout(Layout::left_to_right(Align::Center))
            .id_salt("rehearsal-foot"),
    );
    if play_button(&mut ui_f, r.playing()).clicked() {
        r.toggle();
    }
    let now = (r.playback.seconds() as f32).min(r.report.seconds);
    ui_f.label(
        RichText::new(format!("{} / {}", clock(now), clock(r.report.seconds)))
            .font(theme::font_mono(theme::TYPE_BODY))
            .color(theme::text()),
    );
    let marks: Vec<f32> = if fixed {
        Vec::new()
    } else {
        r.report.findings.iter().filter_map(|f| f.1).collect()
    };
    let rest = ui_f.available_width() - 142.0;
    ui_f.allocate_ui(Vec2::new(rest, 36.0), |ui| {
        jump = timeline(ui, now, r.report.seconds, &marks);
    });
    let phone = egui::Button::new(icons::entry(Icon::Phone, "Phone size"))
        .min_size(Vec2::new(0.0, kit::FIELD_H))
        .selected(r.phone);
    if ui_f
        .add(phone)
        .on_hover_text("As small as on a phone: can people still read it?")
        .clicked()
    {
        r.phone = !r.phone;
    }

    // What was found, and what to do about it.
    let mut ui_r = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cards)
            .id_salt("rehearsal-cards"),
    );
    ui_r.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
    let mut shown: Vec<Card> = r
        .report
        .findings
        .iter()
        .map(|(f, at)| card_of(f, *at, fixed))
        .collect();
    shown.extend(good_card(&r.report.findings, switched));
    let buttons = theme::CTA_HEIGHT * 2.0 + theme::SPACE_S;
    egui::ScrollArea::vertical()
        .id_salt("rehearsal-findings")
        .auto_shrink([false, false])
        .max_height(cards.height() - buttons - theme::SPACE_M)
        .show(&mut ui_r, |ui| {
            for c in &shown {
                let (to, page) = card_ui(ui, c);
                jump = to.or(jump);
                ask = page.map(Ask::Settings).or(ask);
            }
            if r.deaf {
                kit::note(
                    ui,
                    "You can't hear this: no monitoring device is open. Choose one in Settings > Audio.",
                );
            }
        });
    let low = Rect::from_min_max(
        egui::pos2(cards.left(), cards.bottom() - buttons),
        cards.right_bottom(),
    );
    let mut ui_b = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(low)
            .id_salt("rehearsal-buttons"),
    );
    ui_b.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_S);
    let fix = !fixed && fixable > 0;
    let main = if fix { fix_label(fixable) } else { "Go Live" };
    if kit::primary(&mut ui_b, None, main).clicked() {
        ask = Some(if fix { Ask::Fix } else { Ask::GoLive });
    }
    let other = if fixed {
        Some(("Undo the fixes", Ask::Undo))
    } else {
        fix.then_some(("Go Live anyway", Ask::GoLive))
    };
    ui_b.columns(1 + usize::from(other.is_some()), |col| {
        if kit::secondary(&mut col[0], None, "Rehearse again").clicked() {
            ask = Some(Ask::Again);
        }
        if let Some((text, what)) = other {
            if kit::secondary(&mut col[1], None, text).clicked() {
                ask = Some(what);
            }
        }
    });
    ui.allocate_rect(body, Sense::hover());

    // Space plays and the arrows jump, unless a button has the keyboard.
    if ui.memory(|m| m.focused().is_none()) {
        let (space, by) = ui.input_mut(|i| {
            let mut hit = |key| i.consume_key(egui::Modifiers::NONE, key);
            let back = hit(egui::Key::ArrowLeft);
            let on = hit(egui::Key::ArrowRight);
            (
                hit(egui::Key::Space),
                f32::from(u8::from(on)) - f32::from(u8::from(back)),
            )
        });
        if space {
            r.toggle();
        }
        if by != 0.0 {
            jump = Some(now + by * 5.0);
        }
    }
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ask = Some(Ask::Close);
    }
    if let Some(t) = jump {
        r.go(t);
    }
    ask
}

/// One thing to do, and whether it was done.
fn chip(ui: &mut egui::Ui, done: bool, todo: &str, did: &str) {
    let text = if done { did } else { todo };
    let ink = if done { theme::ok() } else { theme::muted() };
    let words =
        ui.painter()
            .layout_no_wrap(text.into(), theme::font_display(theme::TYPE_SECONDARY), ink);
    let size = Vec2::new(words.size().x + 40.0, 30.0);
    let (r, resp) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let fill = if done {
        theme::tint(theme::ok(), 0.16)
    } else {
        theme::control_fill()
    };
    p.rect_filled(r, 15.0, fill);
    let dot = egui::pos2(r.left() + 16.0, r.center().y);
    if done {
        p.circle_filled(dot, 8.0, theme::ok());
        icons::paint(
            p,
            Rect::from_center_size(dot, Vec2::splat(10.0)),
            Icon::Tick,
            theme::panel(),
        );
    } else {
        p.circle_stroke(dot, 7.0, Stroke::new(1.5, theme::muted()));
    }
    p.galley(
        egui::pos2(r.left() + 30.0, r.center().y - words.size().y / 2.0),
        words,
        ink,
    );
    let said = format!("{text}: {}", if done { "done" } else { "to do" });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, said.clone()));
}

/// The seconds left, as a ring that runs out.
fn ring(ui: &mut egui::Ui, left: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
    let p = ui.painter();
    p.circle_stroke(r.center(), 11.0, Stroke::new(4.0, theme::control_fill()));
    let part = (left / LENGTH).clamp(0.0, 1.0);
    let n = (part * 48.0).ceil() as usize;
    let points: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = part * std::f32::consts::TAU * i as f32 / n.max(1) as f32
                - std::f32::consts::FRAC_PI_2;
            r.center() + Vec2::angled(a) * 11.0
        })
        .collect();
    if part > 0.0 {
        p.add(egui::Shape::line(points, Stroke::new(4.0, theme::accent())));
    }
}

/// Everything in the strip while it runs. True when it should end now.
fn bar_ui(
    ui: &mut egui::Ui,
    eric: &mut Eric,
    prefs: Prefs,
    take: Option<&Take>,
    scenes: usize,
) -> bool {
    let mut stop = false;
    ui.spacing_mut().item_spacing.x = theme::SPACE_M;
    let (face, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
    let mood = if take.is_some_and(|t| t.spoke && t.played) {
        Mood::Celebrate
    } else {
        Mood::Talking
    };
    eric.show(ui, face, prefs, mood, None, None);
    let words = match take {
        Some(t) => prompt(t.spoke, t.played, t.switched, scenes),
        None => "Having a look at it\u{2026}",
    };
    ui.label(
        RichText::new(words)
            .font(theme::font_display(theme::TYPE_TITLE))
            .color(theme::text()),
    );
    let Some(take) = take else {
        ui.add(egui::Spinner::new().color(theme::accent()));
        return false;
    };
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        stop = sheet::act(ui, "Stop and watch", true, true);
        let left = (LENGTH - take.began.elapsed().as_secs_f32()).max(0.0);
        ui.allocate_ui_with_layout(
            Vec2::new(36.0, 30.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(
                    RichText::new(format!("{} s", left.ceil()))
                        .font(theme::font_mono(theme::TYPE_BODY))
                        .color(theme::text()),
                );
            },
        );
        ring(ui, left);
        ui.add_space(theme::SPACE_S);
        if scenes > 1 {
            chip(ui, take.switched, "Switch a scene", "Scene switched");
        }
        chip(ui, take.played, "Play something", "Heard the game");
        chip(ui, take.spoke, "Talk", "Heard you");
    });
    stop
}

/// The channels somebody speaks on.
fn voices(settings: &Settings) -> HashSet<String> {
    let extra = settings.audio.extra_inputs.iter().filter(|e| !e.loopback);
    std::iter::once("mic".to_string())
        .chain(extra.map(|e| e.id.clone()))
        .collect()
}

impl FerrousApp {
    /// Whether the button to rehearse makes sense now.
    pub(super) fn can_rehearse(&self) -> bool {
        self.rehearse.is_none()
            && !self.engine.is_streaming()
            && !self.is_starting(StartKind::Stream)
    }

    pub(super) fn start_rehearsal(&mut self) {
        self.end_rehearsal();
        if !self.can_rehearse() {
            return;
        }
        let cancel = StartCancel::new();
        let (control, token) = (self.engine.control(), cancel.clone());
        let (tx, start) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("start rehearsal".into())
            .spawn(move || {
                let _ = tx.send(
                    control
                        .start_rehearsal(&token)
                        .map_err(|e| format!("{e:#}")),
                );
            });
        if let Err(e) = spawned {
            self.toast(format!("Couldn't start: {e}"), true);
            return;
        }
        self.eric_advice = None;
        self.rehearse = Some(Rehearsal {
            stage: Stage::Counting {
                since: Instant::now(),
                cancel,
                start,
                ready: None,
            },
            eric: Eric::seeded_now(),
            in_strip: false,
        });
    }

    /// Ends it wherever it is, and leaves nothing behind.
    pub(super) fn end_rehearsal(&mut self) {
        let Some(r) = self.rehearse.take() else {
            return;
        };
        let mixer = self.engine.mixer();
        mixer.set_stem_tap(None);
        mixer.set_playback(None);
        let control = self.engine.control();
        match r.stage {
            Stage::Review(r) => {
                drop(r); // its decoder has the file open
                let _ = std::fs::remove_file(ferrous_engine::rehearsal_path());
            }
            Stage::Counting { cancel, start, .. } => {
                cancel.cancel();
                // It may be up before it hears of that.
                std::thread::spawn(move || {
                    let _ = start.recv();
                    clear_away(control.stop_rehearsal());
                });
            }
            Stage::Running(_) => {
                let done = control.stop_rehearsal();
                std::thread::spawn(move || clear_away(done));
            }
            Stage::Wrapping(rx) => {
                std::thread::spawn(move || {
                    let _ = rx.recv();
                    let _ = std::fs::remove_file(ferrous_engine::rehearsal_path());
                });
            }
        }
    }

    /// The webcam on the picture that goes out, when there is one.
    fn cam_shown(&self, plan: &RehearsalPlan) -> Option<Cam> {
        let scene = self.scenes.scenes.get(self.scenes.current)?;
        let main = self.canvas_size();
        let main = (main.0 as u32, main.1 as u32);
        let (cw, ch) = (plan.canvas.0 as f32, plan.canvas.1 as f32);
        let cams = scene.items.iter().enumerate().filter_map(|(i, item)| {
            if !matches!(item.source, SourceConfig::VideoDevice { .. }) {
                return None;
            }
            let state = scene.group_state(i);
            let (t, visible) = if plan.vertical {
                scene.vertical_layout_in(item, &state, plan.canvas, main)
            } else {
                (state.map.apply(&item.transform), item.visible)
            };
            if !visible {
                return None;
            }
            let ((w, h), _) = self.engine.source_info(item.id)?;
            let corners = t.corners(w, h);
            let span = |of: fn(&(f32, f32)) -> f32, size: f32| {
                let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                for c in &corners {
                    lo = lo.min(of(c));
                    hi = hi.max(of(c));
                }
                ((lo / size).clamp(0.0, 1.0), (hi / size).clamp(0.0, 1.0))
            };
            let ((x0, x1), (y0, y1)) = (span(|c| c.0, cw), span(|c| c.1, ch));
            let area = (x1 - x0) * (y1 - y0);
            (area > 0.005).then(|| {
                let cam = Cam {
                    item: item.id,
                    name: item.name.clone(),
                    at: [x0, y0, x1, y1],
                };
                (area, cam)
            })
        });
        cams.max_by(|a, b| a.0.total_cmp(&b.0)).map(|c| c.1)
    }

    /// Moves it on. Called whether or not the window is drawn, because the game may be in front.
    pub(super) fn rehearse_tick(&mut self, ctx: &egui::Context) {
        let Some(mut r) = self.rehearse.take() else {
            return;
        };
        let scene = self.scenes.current;
        let next = match &mut r.stage {
            Stage::Counting {
                since,
                start,
                ready,
                ..
            } => {
                ctx.request_repaint_after(Duration::from_millis(40));
                match start.try_recv() {
                    Ok(Ok(plan)) => *ready = Some(plan),
                    Ok(Err(e)) => {
                        self.toast(format!("Couldn't rehearse: {e}"), true);
                        return;
                    }
                    Err(TryRecvError::Disconnected) if ready.is_none() => return,
                    Err(_) => {}
                }
                let due = since.elapsed().as_secs_f32() >= COUNT;
                ready.filter(|_| due).map(|plan| {
                    let tap = Arc::new(StemTap::new(voices(&self.settings), plan.track, TAP_SECS));
                    self.engine.mixer().set_stem_tap(Some(tap.clone()));
                    Stage::Running(Box::new(Take {
                        began: Instant::now(),
                        plan,
                        tap,
                        scene,
                        spoke: false,
                        played: false,
                        switched: false,
                        looked: None,
                        notes: Notes {
                            fps: self.settings.video.fps,
                            ..Notes::default()
                        },
                    }))
                })
            }
            Stage::Running(take) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                self.note_take(take);
                let broke = !self.engine.status().rehearsal.active;
                let over = take.began.elapsed().as_secs_f32() >= LENGTH;
                (broke || over).then(|| self.wrap_up(take))
            }
            Stage::Wrapping(rx) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                match rx.try_recv() {
                    Ok(Ok(report)) => {
                        let plan = self.rehearsed;
                        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
                        let mixer = self.engine.mixer();
                        let deaf = mixer.device_states().iter().any(|d| {
                            d.kind == ferrous_audio::DeviceKind::Monitor && d.state.open.is_none()
                        });
                        let review =
                            Review::new(report, plan, self.settings.video.fps, ffmpeg, deaf);
                        mixer.set_playback(Some(review.playback.clone()));
                        Some(Stage::Review(Box::new(review)))
                    }
                    Ok(Err(e)) => {
                        self.toast(format!("The rehearsal didn't work out: {e}"), true);
                        let _ = std::fs::remove_file(ferrous_engine::rehearsal_path());
                        return;
                    }
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            Stage::Review(_) => None,
        };
        if let Some(stage) = next {
            r.stage = stage;
            ctx.request_repaint();
        }
        self.rehearse = Some(r);
    }

    /// What is going on right now: who is heard, which scene is up, where the webcam is.
    fn note_take(&mut self, take: &mut Take) {
        let speak = voices(&self.settings);
        for c in self.engine.mixer().channels() {
            if c.tracks() & (1 << take.plan.track) == 0 {
                continue;
            }
            if speak.contains(&c.id) {
                take.spoke |= c.peak() > 0.03;
            } else {
                take.played |= c.peak() > 0.02;
            }
        }
        take.switched |= self.scenes.current != take.scene;
        if take
            .looked
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        take.looked = Some(Instant::now());
        let t = take.began.elapsed().as_secs_f32();
        let cam = self.cam_shown(&take.plan);
        if take.notes.cams.last().is_none_or(|(_, last)| *last != cam) {
            take.notes.cams.push((t, cam));
        }
        let status = self.engine.status();
        let o = &status.rehearsal;
        let missed = status.lagged_frames + o.frames_skipped + o.packets_dropped;
        take.notes.missed.push((t, missed));
    }

    /// Ends the file and has it gone over on a thread of its own.
    fn wrap_up(&mut self, take: &mut Take) -> Stage {
        let mixer = self.engine.mixer();
        mixer.set_stem_tap(None);
        let channels = mixer.channels();
        let peaks = take.tap.peaks();
        let speak = voices(&self.settings);
        let heard: Vec<&Arc<AudioChannel>> = channels
            .iter()
            .filter(|c| peaks.get(&c.id).is_some_and(|p| *p > 0.001))
            .collect();
        let mut notes = std::mem::take(&mut take.notes);
        notes.ran = take.began.elapsed().as_secs_f32();
        notes.others = heard
            .iter()
            .filter(|c| !speak.contains(&c.id))
            .map(|c| (c.id.clone(), c.name.lock().clone()))
            .collect();
        notes.headroom = heard
            .iter()
            .map(|c| 2.0 / c.volume().max(0.01))
            .fold(f32::MAX, f32::min)
            .max(1.0);
        notes.muted = channels
            .iter()
            .any(|c| c.id == "mic" && c.active() && c.muted());
        self.rehearsed = take.plan;
        self.rehearsal_switched = take.switched;
        let done = self.engine.control().stop_rehearsal();
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        let tap = take.tap.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = match done.recv_timeout(Duration::from_secs(75)) {
                Ok(Ok(())) => {
                    notes.stems = tap.take();
                    rehearsal::examine(&ffmpeg, &ferrous_engine::rehearsal_path(), notes)
                }
                Ok(Err(e)) => Err(format!("{e:#}")),
                Err(_) => Err("the file was not finished".into()),
            };
            let _ = tx.send(result);
        });
        Stage::Wrapping(rx)
    }

    /// Turns a channel to `volume`, in the mixer and wherever it is remembered.
    fn turn(&mut self, id: &str, volume: f32) -> Option<f32> {
        let channel = self.engine.mixer().channel(id)?;
        let was = channel.volume();
        channel.set_volume(volume.clamp(0.0, 2.0));
        let volume = channel.volume();
        match id {
            "desktop" => self.settings.audio.desktop_volume = volume,
            "mic" => self.settings.audio.mic_volume = volume,
            "soundboard" => self.settings.soundboard.channel.volume = volume,
            _ => {
                let extra = &mut self.settings.audio.extra_inputs;
                if let Some(e) = extra.iter_mut().find(|e| e.id == id) {
                    e.volume = volume;
                }
            }
        }
        Some(was)
    }

    /// Puts right what can be, and returns how it was.
    fn fix_found(&mut self, findings: &[(Finding, Option<f32>)]) -> Vec<Undo> {
        let mut undo = Vec::new();
        for (f, _) in findings.iter().filter(|(f, _)| f.can_fix()) {
            match f {
                Finding::Drowned { db, others } => {
                    for id in others {
                        let Some(c) = self.engine.mixer().channel(id) else {
                            continue;
                        };
                        let to = c.volume() * 10f32.powf(-db / 20.0);
                        undo.extend(self.turn(id, to).map(|v| Undo::Volume(id.clone(), v)));
                    }
                }
                Finding::Quiet { gain, .. } => {
                    for c in self.engine.mixer().channels() {
                        let to = c.volume() * gain;
                        let was = self.turn(&c.id, to);
                        undo.extend(was.map(|v| Undo::Volume(c.id.clone(), v)));
                    }
                }
                Finding::Silent { .. } => {
                    self.apply_fix(crate::preflight::Fix::Unmute("mic"));
                    self.settings.audio.mic_muted = false;
                    undo.push(Undo::Muted("mic".into()));
                }
                Finding::Dark { cam, gamma } => {
                    if let Some(item) = self.item_mut(cam.item) {
                        undo.push(Undo::Filters(cam.item, item.video_filters.clone()));
                        item.video_filters
                            .push(Filter::new(rehearsal::brighten(*gamma)));
                    }
                }
                Finding::Black | Finding::Stutter { .. } => {}
            }
        }
        undo
    }

    fn undo_fixes(&mut self, undo: Vec<Undo>) {
        // The last first: a channel may have been turned twice.
        for u in undo.into_iter().rev() {
            match u {
                Undo::Volume(id, v) => {
                    self.turn(&id, v);
                }
                Undo::Muted(id) => {
                    if let Some(c) = self.engine.mixer().channel(&id) {
                        c.set_muted(true);
                    }
                    self.settings.audio.mic_muted = true;
                }
                Undo::Filters(id, filters) => {
                    if let Some(item) = self.item_mut(id) {
                        item.video_filters = filters;
                    }
                }
            }
        }
    }

    /// The button that starts it, as tall as `height`.
    pub(super) fn rehearse_button(&mut self, ui: &mut egui::Ui, height: f32) {
        let button = egui::Button::new(icons::entry_in(
            Icon::Play,
            theme::hue::cyan(),
            RichText::new("Rehearse").font(theme::font_display(theme::TYPE_BODY)),
        ))
        .min_size(Vec2::new(0.0, height));
        if ui
            .add(button)
            .on_hover_text("Pretend to be live for 30 seconds, then watch it the way your viewers would. Nothing goes online.")
            .clicked()
        {
            self.start_rehearsal();
        }
    }

    /// Fills the strip under the picture while one runs. False when the strip is free or too short.
    pub(super) fn rehearse_strip(&mut self, ui: &mut egui::Ui, bar: Rect) -> bool {
        if bar.width() < BAR_W {
            return false;
        }
        let drawn = self.rehearse_bar(ui, bar);
        if let Some(r) = self.rehearse.as_mut().filter(|_| drawn) {
            r.in_strip = true;
        }
        drawn
    }

    fn rehearse_bar(&mut self, ui: &mut egui::Ui, bar: Rect) -> bool {
        let prefs = Prefs::from_settings(&self.settings);
        let scenes = self.scenes.scenes.len();
        let Some(r) = self.rehearse.as_mut() else {
            return false;
        };
        let take = match &r.stage {
            Stage::Running(t) => Some(&**t),
            Stage::Wrapping(_) => None,
            _ => return false,
        };
        let back = bar.shrink2(Vec2::new(4.0, 1.0));
        let p = ui.painter();
        p.rect_filled(back, theme::radius_card(), theme::card_fill());
        p.rect_stroke(
            back,
            theme::radius_card(),
            Stroke::new(1.0, theme::accent().gamma_multiply(0.45)),
            StrokeKind::Inside,
        );
        let mut slot = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(back.shrink2(Vec2::new(6.0, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if bar_ui(&mut slot, &mut r.eric, prefs, take, scenes) {
            if let Some(mut r) = self.rehearse.take() {
                if let Stage::Running(take) = &mut r.stage {
                    r.stage = self.wrap_up(take);
                }
                self.rehearse = Some(r);
            }
        }
        true
    }

    /// Over the picture: the countdown, and that this is not live.
    pub(super) fn rehearse_overlay(&self, ui: &egui::Ui, rect: Rect, vert: bool) {
        let Some(r) = &self.rehearse else { return };
        let p = ui.painter_at(rect.expand(4.0));
        let radius = (theme::radius() - 4.0).max(2.0);
        match &r.stage {
            Stage::Counting { since, .. } => {
                if vert != self.settings.output.primary_is_vertical() {
                    return;
                }
                p.rect_filled(rect, radius, Color32::from_black_alpha(150));
                let left = (COUNT - since.elapsed().as_secs_f32()).ceil().max(1.0);
                let big = (rect.height() * 0.32).clamp(40.0, 130.0);
                p.text(
                    rect.center() - Vec2::new(0.0, 14.0),
                    Align2::CENTER_CENTER,
                    format!("{left}"),
                    theme::font_display(big),
                    Color32::WHITE,
                );
                for (i, line) in ["Pretend you're live.", "Only you can see this."]
                    .into_iter()
                    .enumerate()
                {
                    p.text(
                        rect.center() + Vec2::new(0.0, big * 0.5 + 12.0 + i as f32 * 24.0),
                        Align2::CENTER_CENTER,
                        line,
                        theme::font_display(theme::TYPE_DIALOG),
                        Color32::WHITE,
                    );
                }
            }
            Stage::Running(t) if t.plan.vertical == vert => {
                p.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(3.0, theme::accent()),
                    StrokeKind::Outside,
                );
                let words = p.layout_no_wrap(
                    "Rehearsing, not live".into(),
                    theme::font_display(theme::TYPE_BODY),
                    theme::on_accent(),
                );
                let at = Rect::from_min_size(
                    rect.min + Vec2::splat(theme::SPACE_M),
                    words.size() + Vec2::new(24.0, 12.0),
                );
                p.rect_filled(at, theme::radius_sm(), theme::accent());
                p.galley(at.min + Vec2::new(12.0, 6.0), words, theme::on_accent());
            }
            _ => {}
        }
    }

    /// The window to watch it in, and the bar when no strip had room for it.
    pub(super) fn rehearse_windows(&mut self, ctx: &egui::Context) {
        let Some(r) = self.rehearse.as_mut() else {
            return;
        };
        let in_strip = std::mem::take(&mut r.in_strip);
        if !matches!(r.stage, Stage::Review(_)) {
            if !in_strip && matches!(r.stage, Stage::Running(_) | Stage::Wrapping(_)) {
                let screen = ctx.content_rect();
                let size = Vec2::new((screen.width() - 32.0).min(900.0), 48.0);
                let at = egui::pos2(
                    screen.center().x - size.x / 2.0,
                    screen.bottom() - theme::status_bar_height() - size.y - 12.0,
                );
                egui::Area::new(egui::Id::new("rehearsal_bar"))
                    .fixed_pos(at)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
                        self.rehearse_bar(ui, bar);
                    });
            }
            return;
        }
        let Some(mut r) = self.rehearse.take() else {
            return;
        };
        let prefs = Prefs::from_settings(&self.settings);
        let switched = self.rehearsal_switched;
        let mut ask = None;
        if let Stage::Review(review) = &mut r.stage {
            review.step(ctx);
            // As wide as there is room, and as tall as the picture then needs.
            let screen = ctx.content_rect().size() - Vec2::splat(24.0);
            let w = screen.x.min(1240.0);
            let inner = w - 40.0;
            let picture = (inner - (inner * 0.3).clamp(250.0, 340.0) - 24.0) * 9.0 / 16.0;
            let h = 40.0 + 76.0 + theme::SPACE_M + picture + 44.0;
            ask = sheet::modal(ctx, "rehearsal", Vec2::new(w, h.max(520.0)), |ui| {
                review_ui(ui, review, &mut r.eric, prefs, switched)
            });
            match ask {
                Some(Ask::Fix) => {
                    review.undo = Some(self.fix_found(&review.report.findings));
                    review.side(true);
                    let at = review.report.findings.iter().find_map(|f| f.1);
                    review.wanted = true;
                    review.go(at.unwrap_or(0.0));
                }
                Some(Ask::Undo) => {
                    if let Some(undo) = review.undo.take() {
                        self.undo_fixes(undo);
                    }
                    review.side(false);
                }
                _ => {}
            }
        }
        self.rehearse = Some(r);
        match ask {
            Some(Ask::Close) => self.end_rehearsal(),
            Some(Ask::Again) => self.start_rehearsal(),
            Some(Ask::GoLive) => {
                self.end_rehearsal();
                self.request_start(crate::preflight::Kind::Stream);
            }
            Some(Ask::Settings(page)) => {
                self.end_rehearsal();
                self.settings_win
                    .open_at(&self.settings, &self.scenes, page);
            }
            _ => {}
        }
    }
}

fn clear_away(done: StopCompletion) {
    let _ = done.recv();
    let _ = std::fs::remove_file(ferrous_engine::rehearsal_path());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rehearsal::Look;

    fn dark() -> Finding {
        Finding::Dark {
            cam: Cam {
                item: 1,
                name: "Webcam".into(),
                at: [0.7, 0.6, 1.0, 1.0],
            },
            gamma: 0.8,
        }
    }

    fn drowned() -> Finding {
        Finding::Drowned {
            db: 8.0,
            others: vec!["desktop".into()],
        }
    }

    fn review(findings: Vec<(Finding, Option<f32>)>) -> Review {
        let report = Report {
            path: PathBuf::from("/nowhere/rehearsal.mkv"),
            seconds: 30.0,
            lead: 0.0,
            findings,
            before: Vec::new(),
            after: Vec::new(),
            look: Look::default(),
        };
        let plan = RehearsalPlan {
            vertical: false,
            canvas: (1920, 1080),
            size: (1920, 1080),
            track: 0,
        };
        let mut r = Review::new(report, plan, 60, PathBuf::from("/nowhere/ffmpeg"), false);
        r.wanted = false;
        r
    }

    /// Draws the window at `size`, clicks at `click`, and returns what was asked and every word with
    /// its place.
    fn run(
        r: &mut Review,
        size: Vec2,
        events: Vec<egui::Event>,
    ) -> (Option<Ask>, Vec<(String, Rect)>) {
        let ctx = egui::Context::default();
        let mut eric = Eric::new(1);
        let prefs = Prefs::from_settings(&Settings::default());
        let mut ask = None;
        let mut words = Vec::new();
        for events in [vec![], events] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ask = ask.or(review_ui(ui, r, &mut eric, prefs, true));
            });
            out.textures_delta.clear();
            words.clear();
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    words.push((t.galley.text().to_string(), t.visual_bounding_rect()));
                }
            }
        }
        (ask, words)
    }

    fn says(words: &[(String, Rect)], text: &str) -> bool {
        words.iter().any(|(w, _)| w.contains(text))
    }

    #[test]
    fn it_offers_to_fix_what_it_can_and_otherwise_to_go_live() {
        let size = Vec2::new(1200.0, 680.0);
        let mut r = review(vec![(drowned(), Some(9.0)), (dark(), Some(21.0))]);
        let (_, words) = run(&mut r, size, vec![]);
        for text in [
            "Two quick things",
            "Fix both for me",
            "Hear it at 0:09",
            "See it at 0:21",
            "Everything else is good",
            "Go Live anyway",
        ] {
            assert!(says(&words, text), "{text}: {words:?}");
        }
        r.undo = Some(Vec::new());
        let (_, words) = run(&mut r, size, vec![]);
        for text in [
            "Much better",
            "Before",
            "After",
            "Go Live",
            "Undo the fixes",
        ] {
            assert!(says(&words, text), "{text}: {words:?}");
        }
        let (_, words) = run(&mut review(vec![]), size, vec![]);
        assert!(says(&words, "All good") && says(&words, "Go Live"));
        assert!(!says(&words, "anyway") && !says(&words, "Fix"));
        // Nothing a click can do: no promise to fix it.
        let mut r = review(vec![(Finding::Stutter { missed: 90 }, None)]);
        let (_, words) = run(&mut r, size, vec![]);
        assert!(says(&words, "90 pictures") && says(&words, "Open Stream settings"));
        assert!(!says(&words, "Fix"));
    }

    /// Nothing leaves the window, down to the smallest one the app allows.
    #[test]
    fn it_fits() {
        for size in [Vec2::new(1200.0, 680.0), Vec2::new(860.0, 480.0)] {
            let found = vec![
                (drowned(), Some(9.0)),
                (
                    Finding::Quiet {
                        gain: 1.5,
                        short: 9.0,
                    },
                    None,
                ),
                (dark(), Some(21.0)),
                (Finding::Stutter { missed: 90 }, Some(3.0)),
            ];
            let mut r = review(found);
            let (_, words) = run(&mut r, size, vec![]);
            for button in ["Fix them all for me", "Rehearse again", "Go Live anyway"] {
                let at = words.iter().find(|w| w.0 == button).expect(button).1;
                let all = Rect::from_min_size(Pos2::ZERO, size);
                assert!(all.contains_rect(at), "{button} at {at:?} in {size:?}");
            }
        }
    }

    #[test]
    fn escape_closes_and_space_plays() {
        let key = |key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        let size = Vec2::new(1200.0, 680.0);
        let mut r = review(vec![]);
        assert_eq!(
            run(&mut r, size, key(egui::Key::Escape)).0,
            Some(Ask::Close)
        );
        assert!(!r.playing());
        run(&mut r, size, key(egui::Key::Space));
        assert!(r.playing());
    }

    #[test]
    fn the_prompts_follow_what_was_done() {
        assert!(prompt(false, true, true, 3).contains("Say hi"));
        assert!(prompt(true, false, false, 3).contains("play"));
        assert!(prompt(true, true, false, 3).contains("scene"));
        assert!(prompt(true, true, false, 1).contains("Lovely"), "only one");
        assert!(prompt(true, true, true, 3).contains("Lovely"));
    }

    #[test]
    fn the_picture_is_decoded_no_larger_than_it_is() {
        assert_eq!(reel_size((1920, 1080)), (960, 540));
        assert_eq!(reel_size((1080, 1920)), (406, 720));
        assert_eq!(reel_size((320, 180)), (320, 180));
    }
}
