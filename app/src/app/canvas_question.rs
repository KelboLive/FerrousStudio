//! "Which picture do you want to record?"
//!
//! Somebody who closed the wide preview looks at the tall picture, while the output switch may still
//! say Landscape: Record then saves a picture that is nowhere on screen. Starting from a button asks
//! first, with both pictures live. A hotkey never asks (it may be pressed from inside a game): it
//! starts what the switch says and a toast names it.

use super::*;
use crate::preflight::Kind;
use crate::{kit, sheet};
use ferrous_core::Canvas;

/// The question while it is open.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct CanvasQuestion {
    pub kind: Kind,
    pub pick: OutputMode,
}

/// What was done in the dialog this frame.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Answer {
    None,
    Cancel,
    Go,
}

/// The choices in the order they are shown, which is also the order of the arrow keys.
const CHOICES: [OutputMode; 3] = [
    OutputMode::Vertical,
    OutputMode::Landscape,
    OutputMode::Both,
];

/// Whether `kind` would send out a picture that is nowhere on screen. `only_tall` says the vertical
/// picture is the only one shown.
///
/// Streaming to a vertical destination sends the tall picture too, so watching that one is no mistake.
pub(super) fn starts_unseen(settings: &Settings, kind: Kind, only_tall: bool) -> bool {
    let tall_goes_out = kind == Kind::Stream
        && settings
            .destinations
            .iter()
            .any(|d| d.enabled && d.canvas == Canvas::Vertical);
    only_tall
        && settings.video.vertical.is_some()
        && settings.output == OutputMode::Landscape
        && !tall_goes_out
}

/// One of the two pictures: what shows it now, and the size it goes out in.
#[derive(Clone, Copy)]
pub(super) struct Picture {
    pub texture: Option<egui::TextureId>,
    pub size: (u32, u32),
}

/// Everything the dialog draws from, so that it can be drawn without an engine.
pub(super) struct View {
    pub kind: Kind,
    pub tall: Picture,
    pub wide: Picture,
}

/// Where a picture of `size` sits in `area`, as large as it fits.
fn fitted(area: Rect, (w, h): (u32, u32)) -> Rect {
    let size = Vec2::new(w.max(1) as f32, h.max(1) as f32);
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

fn button_text(kind: Kind, pick: OutputMode) -> &'static str {
    match (kind, pick) {
        (Kind::Record, OutputMode::Vertical) => "Record vertical",
        (Kind::Record, OutputMode::Landscape) => "Record landscape",
        (Kind::Record, OutputMode::Both) => "Record both",
        (Kind::Stream, OutputMode::Vertical) => "Go live in vertical",
        (Kind::Stream, OutputMode::Landscape) => "Go live in landscape",
        (Kind::Stream, OutputMode::Both) => "Go live with both",
    }
}

fn foot_text(kind: Kind, pick: OutputMode) -> &'static str {
    match (pick, kind) {
        (OutputMode::Landscape, _) => "You won't be asked again until you restart.",
        (_, Kind::Stream) => "You can't change this while you're live.",
        (_, Kind::Record) => "This also moves the switch.",
    }
}

/// The back of a choice, lit when it is picked or pointed at.
fn back(ui: &egui::Ui, r: Rect, resp: &egui::Response, on: bool) {
    let radius = theme::radius_card();
    // The fill and the edge fade over together, so a new pick slides in instead of jumping.
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("on"), on, theme::fade_time());
    let rest = theme::card_fill().lerp_to_gamma(theme::hover_fill(), kit::lit(ui, resp));
    let p = ui.painter();
    p.rect_filled(r, radius, rest.lerp_to_gamma(theme::selected_fill(), t));
    let edge = theme::border().lerp_to_gamma(theme::accent(), t);
    p.rect_stroke(
        r,
        radius,
        Stroke::new(1.0 + t, edge),
        egui::StrokeKind::Inside,
    );
    if resp.has_focus() {
        p.rect_stroke(
            r.expand(2.0),
            radius + 2.0,
            theme::focus_ring(),
            egui::StrokeKind::Outside,
        );
    }
}

fn announced(resp: &egui::Response, name: &str, on: bool) {
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name.to_owned())
    });
}

