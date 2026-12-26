use eframe::egui::{self, Color32, CornerRadius, Vec2};

use crate::icons::{self, Icon};
use crate::theme;

pub fn fmt_duration(d: std::time::Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// A card's title; omitted inside a dock, whose tab already names it.
pub fn dock_title(ui: &mut egui::Ui, text: &str) {
    if !theme::is_in_dock() {
        section_title(ui, text);
    }
}

/// A dock's bottom toolbar: a hairline, then one row of equal icon buttons that
/// shrink together as the dock narrows (instead of wrapping onto a second line).
pub struct Toolbar {
    size: Vec2,
}

/// The space a dock must reserve for its toolbar: the row gap above it, one
/// compact control row, and a little air under it.
pub const TOOLBAR_HEIGHT: f32 = theme::ROW_GAP + theme::CONTROL_HEIGHT_COMPACT + theme::SPACE_XS;

pub fn toolbar(ui: &mut egui::Ui, count: usize, add: impl FnOnce(&mut egui::Ui, &Toolbar)) {
    let line = ui.available_rect_before_wrap();
    ui.painter().hline(
        line.x_range(),
        line.top(),
        egui::Stroke::new(1.0, theme::line_soft()),
    );
    ui.add_space(theme::row_gap());
    let gap = theme::SPACE_XS;
    let w = ((ui.available_width() - gap * (count.max(1) as f32 - 1.0)) / count.max(1) as f32)
        .clamp(
            theme::CONTROL_HEIGHT_COMPACT,
            theme::CONTROL_HEIGHT + theme::ROW_GAP,
        );
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        add(
            ui,
            &Toolbar {
                size: Vec2::new(w, theme::control_height_compact()),
            },
        );
    });
}

/// The same buttons in a dock's header, at the right of `bar`, leaving `inset` for the header's own
/// grip. Check [`header_fits`] first.
pub fn header_toolbar(
    ui: &mut egui::Ui,
    bar: egui::Rect,
    inset: f32,
    count: usize,
    add: impl FnOnce(&mut egui::Ui, &Toolbar),
) {
    let size = Vec2::splat(theme::CONTROL_HEIGHT_COMPACT);
    let gap = 2.0;
    let w = count as f32 * size.x + count.saturating_sub(1) as f32 * gap;
    let rect = egui::Rect::from_min_size(
        egui::pos2(bar.right() - inset - w, bar.center().y - size.y / 2.0),
        Vec2::new(w, size.y),
    );
    let mut slot = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("header_tools")
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    slot.set_clip_rect(bar);
    slot.spacing_mut().item_spacing.x = gap;
    add(&mut slot, &Toolbar { size });
}

/// Whether a dock's header has room for `count` buttons beside a title `title_w` wide.
pub fn header_fits(bar: egui::Rect, title_w: f32, inset: f32, count: usize) -> bool {
    let w = count as f32 * (theme::CONTROL_HEIGHT_COMPACT + 2.0);
    bar.width() >= title_w + w + inset + theme::SPACE_M * 2.0
}

/// What a [`Toolbar`] slot draws. A widget so `add_enabled` can suppress clicks.
struct Tool<'a> {
    size: Vec2,
    icon: Option<Icon>,
    glyph: Option<&'a str>,
    /// The slot's name: its hover text, and its accessible name in the tree.
    label: &'a str,
}