/// A picture to pick, live, with its name, size and a word on whether it is on screen. Also returns
/// where the picture was drawn.
fn card(
    ui: &mut egui::Ui,
    size: Vec2,
    name: &str,
    picture: Picture,
    (note, note_ink): (&str, Color32),
    on: bool,
) -> (egui::Response, Rect) {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    back(ui, r, &resp, on);
    let pad = theme::SPACE_M;
    let p = ui.painter();
    let area = Rect::from_min_max(
        r.min + Vec2::splat(pad),
        egui::pos2(r.right() - pad, r.bottom() - 62.0),
    );
    p.rect_filled(area, theme::radius_sm(), Color32::BLACK);
    let at = fitted(area.shrink(8.0), picture.size);
    match picture.texture {
        Some(id) => {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            p.add(egui::epaint::RectShape::filled(at, 5.0, Color32::WHITE).with_texture(id, uv));
        }
        // Its first picture is a frame or two away.
        None => {
            p.rect_filled(at, 5.0, theme::surface());
        }
    }
    if on {
        let c = Rect::from_center_size(
            egui::pos2(area.right() - 18.0, area.top() + 18.0),
            Vec2::splat(22.0),
        );
        p.circle_filled(c.center(), 11.0, theme::accent());
        icons::paint(p, c.shrink(5.0), Icon::Tick, theme::on_accent());
    }
    let (w, h) = picture.size;
    let detail = p.layout_no_wrap(
        format!("{w} \u{d7} {h}"),
        theme::font_ui(theme::TYPE_SECONDARY),
        theme::muted(),
    );
    let line = r.bottom() - 41.0;
    let room = area.width() - detail.size().x - theme::SPACE_S;
    let detail_at = egui::pos2(area.right() - detail.size().x, line - detail.size().y / 2.0);
    kit::one_line(
        p,
        egui::pos2(area.left(), line),
        name,
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        room,
    );
    p.galley(detail_at, detail, theme::muted());
    kit::one_line(
        p,
        egui::pos2(area.left(), r.bottom() - 20.0),
        note,
        theme::font_ui(theme::TYPE_BODY),
        note_ink,
        area.width(),
    );
    announced(&resp, name, on);
    (resp.on_hover_cursor(egui::CursorIcon::PointingHand), at)
}

/// The row for both pictures at once.
fn both_row(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::click());
    back(ui, r, &resp, on);
    let p = ui.painter();
    let ink = if on { theme::accent() } else { theme::muted() };
    let (x, y) = (r.left() + 16.0, r.center().y);
    for shape in [
        Rect::from_center_size(egui::pos2(x + 14.0, y), Vec2::new(28.0, 17.0)),
        Rect::from_center_size(egui::pos2(x + 38.0, y), Vec2::new(11.0, 24.0)),
    ] {
        p.rect_stroke(shape, 2.5, Stroke::new(1.8, ink), egui::StrokeKind::Inside);
    }
    let left = x + 58.0;
    let room = r.right() - left - theme::SPACE_M;
    kit::one_line(
        p,
        egui::pos2(left, y - 11.0),
        "Both",
        theme::font_display(theme::TYPE_TITLE),
        theme::text(),
        room,
    );
    kit::one_line(
        p,
        egui::pos2(left, y + 11.0),
        text,
        theme::font_ui(theme::TYPE_BODY),
        theme::muted(),
        room,
    );
    announced(&resp, "Both", on);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The dialog's body. Returns the answer and where the tall and the wide picture were drawn.