impl egui::Widget for Tool<'_> {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(self.size, egui::Sense::click());
        let enabled = ui.is_enabled();
        let radius = CornerRadius::same(theme::radius_control() as u8);
        if self.icon.is_none() && enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
            let fill = if resp.is_pointer_button_down_on() {
                theme::pressed_fill()
            } else {
                theme::hover_fill()
            };
            ui.painter().rect_filled(rect, radius, fill);
        }
        let color = if enabled {
            theme::text()
        } else {
            theme::disabled(theme::muted())
        };
        if let Some(icon) = self.icon {
            // On a tile in its own colour, as the rows above it are; without one while it can't be
            // used.
            let side = rect.width().min(rect.height()).min(26.0);
            let tile = egui::Rect::from_center_size(rect.center(), Vec2::splat(side));
            let hue = icons::hue_of(icon);
            if enabled {
                if resp.hovered() {
                    let lit = if resp.is_pointer_button_down_on() {
                        0.10
                    } else {
                        0.18
                    };
                    ui.painter().rect_filled(tile, 8.0, hue.gamma_multiply(lit));
                }
                icons::wash_tile(ui.painter(), tile, icon, hue);
            } else {
                icons::paint(ui.painter(), tile.shrink(5.0), icon, color);
            }
        } else if let Some(glyph) = self.glyph {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                glyph,
                theme::font_ui(theme::TYPE_TITLE),
                color,
            );
        }
        if resp.has_focus() {
            ui.painter()
                .rect_stroke(rect, radius, focus_stroke(), egui::StrokeKind::Inside);
        }
        // A hand-painted button is invisible to the accessibility tree unless it says what it is:
        // the slot's tip is also its name, and a disabled slot reports itself as disabled.
        let label = self.label;
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        if enabled && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        resp
    }
}

impl Toolbar {
    /// A vector icon button. Preferred for new call sites.
    pub fn icon(&self, ui: &mut egui::Ui, icon: Icon, tip: &str, enabled: bool) -> egui::Response {
        ui.add_enabled(
            enabled,
            Tool {
                size: self.size,
                icon: Some(icon),
                glyph: None,
                label: tip,
            },
        )
        .on_hover_text(tip)
        .on_disabled_hover_text(tip)
    }
}

pub fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(theme::SPACE_XS);
    theme::label(ui, text);
    ui.add_space(theme::SPACE_XS);
}

/// The outline for a keyboard-focused widget, from the language's one definition (2 pt accent at
/// 60 %, 3 pt in high contrast). egui paints built-in widgets with the "active" visuals when they
/// have focus; hand-painted ones draw this stroke themselves.
pub fn focus_stroke() -> egui::Stroke {
    theme::focus_ring()
}

/// How a big action button is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
// Primary is the only tone the chrome still uses; the other two are the framed
// fallback for call sites that have not moved to the shell's secondary action.
#[allow(dead_code)]
pub enum Tone {
    /// Start Streaming / Transition: accent filled, red while live.
    Primary,
    /// Start Recording: surface with a red dot; the outline turns red while recording.
    Record,
    /// Save Replay, virtual camera, Studio Mode.
    Ghost,
}

/// A label that fits `room`: **body** when the whole label fits, else a point smaller, else **micro**,
/// and micro with a trailing `…` when none does.
///
/// The sizes are integers. The button used to shrink the font continuously
/// (`font * room / width`), so a splitter drag re-rasterised the glyphs at a new *fractional* size
/// on every frame and the label visibly squashed; and it could still overrun at the 11 pt floor.
/// Discrete sizes never look like rubber, and the ellipsis is the only way the text can be cut.
pub(crate) fn fitted_label(
    painter: &egui::Painter,
    text: &str,
    room: f32,
    colour: Color32,
) -> std::sync::Arc<egui::Galley> {
    fitted_label_as(painter, text, (text, room), room, colour)
}

/// [`fitted_label`] for one of a column of labels: the `widest` one, in the room a plain row has,
/// decides the size for all of them, so a narrow dock never shows two sizes side by side.
pub(crate) fn fitted_label_as(
    painter: &egui::Painter,
    text: &str,
    widest: (&str, f32),
    room: f32,
    colour: Color32,
) -> std::sync::Arc<egui::Galley> {
    let at =
        |s: &str, size: f32| painter.layout_no_wrap(s.to_owned(), theme::font_ui(size), colour);
    for size in [theme::TYPE_BODY, 13.0] {
        let line = at(text, size);
        if line.size().x <= room && at(widest.0, size).size().x <= widest.1 {
            return line;
        }
    }
    let micro = at(text, theme::TYPE_MICRO);
    if micro.size().x <= room {
        return micro;
    }
    let ellipsis = at("…", theme::TYPE_MICRO).size().x;
    let mut end = 0;
    for (i, ch) in text.char_indices() {
        let next = i + ch.len_utf8();
        if at(&text[..next], theme::TYPE_MICRO).size().x + ellipsis > room {
            break;
        }
        end = next;
    }
    at(&format!("{}…", text[..end].trim_end()), theme::TYPE_MICRO)
}