pub(super) fn question_ui(
    ui: &mut egui::Ui,
    view: &View,
    pick: &mut OutputMode,
) -> (Answer, [Rect; 2]) {
    let record = view.kind == Kind::Record;
    let mut answer = Answer::None;
    // Enter starts, Escape goes back, the arrows move the pick. Enter on a button that was reached
    // with Tab belongs to that button.
    let on_button = ui.memory(|m| m.focused().is_some());
    let step = ui.input_mut(|i| {
        let mut hit = |key| i.consume_key(egui::Modifiers::NONE, key);
        if hit(egui::Key::Escape) {
            answer = Answer::Cancel;
        } else if !on_button && hit(egui::Key::Enter) {
            answer = Answer::Go;
        }
        let forward = hit(egui::Key::ArrowRight) | hit(egui::Key::ArrowDown);
        let back = hit(egui::Key::ArrowLeft) | hit(egui::Key::ArrowUp);
        usize::from(forward) + (CHOICES.len() - 1) * usize::from(back)
    });
    let now = CHOICES.iter().position(|c| c == pick).unwrap_or(0);
    *pick = CHOICES[(now + step) % CHOICES.len()];

    ui.spacing_mut().item_spacing = Vec2::splat(theme::SPACE_M);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
        ui.label(
            RichText::new(if record {
                "Which picture do you want to record?"
            } else {
                "Which picture do you want to stream?"
            })
            .font(theme::font_display(theme::TYPE_FIGURE))
            .color(theme::text()),
        );
        let mut line = egui::text::LayoutJob::default();
        for (text, strong) in [
            ("You're looking at the ", false),
            ("vertical", true),
            (" picture, but the switch above it is on ", false),
            ("Landscape", true),
            (".", false),
        ] {
            let (font, ink) = if strong {
                (theme::font_display(theme::TYPE_BODY), theme::text())
            } else {
                (theme::font_ui(theme::TYPE_BODY), theme::muted())
            };
            line.append(text, 0.0, egui::TextFormat::simple(font, ink));
        }
        ui.label(line);
    });

    // A double click is pick and go in one.
    let mut choose = |resp: &egui::Response, mode: OutputMode, answer: &mut Answer| {
        if resp.clicked() {
            *pick = mode;
        }
        if resp.double_clicked() {
            *answer = Answer::Go;
        }
    };
    let chosen = CHOICES[(now + step) % CHOICES.len()];
    let drawn = ui
        .horizontal(|ui| {
            let width = (ui.available_width() - theme::SPACE_M) / 2.0;
            let size = Vec2::new(width, 272.0);
            let (resp, tall) = card(
                ui,
                size,
                "Vertical",
                view.tall,
                ("What you see right now", theme::ok()),
                chosen == OutputMode::Vertical,
            );
            choose(&resp, OutputMode::Vertical, &mut answer);
            let (resp, wide) = card(
                ui,
                size,
                "Landscape",
                view.wide,
                ("Not on your screen", theme::muted()),
                chosen == OutputMode::Landscape,
            );
            choose(&resp, OutputMode::Landscape, &mut answer);
            [tall, wide]
        })
        .inner;
    let text = if record {
        "Two files, one of each. Uses more of the graphics card."
    } else {
        "Landscape to your main stream, vertical to your vertical destinations."
    };
    let resp = both_row(ui, text, chosen == OutputMode::Both);
    choose(&resp, OutputMode::Both, &mut answer);

    let chosen = *pick;
    let row = Vec2::new(ui.available_width(), theme::CTA_HEIGHT);
    ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        if sheet::act(ui, button_text(view.kind, chosen), true, true) {
            answer = Answer::Go;
        }
        if sheet::act(ui, "Cancel", false, true) {
            answer = Answer::Cancel;
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            kit::note(ui, foot_text(view.kind, chosen));
        });
    });
    (answer, drawn)
}

impl FerrousApp {
    /// The vertical picture is the only one on screen: in its own dock, or in the Preview's.
    fn only_tall_shown(&self) -> bool {
        self.settings.ui.preview_enabled
            && !self.studio_mode
            && match self.canvases_open {
                (false, tall) => tall,
                (true, false) => self.preview_shows_vertical(),
                (true, true) => false,
            }
    }

    /// Whether to ask which picture is meant before starting. Not after Landscape was the answer.
    pub(super) fn start_needs_answer(&self, kind: Kind) -> bool {
        !self.landscape_meant && starts_unseen(&self.settings, kind, self.only_tall_shown())
    }

    pub(super) fn ask_canvas(&mut self, kind: Kind) {
        self.canvas_question = Some(CanvasQuestion {
            kind,
            pick: OutputMode::Vertical,
        });
    }

    /// A start nobody was asked about (a hotkey) says which picture goes out.
    pub(super) fn name_unseen_canvas(&mut self, kind: Kind) {
        if self.start_needs_answer(kind) {
            let what = if kind == Kind::Record {
                "Recording"
            } else {
                "Streaming"
            };
            self.toast(
                format!("{what} the landscape picture. Your preview shows the vertical one."),
                false,
            );
        }
    }

    pub(super) fn canvas_question_window(&mut self, ctx: &egui::Context) {
        let Some(mut question) = self.canvas_question else {
            return;
        };
        let video = &self.settings.video;
        let (Some(tall), kind) = (video.vertical, question.kind) else {
            self.canvas_question = None;
            return;
        };
        let out = (video.output_width, video.output_height);
        let view = View {
            kind,
            tall: Picture {
                texture: self
                    .window_vertical
                    .map(|(_, id)| id)
                    .or_else(|| self.vertical_tex.as_ref().map(|t| t.id())),
                size: tall,
            },
            wide: Picture {
                texture: self.program_texture(),
                size: if kind == Kind::Record {
                    self.settings.record.output_size.unwrap_or(out)
                } else {
                    out
                },
            },
        };
        let answer = sheet::modal(ctx, "canvas_question", Vec2::new(660.0, 502.0), |ui| {
            let (answer, [tall, wide]) = question_ui(ui, &view, &mut question.pick);
            // Both pictures run while they are looked at, each at the size it has here.
            self.note_preview_drawn(ui, tall, true);
            self.note_preview_drawn(ui, wide, false);
            answer
        });
        self.canvas_question = Some(question);
        match answer {
            Answer::None => {}
            Answer::Cancel => self.canvas_question = None,
            Answer::Go => {
                self.canvas_question = None;
                if question.pick == OutputMode::Landscape {
                    self.landscape_meant = true;
                } else {
                    self.set_output_mode(question.pick);
                    if self.settings.output != question.pick {
                        return; // it said why
                    }
                }
                self.request_start(question.kind);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::StreamDestination;

    fn settings(output: OutputMode) -> Settings {
        let mut s = Settings::default();
        s.video.vertical = Some((1080, 1920));
        s.output = output;
        s
    }

    #[test]
    fn it_asks_only_when_the_picture_going_out_is_not_on_screen() {
        let landscape = settings(OutputMode::Landscape);
        for kind in [Kind::Record, Kind::Stream] {
            assert!(starts_unseen(&landscape, kind, true));
            assert!(!starts_unseen(&landscape, kind, false), "it is on screen");
            for mode in [OutputMode::Vertical, OutputMode::Both] {
                assert!(!starts_unseen(&settings(mode), kind, true));
            }
            assert!(!starts_unseen(&Settings::default(), kind, true));
        }
    }

    #[test]
    fn a_stream_that_also_sends_the_tall_picture_does_not_ask() {
        let mut s = settings(OutputMode::Landscape);
        let mut tiktok = StreamDestination::tiktok("libx264");
        tiktok.enabled = true;
        s.destinations.push(tiktok);
        assert!(!starts_unseen(&s, Kind::Stream, true));
        assert!(
            starts_unseen(&s, Kind::Record, true),
            "the file is still wide"
        );
        s.destinations[0].enabled = false;
        assert!(starts_unseen(&s, Kind::Stream, true));
    }

    fn view() -> View {
        View {
            kind: Kind::Record,
            tall: Picture {
                texture: None,
                size: (1080, 1920),
            },
            wide: Picture {
                texture: None,
                size: (1920, 1080),
            },
        }
    }

    fn run(
        ctx: &egui::Context,
        pick: &mut OutputMode,
        events: Vec<egui::Event>,
    ) -> (Answer, [Rect; 2]) {
        let mut got = None;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 502.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| got = Some(question_ui(ui, &view(), pick)));
        out.textures_delta.clear(); // no renderer in a test
        got.expect("drawn")
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn the_keys_pick_start_and_go_back() {
        let ctx = egui::Context::default();
        let mut pick = OutputMode::Vertical;
        assert_eq!(run(&ctx, &mut pick, vec![]).0, Answer::None);
        for want in [
            OutputMode::Landscape,
            OutputMode::Both,
            OutputMode::Vertical,
        ] {
            assert_eq!(
                run(&ctx, &mut pick, key(egui::Key::ArrowRight)).0,
                Answer::None
            );
            assert_eq!(pick, want);
        }
        run(&ctx, &mut pick, key(egui::Key::ArrowLeft));
        assert_eq!(pick, OutputMode::Both);
        assert_eq!(run(&ctx, &mut pick, key(egui::Key::Enter)).0, Answer::Go);
        assert_eq!(
            run(&ctx, &mut pick, key(egui::Key::Escape)).0,
            Answer::Cancel
        );
    }

    /// Both pictures are drawn in their own shape and inside the dialog.
    #[test]
    fn the_pictures_keep_their_shape() {
        let ctx = egui::Context::default();
        let (_, [tall, wide]) = run(&ctx, &mut OutputMode::Vertical.clone(), vec![]);
        assert!((tall.aspect_ratio() - 9.0 / 16.0).abs() < 0.01);
        assert!((wide.aspect_ratio() - 16.0 / 9.0).abs() < 0.01);
        assert!(tall.right() < wide.left(), "side by side");
        assert!(wide.right() < 660.0 && tall.bottom() < 502.0);
    }
}