/// The full action button: an optional icon (or record dot), the label, a short value at the right
/// end (a running time), and hover, pressed and keyboard-focus states. It keeps the same gutter as
/// the shell's secondary actions, so it lines up over a column of them.
pub fn action_button_with(
    ui: &mut egui::Ui,
    icon: Option<Icon>,
    label: &str,
    trail: &str,
    tone: Tone,
    active: bool,
    height: f32,
) -> egui::Response {
    let size = Vec2::new(ui.available_width(), height);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let radius = CornerRadius::same(theme::radius_control() as u8);
    let down = resp.is_pointer_button_down_on();
    let hover = resp.hovered();
    let p = ui.painter();

    // The language's two fill states: hover lifts 6 % toward white, pressed is 2 % darker than
    // that. No fifth value per tone.
    let lift = |c: Color32| {
        if down {
            c.gamma_multiply(0.98)
        } else if hover {
            c.lerp_to_gamma(Color32::WHITE, 0.06)
        } else {
            c
        }
    };
    let (ink, dot) = match tone {
        Tone::Primary if active => {
            p.rect_filled(rect, radius, lift(theme::live()));
            (theme::on(theme::live()), None)
        }
        Tone::Primary => {
            // Solid accent: the one filled control, so it always means "the main action". The
            // shell's one shadow lifts it, and is dropped in high contrast where a soft halo only
            // muddies the edge.
            let mut shadow = theme::shadow();
            if theme::high_contrast() {
                shadow.color = Color32::TRANSPARENT;
            }
            p.add(shadow.as_shape(rect, radius));
            p.rect_filled(rect, radius, lift(theme::accent()));
            (theme::on_accent(), None)
        }
        Tone::Record => {
            p.rect_filled(rect, radius, lift(theme::control_fill()));
            (theme::text(), Some(theme::rec()))
        }
        Tone::Ghost => {
            p.rect_filled(rect, radius, lift(theme::control_fill()));
            (theme::text(), None)
        }
    };
    if resp.has_focus() {
        p.rect_stroke(rect, radius, focus_stroke(), egui::StrokeKind::Inside);
    }

    theme::raise(p, rect, theme::radius_control());

    // Icon (or dot) in a fixed gutter, then the label: a column of these buttons lines up its icons
    // and its words. Too narrow for the gutter, the padding goes first. The label keeps the ramp's
    // integer sizes (see `fitted_label`): body when it fits, micro when only that fits, micro with
    // an ellipsis when neither does.
    let lead = if icon.is_some() {
        icons::lead_gutter(rect.width())
    } else if dot.is_some() {
        16.0
    } else {
        0.0
    };
    let pad = icons::lead_pad(rect.width());
    let gap = if lead > 0.0 { pad } else { 0.0 };
    let room = (rect.width() - lead - gap - 2.0 * pad).max(1.0);
    let galley = fitted_label(p, label, room, ink);
    if !trail.is_empty() && galley.size().x + 70.0 < room {
        p.text(
            egui::pos2(rect.right() - pad, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            trail,
            theme::font_display(theme::TYPE_BODY),
            ink,
        );
    }
    let left = rect.left() + pad;
    let cy = rect.center().y;
    match (icon, dot) {
        // The same tile as the rows under it, washed in the button's ink: a colour would not read
        // on a filled button.
        (Some(icon), _) => {
            let tile =
                egui::Rect::from_center_size(egui::pos2(left + lead / 2.0, cy), Vec2::splat(lead));
            p.rect_filled(tile, (lead * 0.30).round(), ink.gamma_multiply(0.16));
            icons::paint(p, tile.shrink(lead * 0.2), icon, ink);
        }
        (None, Some(color)) => icons::paint(
            p,
            egui::Rect::from_center_size(egui::pos2(left + lead / 2.0, cy), Vec2::splat(18.0)),
            if active { Icon::Stop } else { Icon::Record },
            color,
        ),
        (None, None) => {}
    }
    p.galley(
        egui::pos2(left + lead + gap, cy - galley.size().y / 2.0),
        galley,
        ink,
    );

    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, label));
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    tip(resp, label)
}

/// What a setting or button does, shown when hovering its label. Keyed by
/// the label text, so the same wording gets the same explanation everywhere.
pub fn hint(label: &str) -> Option<&'static str> {
    Some(match label.trim_end_matches([':', '…']).trim() {
        "Service" => "The streaming service. Picking one fills in its ingest server for you.",
        "Server" => "Where the stream is sent: an rtmp://, rtmps://, srt:// or WHIP (https://) address. Leave the main server empty to stream only to the additional destinations.",
        "Stream key" => "The secret key from your streaming platform. Anyone with it can stream to your channel, so don't share it.",
        "Audio bitrate" => "Audio quality in kilobits per second. 128 to 160 is typical; higher uses more upload bandwidth.",
        "Audio track" => "Which mixer track (1 to 6) this output carries. Choose each source's tracks in its audio settings in the mixer.",
        "Audio tracks" => "The mixer tracks saved in the recording, one audio stream each. Several tracks let you edit game, voice and music separately later.",
        "Audio" => "Audio settings for this output.",
        "B-frames" => "Frames predicted from both neighbours. They improve quality for the same bitrate and add a little delay. Use 0 for the lowest latency or the most compatibility.",
        "Base (canvas) resolution" => "The size of the canvas you build scenes on. Sources are placed in this space.",
        "Output (scaled) resolution" => "The size that is encoded and sent. A smaller size than the canvas reduces encoder load and the bitrate you need.",
        "Bitrate" => "Video data per second. Higher is sharper but needs more upload speed or disk space. Keep streams under about 80% of your upload speed.",
        "Codec" => "The video format. H.264 works everywhere; HEVC and AV1 are more efficient but not accepted by every platform or player.",
        "Compositor" => "Where scenes are drawn. The GPU is faster; the CPU works on any machine. Auto uses the GPU when a real one is available.",
        "Custom FFmpeg options" => "Extra FFmpeg arguments added to the encoder. For advanced use; wrong options can stop the output from starting.",
        "Desktop audio" => "The playback device whose sound is captured as desktop audio.",
        "Microphone" => "The input device captured as your microphone.",
        "Monitoring device" => "Where monitored audio plays (usually your headphones), so you can hear a source without sending it to the stream.",
        "Encoder" => "What compresses the video. Hardware encoders (NVENC, QSV, AMF) use your graphics card and barely touch the CPU. x264 runs on the CPU and gets more quality per bit.",
        "FFmpeg path" => "The ffmpeg.exe used for encoding. The bundled copy is used when this is empty.",
        "File name" => "Naming pattern for recordings. Date and time codes such as %CCYY-%MM-%DD are filled in.",
        "Folder" => "Where recordings and replay clips are saved.",
        "Format" => "The kind of file recordings are saved as. All of them can still be opened after a crash. MP4 plays in the most places; MKV takes every sound format.",
        "Frame rate" => "Frames per second for the canvas and everything encoded. 60 looks smoother in games but costs more of everything.",
        "GPU priority" => "Asks Windows to schedule Ferrous Studio's GPU work ahead of other programs, which helps when a game uses the whole GPU.",
        "Keep the last" => "How many seconds the replay buffer holds. Save Replay writes this much of the past to a file.",
        "Keyframe interval" => "Seconds between full keyframes. Most platforms want 2. Shorter means viewers join faster and costs some bitrate.",
        "Preset" => "Speed against quality for the encoder. Slower presets compress better and use more of the encoder.",
        "Rate control" => "How bitrate is managed. CBR holds it steady (best for streaming); VBR, CQP and CRF aim for a steady quality instead (good for recording).",
        "Quality" => "Picture quality. For quality-based modes a lower number is better and makes bigger files; for Ferrous Link JPEG a higher number is better and uses more bandwidth.",
        "Vertical canvas" => "A second 9:16 canvas with its own layout, for TikTok, Shorts and Reels, which can be streamed or recorded alongside the main one.",
        "Output" => "The size sent to this destination. 0 means the canvas size.",
        "Send" => "What this Ferrous Link output shares with the other PC: the program output, one scene or one source.",
        "Size / FPS" => "Resolution and frame rate sent over Ferrous Link. 0 uses the source's own size and the canvas frame rate.",
        "Pairing PIN" => "Optional code receivers must enter. With a PIN the link is encrypted; without one anyone on your network can watch.",
        "Port" => "The network port this service listens on. Allow it through the Windows firewall for other devices to connect.",
        "Receivers use" => "The addresses to type into Ferrous Link sources on the other PC (they are found automatically on most networks).",
        "Password" => "Required by remote control clients before they can connect.",
        "Key color" => "The colour to make transparent. Pick the colour of your green or blue screen.",
        "Opacity" => "How see-through the source is. 100% is solid.",
        "Outline" => "Draws an outline around the text so it stays readable on any background.",
        "Background" => "A solid colour behind the text.",
        "Font" => "The typeface and size of the text.",
        "Size" => "How large the source is drawn.",
        "Color" => "The colour used for this source.",
        // Buttons and checkboxes
        "Start Streaming" | "Stop Streaming" => "Goes live to the main server and every enabled destination, or ends the stream.",
        "Start Recording" | "Stop Recording" => "Saves the program to a file in the recordings folder.",
        "Start Replay Buffer" | "Stop Replay Buffer" => "Keeps the last few seconds in memory so you can save a replay of something that just happened.",
        "Save Replay" => "Writes the replay buffer to a file now.",
        "Studio Mode" | "Exit Studio Mode" => "Edit the next scene in a separate preview, then send it live with Transition.",
        "Transition ▶" => "Switches the live program to the scene being edited, using the selected transition.",
        "Enable preview" => "Draws the program in the preview. Turning it off saves CPU and GPU; streaming and recording are unaffected.",
        "Enable remote control server" => "Lets apps such as Stream Deck control Ferrous Studio. By default only apps on this PC can connect.",
        "Let other PCs on my network connect" => "Off: only apps on this PC can connect. On: any PC on your network can, with the password. A password is required.",
        "Current scene only" => "Shows only this scene's sources in the Performance monitor instead of every source.",
        "Lock layout" => "Stops docks from being dragged, resized or closed by accident.",
        "Send audio from" => "Sends a mixer track's audio to the receiving PC along with the video.",
        "Read from file" => "Takes the text from a file and updates it whenever the file changes.",
        "Show" => "Reveals the hidden value.",
        "Duplicate" => "Makes a copy with the same settings.",
        "Rename" => "Changes the name shown in the lists.",
        "Fit to screen" => "Scales the source to fit inside the canvas, keeping its shape.",
        "Center on screen" => "Moves the source to the middle of the canvas without resizing it.",
        "Reset rotation" => "Turns the source back upright.",
        _ => return None,
    })
}

/// A label that explains itself when hovered.
pub fn row_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    tip(ui.label(text), text)
}

/// Adds the standard hover text for `label` to a widget's response.
pub fn tip(r: egui::Response, label: &str) -> egui::Response {
    match hint(label) {
        Some(t) => r.on_hover_text(t),
        None => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The action label keeps the type ramp's whole sizes: body when it fits, micro when only that
    /// fits, and micro + `…` when neither does. It never picks a size between the two, so dragging a
    /// splitter cannot re-rasterise the glyphs at a new fractional size on every frame.
    #[test]
    fn an_action_label_uses_whole_sizes_and_elides_instead_of_squashing() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        // Measure with the face the shell paints with. `fonts::install` is once per process, so a
        // context that never gets the definitions falls back to a face whose advances do not track
        // the size (it measured 8 pt per character at both 11 and 12 pt). Same reason and pattern as
        // `app/src/app/status.rs:764-775`.
        ctx.set_fonts(crate::fonts::definitions());
        let text = "Start Streaming";
        let mut got = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            let body = p.layout_no_wrap(
                text.to_owned(),
                theme::font_ui(theme::TYPE_BODY),
                egui::Color32::WHITE,
            );
            let micro = p.layout_no_wrap(
                text.to_owned(),
                theme::font_ui(theme::TYPE_MICRO),
                egui::Color32::WHITE,
            );
            let roomy = body.size().x + 2.0;
            let between = (body.size().x + micro.size().x) / 2.0;
            let tight = micro.size().x / 2.0;
            let at_body = fitted_label(p, text, roomy, egui::Color32::WHITE);
            let at_micro = fitted_label(p, text, between, egui::Color32::WHITE);
            let at_tight = fitted_label(p, text, tight, egui::Color32::WHITE);
            got = Some((at_body, at_micro, at_tight, body.size().x, micro.size().x));
        });
        out.textures_delta.clear();
        let (at_body, at_micro, at_tight, body_w, micro_w) = got.expect("a painter pass");
        let size = |g: &egui::Galley| g.job.sections[0].format.font_id.size;
        assert_eq!(size(&at_body), theme::TYPE_BODY);
        assert!((at_body.size().x - body_w).abs() < 0.01);
        assert_eq!(size(&at_micro), theme::TYPE_MICRO);
        assert!(
            (at_micro.size().x - micro_w).abs() < 0.01,
            "the whole label must fit at micro, not be squeezed"
        );
        assert_eq!(size(&at_tight), theme::TYPE_MICRO);
        assert!(
            at_tight.job.text.ends_with('…'),
            "tight room elides: {}",
            at_tight.job.text
        );
        assert!(at_tight.size().x <= micro_w / 2.0 + 0.01);
        assert!(body_w > micro_w);
    }

    /// The Controls column's documented minimum leaves room for "Start Streaming" at the 11 pt
    /// floor. Font metrics decide that, so assert it instead of trusting the comment.
    #[test]
    fn the_controls_minimum_fits_start_streaming_at_micro() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        // The app's own face: without it the family is unresolved and the fallback measures 8 pt per
        // character regardless of size (see `app/src/app/status.rs:764-775`).
        ctx.set_fonts(crate::fonts::definitions());
        let mut got = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            let micro = p
                .layout_no_wrap(
                    "Start Streaming".to_owned(),
                    theme::font_ui(theme::TYPE_MICRO),
                    egui::Color32::WHITE,
                )
                .size()
                .x;
            let body = p
                .layout_no_wrap(
                    "Start Streaming".to_owned(),
                    theme::font_ui(theme::TYPE_BODY),
                    egui::Color32::WHITE,
                )
                .size()
                .x;
            got = Some((micro, body));
        });
        out.textures_delta.clear();
        let (label, body) = got.expect("a painter pass");
        // The primary action has an icon: 14 pt lead + 8 pt gap (see `action_button`), inside the
        // dock body's two 12 pt paddings.
        let room =
            crate::layout::CONTROLS_COLUMN_MIN_W - 2.0 * theme::SPACE_M - 14.0 - theme::SPACE_S;
        eprintln!(
            "Start Streaming: body {body:.2} pt, micro {label:.2} pt, room {room:.2} pt \
             (button needed: body {:.2}, micro {:.2})",
            body + 14.0 + theme::SPACE_S,
            label + 14.0 + theme::SPACE_S
        );
        assert!(
            label <= room + 0.01,
            "Start Streaming is {label} pt at 11 pt but the Controls minimum leaves {room} pt"
        );
    }
}
