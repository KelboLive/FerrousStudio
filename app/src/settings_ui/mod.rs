use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ComboBox, DragValue, RichText, Vec2};
use ferrous_core::capability::{Capability, EncoderClass};
use ferrous_core::{
    AudioCodec, Canvas, EncoderSettings, HardwareFacts, OutputMode, RateControl, RecordingFormat,
    RendererMode, Settings, STREAM_SERVICES,
};
use ferrous_encode::{catalog, ProbeResult};
use parking_lot::Mutex;

use crate::presets;
use crate::settings_diff;
use crate::theme;

mod controls;
mod encoder;
mod output;
mod rail;
mod search;
mod tabs;
mod widgets;

#[cfg(test)]
mod a11y;

pub(crate) use controls::*;
pub(crate) use encoder::*;
pub(crate) use output::*;
use rail::*;
use search::*;
pub(crate) use tabs::*;
use widgets::*;

#[derive(Clone)]
pub enum ProbeState {
    Running,
    Done(Arc<ProbeResult>),
    Failed(String),
}

pub type SharedProbe = Arc<Mutex<ProbeState>>;

/// How long a row click keeps its destination ringed.
const HIGHLIGHT_FOR: Duration = Duration::from_millis(1500);

// ---------------------------------------------------------------- Settings' own metrics
//
// The language, its tokens and the state shapes live in `docs/UI-POLISH.md` and `theme.rs`; this
// lane uses `theme::SPACE_*`, `theme::radius_control()/radius_panel()`, `theme::TYPE_*`,
// `theme::control_height()`, `theme::icon_column()` and the state functions directly. The form
// label column and the reserved micro line are tokens too (`theme::LABEL_W`,
// `theme::line_height_micro()`); what is left here is dialog geometry the token set does not carry -
// named once, used everywhere below, and reported so it can be hoisted if another surface needs it.

/// A reserved micro line (a hint, a reason or a warning) under a control: one 11 pt line box.
/// The value is `theme::line_height_micro()` — named there once so it cannot drift.
const LINE_H: f32 = theme::line_height_micro();
/// The label column every field grid shares, so rows line up across pages. Wider than any label in
/// the dialog, so nothing truncates at the normal width. The value is `theme::LABEL_W`; the control
/// column starts exactly one section gap after it (`CONTROL_X`), on every page.
const LABEL_W: f32 = theme::LABEL_W;
/// The one x every field control starts at: the label column plus its grid gap. Pages do not get
/// their own value; this is the alignment contract.
const CONTROL_X: f32 = LABEL_W + theme::SPACE_L;
/// The left rail's width, in points. Fixed so a page swap cannot move the content edge.
const RAIL_W: f32 = 240.0;
/// The rail row's inset from its own edge: icons start here, and the selected rail is drawn on the
/// row edge (never in the text).
const RAIL_INSET: f32 = theme::SPACE_M;
/// The rail's icon column. The same 20 pt column the docks use, so a rail icon and a dock action
/// share one gutter.
const RAIL_ICON_W: f32 = 20.0;
/// The gap between a rail icon and its label, and between a button's icon and its label.
const ICON_LABEL_GAP: f32 = theme::SPACE_S;
/// The label column's x in a rail row: the row inset + icon column + one gap. No literal x is
/// used at a call site.
const RAIL_LABEL_X: f32 = RAIL_INSET + RAIL_ICON_W + ICON_LABEL_GAP;
/// The hotkey rows' keycap column and Rebind slot: keycaps line up down the page, and a warning
/// indents to the same column.
const HOTKEY_KEY_W: f32 = 196.0;
const HOTKEY_REBIND_W: f32 = 80.0;
/// Search's trailing shortcut hint, reserved so typing never resizes the field.
const SHORTCUT_W: f32 = 44.0;
/// The search field's reserved width in the header row. The title and search share one baseline.
const SEARCH_W: f32 = 360.0;

/// The dialog's designed minimum size, in points: a *preferred* floor, which [`settings_floor`]
/// clamps to the work area.
const MIN_W: f32 = 760.0;
const MIN_H: f32 = 420.0;

/// The dialog's floor in points: the 760 × 420 design minimum, never larger than the work area it
/// opens on. At `ui_scale` 2.0 on a 1280 × 800 display the work area is 640 × 400 pt, and a fixed
/// 760 pt floor could not fit at all; at 150 % the work area is ≈ 853 × 501 pt, so the design floor
/// stands.
fn settings_floor(work_area: Option<Vec2>) -> Vec2 {
    let design = Vec2::new(MIN_W, MIN_H);
    match work_area {
        Some(area) => Vec2::new(design.x.min(area.x), design.y.min(area.y)),
        None => design,
    }
}

/// The GPU-priority hover, named once so the test asserts the shipped sentence. The engine raises
/// the process's GPU scheduling priority when the setting is applied while turning on
/// (`video_actions().gpu_priority`, `raise_gpu_priority()`); Windows has no call that lowers it
/// again, so turning it off only takes effect on restart.
const GPU_PRIORITY_TIP: &str = "Helps when a game uses the whole GPU and Ferrous Studio reports rendering lag (frames missed in the Stats dock). Works best when Ferrous Studio runs as administrator, and with Windows Game Mode on. Turn it off if you would rather the game get the GPU and Ferrous tolerate a dropped frame. Applies immediately: turning it on raises the process's GPU scheduling priority when you press OK. Windows has no call that lowers it again, so turning it off takes effect on restart.";

/// The GPU-frames hover, named once so the test asserts the shipped sentence (and the old promise
/// is asserted absent). Since C8/L9 the picture-on-GPU decision is per picture and the adapter
/// follows the compositor, re-evaluated in `apply_settings` (`video_actions().link_frames`), so no
/// reconnect or restart is involved.
const GPU_LINK_FRAMES_TIP: &str = "A Link picture decoded by the graphics card is converted to colour and drawn without being copied to system memory and back, which saves memory traffic and a little GPU work. Only for hardware (H.264/HEVC) Links with the GPU renderer, on the same graphics card. Anything that goes wrong uses the normal path by itself. Applies to the next picture: the compositor re-evaluates it when the setting changes, so no reconnect is needed.";

/// The panel shows six rows before "Show all"; past that it scrolls instead of growing.
const DIFF_VISIBLE_ROWS: usize = 6;

// ---------------------------------------------------------------- the shared pieces
//
// Settings draws its own rows and buttons rather than egui's defaults: the language above fixes
// the icons' column, the tab rail, the disabled alpha and the ghost/primary hierarchy, and egui's
// stock widgets offer no per-widget hook for those. Behaviour is unchanged - a hand-painted
// control still reports the same accessible name and role, still takes focus, and still activates
// on Enter/Space.

/// Runs the encoder probe on a background thread.
pub fn start_probe(ffmpeg_setting: &str, ctx: egui::Context) -> SharedProbe {
    let state = Arc::new(Mutex::new(ProbeState::Running));
    let ffmpeg_setting = ffmpeg_setting.to_string();
    let out = state.clone();
    std::thread::spawn(move || {
        // The PATH scan / file probe is file I/O; keep it on this thread, not before the first
        // frame. `Running` covers the window between the call and this lookup.
        let path = ferrous_encode::ffmpeg::locate(&ffmpeg_setting);
        let result = match ferrous_encode::probe(&path) {
            Ok(r) => ProbeState::Done(Arc::new(r)),
            Err(e) => ProbeState::Failed(format!(
                "FFmpeg not found or not runnable ({}): {e}",
                path.display()
            )),
        };
        *out.lock() = result;
        ctx.request_repaint();
    });
    state
}

// ---------------------------------------------------------------- the recommendation (capability)

/// The fields whose right value depends on the machine: exactly what `Settings::recommended` sets
/// beyond the default and what `Settings::restore_recommended` will move. Everything else is the
/// user's.
pub const RECOMMENDED_FIELDS: [&str; 4] = [
    "stream.encoder.encoder",
    "stream.encoder.preset",
    "record.encoder.encoder",
    "record.encoder.preset",
];

/// The evidence page the capability warning links to.
pub const CAPABILITY_DOC_URL: &str =
    "https://github.com/KelboLive/FerrousStudio/blob/main/docs/HARDWARE-CAPABILITY.md";

/// One recommended field's value, by path (`RECOMMENDED_FIELDS`).
fn recommended_value<'a>(settings: &'a Settings, path: &str) -> &'a str {
    match path {
        "stream.encoder.encoder" => &settings.stream.encoder.encoder,
        "stream.encoder.preset" => &settings.stream.encoder.preset,
        "record.encoder.encoder" => &settings.record.encoder.encoder,
        "record.encoder.preset" => &settings.record.encoder.preset,
        _ => "",
    }
}

/// The recommended fields where `draft` differs from what this machine is recommended:
/// `(path, draft value, recommended value)`. Empty when the draft is on the recommendation.
pub fn recommended_diff_rows(
    draft: &Settings,
    facts: &HardwareFacts,
) -> Vec<(String, String, String)> {
    let recommended = Settings::recommended(facts);
    RECOMMENDED_FIELDS
        .iter()
        .filter_map(|path| {
            let current = recommended_value(draft, path);
            let wanted = recommended_value(&recommended, path);
            (current != wanted)
                .then(|| ((*path).to_string(), current.to_string(), wanted.to_string()))
        })
        .collect()
}

/// The header line's text, so the wording (and its singular) is testable.
pub fn recommended_summary(differing: usize) -> String {
    if differing == 1 {
        "Custom setup \u{b7} 1 setting differs from the recommendation".to_string()
    } else {
        format!("Custom setup \u{b7} {differing} settings differ from the recommendation")
    }
}

/// What `Settings::restore_recommended` would change on `draft` (it decides; this only asks).
pub fn reset_changes(draft: &Settings, facts: &HardwareFacts) -> Vec<&'static str> {
    let mut probe = draft.clone();
    Settings::restore_recommended(&mut probe, facts)
}

/// The reset itself: `Settings::restore_recommended` on the draft and nothing else.
pub fn reset_to_recommended(draft: &mut Settings, facts: &HardwareFacts) -> Vec<&'static str> {
    Settings::restore_recommended(draft, facts)
}

/// Whether the reset button is enabled: the machine has to be known (with unknown facts the
/// "recommendation" would be the portable default, a downgrade for an NVIDIA user) and there has to
/// be something still at the default for it to move.
pub fn reset_enabled(draft: &Settings, facts: &HardwareFacts) -> bool {
    !facts.adapter.is_empty() && !reset_changes(draft, facts).is_empty()
}

/// The reset button's hover: the reason it is disabled, or what it would set.
pub fn reset_hover(known: bool, pending: &[&'static str]) -> &'static str {
    if !known {
        "The hardware probe has not reported this PC's graphics adapter yet, so there is no \
         recommendation to restore. This appears once the engine is running."
    } else if pending.is_empty() {
        "Nothing to reset: every recommended field is either already at this machine's \
         recommendation or a value you chose."
    } else {
        "Sets the encoder settings that are still at the portable default. A value you chose is \
         never touched."
    }
}

/// The encoders the draft would actually encode with: the record encoder is the stream's when
/// `same_as_stream` is set.
fn effective_encoders(draft: &Settings) -> Vec<&str> {
    let mut out = vec![draft.stream.encoder.encoder.as_str()];
    if !draft.record.same_as_stream && draft.record.encoder.encoder != draft.stream.encoder.encoder
    {
        out.push(draft.record.encoder.encoder.as_str());
    }
    out
}

fn worse(a: Capability, b: Capability) -> Capability {
    let rank = |c: &Capability| match c {
        Capability::Ok => 0,
        Capability::Marginal(_) => 1,
        Capability::No(_) => 2,
    };
    if rank(&b) > rank(&a) {
        b
    } else {
        a
    }
}

/// The capability verdict for the draft's canvas and output, as `(what, verdict)`, using every
/// encoder the draft would encode with (the worse of them). Empty while the adapter is unknown: the
/// model would only say "not measured", which is noise before the engine has reported.
pub fn canvas_verdicts(draft: &Settings, facts: &HardwareFacts) -> Vec<(&'static str, Capability)> {
    if facts.adapter.is_empty() {
        return Vec::new();
    }
    let v = &draft.video;
    let encoders = effective_encoders(draft);
    let mut out = Vec::new();
    for (what, (w, h)) in [
        ("Canvas", (v.base_width, v.base_height)),
        ("Output", (v.output_width, v.output_height)),
    ] {
        let mut worst: Option<Capability> = None;
        for encoder in &encoders {
            let verdict = facts.capability(w, h, v.fps, encoder);
            worst = Some(match worst {
                Some(current) => worse(current, verdict),
                None => verdict,
            });
        }
        if let Some(verdict) = worst {
            out.push((what, verdict));
        }
    }
    out
}

/// The warning rows the Video tab shows: one line per canvas/output the model is not `Ok` about,
/// carrying the model's own sentence (which names the number and the file).
#[allow(dead_code)] // the long-form sentence stays covered by the capability tests
pub fn capability_rows(draft: &Settings, facts: &HardwareFacts) -> Vec<String> {
    let v = &draft.video;
    canvas_verdicts(draft, facts)
        .into_iter()
        .filter_map(|(what, verdict)| {
            let reason = verdict.reason()?;
            let (w, h) = if what == "Canvas" {
                (v.base_width, v.base_height)
            } else {
                (v.output_width, v.output_height)
            };
            Some(format!("{what} {w}x{h} at {} fps: {reason}", v.fps))
        })
        .collect()
}

/// One visible capability warning: a short sentence for the form, and the model's full reason
/// (with its citation and experiment) for the `Details` hover. The raw text never reaches the
/// visible line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CapabilityWarning {
    sentence: String,
    detail: String,
}

/// `libx264` -> `x264`, because the visible warning names the operator's encoder, not the FFmpeg
/// binary. Unknown names pass through unchanged.
fn short_encoder(name: &str) -> String {
    match name {
        "libx264" => "x264".into(),
        "libx265" => "x265".into(),
        "libsvtav1" => "SVT-AV1".into(),
        "libaom-av1" => "AOM AV1".into(),
        "h264_nvenc" => "NVENC H.264".into(),
        "hevc_nvenc" => "NVENC HEVC".into(),
        "av1_nvenc" => "NVENC AV1".into(),
        "h264_amf" => "AMF H.264".into(),
        "hevc_amf" => "AMF HEVC".into(),
        "av1_amf" => "AMF AV1".into(),
        "h264_qsv" => "QSV H.264".into(),
        "hevc_qsv" => "QSV HEVC".into(),
        "av1_qsv" => "QSV AV1".into(),
        other => other.to_string(),
    }
}

/// `2560 x 1440 at 60` -> `1440p60`, so the visible warning is one readable sentence.
fn short_canvas_size(width: u32, height: u32, fps: u32) -> String {
    match (width, height) {
        (1280, 720) => format!("720p{fps}"),
        (1920, 1080) => format!("1080p{fps}"),
        (2560, 1440) => format!("1440p{fps}"),
        (3840, 2160) => format!("4K{fps}"),
        _ => format!("{width}×{height} at {fps} fps"),
    }
}

/// The form's warnings: at most one per distinct verdict. Canvas and output are combined when
/// their verdicts are identical, so a size change cannot draw the same four-line reason twice.
/// The full model text is in `detail`, for hover.
fn capability_warnings(draft: &Settings, facts: &HardwareFacts) -> Vec<CapabilityWarning> {
    if facts.adapter.is_empty() {
        return Vec::new();
    }
    let v = &draft.video;
    let encoders = effective_encoders(draft);
    let encoder_text = encoders
        .iter()
        .map(|enc| short_encoder(enc))
        .collect::<Vec<_>>()
        .join(" / ");
    let software = !encoders.is_empty()
        && encoders.iter().all(|enc| {
            matches!(
                ferrous_core::capability::encoder_class(enc),
                EncoderClass::Software
            )
        });
    let rows: Vec<(&'static str, u32, u32, Capability)> = canvas_verdicts(draft, facts)
        .into_iter()
        .map(|(what, verdict)| {
            let (w, h) = if what == "Canvas" {
                (v.base_width, v.base_height)
            } else {
                (v.output_width, v.output_height)
            };
            (what, w, h, verdict)
        })
        .collect();
    let mut used = vec![false; rows.len()];
    let mut warnings = Vec::new();
    for index in 0..rows.len() {
        if used[index] {
            continue;
        }
        let (what, width, height, verdict) = &rows[index];
        let Some(reason) = verdict.reason() else {
            used[index] = true;
            continue;
        };
        used[index] = true;
        let mut labels = vec![*what];
        for other in index + 1..rows.len() {
            if used[other] || rows[other].1 != *width || rows[other].2 != *height {
                continue;
            }
            if rows[other].3.reason() == Some(reason) {
                labels.push(rows[other].0);
                used[other] = true;
            }
        }
        let label = if labels.len() > 1 {
            "Canvas and output".to_string()
        } else {
            labels[0].to_string()
        };
        let size = short_canvas_size(*width, *height, v.fps);
        let problem = match verdict {
            Capability::No(_) => "is beyond this PC".to_string(),
            _ if software => "will compete with the game for the CPU".to_string(),
            _ => "may not keep up at this size".to_string(),
        };
        warnings.push(CapabilityWarning {
            sentence: format!("{label}: {size} with {encoder_text} {problem}"),
            detail: reason.to_string(),
        });
    }
    warnings
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HomeRow {
    label: &'static str,
    value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HomeCard {
    title: &'static str,
    open: Tab,
    rows: Vec<HomeRow>,
}

fn encoder_summary(encoder: &EncoderSettings) -> String {
    let name = catalog::find(&encoder.encoder)
        .map(|info| info.display_name())
        .unwrap_or_else(|| encoder.encoder.clone());
    let rate = match encoder.rate_control {
        RateControl::Cbr | RateControl::Vbr => {
            format!(
                "{} · {} kbps",
                encoder.rate_control.label(),
                encoder.bitrate_kbps
            )
        }
        RateControl::Quality | RateControl::Cqp => format!(
            "{} · {}{}",
            encoder.rate_control.label(),
            if encoder.rate_control == RateControl::Quality {
                "CRF/CQ "
            } else {
                "QP "
            },
            encoder.quality
        ),
    };
    format!("{name} · {rate}")
}

fn capability_summary(draft: &Settings, facts: &HardwareFacts) -> String {
    if facts.adapter.is_empty() {
        return "Not measured yet".into();
    }
    canvas_verdicts(draft, facts)
        .into_iter()
        .map(|(what, verdict)| {
            let (w, h) = if what == "Canvas" {
                (draft.video.base_width, draft.video.base_height)
            } else {
                (draft.video.output_width, draft.video.output_height)
            };
            let verdict = match verdict {
                Capability::Ok => "Ok",
                Capability::Marginal(_) => "Marginal",
                Capability::No(_) => "No",
            };
            format!("{w}×{h} {verdict}")
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn device_label(device: &Option<String>, enabled: bool) -> String {
    if !enabled {
        "Off".into()
    } else {
        device.clone().unwrap_or_else(|| "Default device".into())
    }
}

fn track_summary(mask: u32) -> String {
    let tracks: Vec<String> = (0..6)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| format!("Track {}", bit + 1))
        .collect();
    if tracks.is_empty() {
        "None".into()
    } else {
        tracks.join(", ")
    }
}

/// The Home page's four cards, read live from the draft and `HardwareFacts`. Pure so a test can
/// prove a changed setting reaches the card rather than a hard-coded example.
fn home_cards(draft: &Settings, facts: &HardwareFacts) -> Vec<HomeCard> {
    let adapter = if facts.adapter.is_empty() {
        "Not probed yet".to_string()
    } else {
        facts
            .adapter
            .trim_start_matches("GPU: ")
            .trim_end_matches(" (Dx12)")
            .to_string()
    };
    let record_encoder = draft.effective_record_encoder();
    vec![
        HomeCard {
            title: "Hardware",
            open: Tab::Video,
            rows: vec![
                HomeRow {
                    label: "GPU",
                    value: adapter,
                },
                HomeRow {
                    label: "Encoder",
                    value: encoder_summary(&draft.stream.encoder),
                },
                HomeRow {
                    label: "Capability",
                    value: capability_summary(draft, facts),
                },
                HomeRow {
                    label: "Encoder API",
                    value: if facts.nvenc {
                        "NVENC available".into()
                    } else if facts.adapter.is_empty() {
                        "Not probed yet".into()
                    } else {
                        "NVENC not detected".into()
                    },
                },
            ],
        },
        HomeCard {
            title: "Output",
            open: Tab::Stream,
            rows: vec![
                HomeRow {
                    label: "Canvas",
                    value: match draft.output {
                        OutputMode::Landscape => format!(
                            "{} × {} · {} fps",
                            draft.video.base_width, draft.video.base_height, draft.video.fps
                        ),
                        OutputMode::Vertical => match draft.video.vertical {
                            Some((w, h)) => format!("{w} × {h} · {} fps", draft.video.fps),
                            None => "Vertical canvas off".to_string(),
                        },
                        OutputMode::Both => match draft.video.vertical {
                            Some((w, h)) => format!(
                                "{} × {} + {w} × {h} · {} fps",
                                draft.video.base_width, draft.video.base_height, draft.video.fps
                            ),
                            None => format!(
                                "{} × {} · {} fps",
                                draft.video.base_width, draft.video.base_height, draft.video.fps
                            ),
                        },
                    },
                },
                HomeRow {
                    label: "Stream",
                    value: format!(
                        "{} · {}",
                        draft.stream.service,
                        encoder_summary(&draft.stream.encoder)
                    ),
                },
                HomeRow {
                    label: "Recording",
                    value: format!(
                        "{} · {}",
                        draft.record.format.extension().to_uppercase(),
                        encoder_summary(record_encoder)
                    ),
                },
                HomeRow {
                    label: "Replay",
                    value: format!(
                        "{} s · {}",
                        draft.replay.seconds,
                        draft.replay.format.extension().to_uppercase()
                    ),
                },
            ],
        },
        HomeCard {
            title: "Audio",
            open: Tab::Audio,
            rows: vec![
                HomeRow {
                    label: "Desktop",
                    value: device_label(&draft.audio.desktop_device, draft.audio.desktop_enabled),
                },
                HomeRow {
                    label: "Microphone",
                    value: device_label(&draft.audio.mic_device, draft.audio.mic_enabled),
                },
                HomeRow {
                    label: "Stream track",
                    value: format!("Track {}", draft.stream.audio_track + 1),
                },
                HomeRow {
                    label: "Record tracks",
                    value: track_summary(draft.record.audio_tracks),
                },
            ],
        },
        HomeCard {
            title: "Files & updates",
            open: Tab::Advanced,
            rows: vec![
                HomeRow {
                    label: "Recordings",
                    value: draft.record.folder.display().to_string(),
                },
                HomeRow {
                    label: "Format",
                    value: draft.record.format.extension().to_uppercase(),
                },
                HomeRow {
                    label: "Updates",
                    value: if draft.ui.check_updates {
                        "Check on launch".into()
                    } else {
                        "Manual only".into()
                    },
                },
                HomeRow {
                    label: "Profile",
                    value: format!("Default · schema v{}", draft.schema_version.max(1)),
                },
            ],
        },
    ]
}

/// One Home card: title and Open on the header row, then a two-column key/value grid. The Open
/// affordance is a normal button (centred label, 12 pt inset); it returns true when clicked.
fn home_card(ui: &mut egui::Ui, card: &HomeCard, width: f32) -> bool {
    let mut open = false;
    theme::card().show(ui, |ui| {
        // The Grid cell that holds a card is a horizontal parent; without our own vertical, every
        // row would be laid out side by side.
        ui.vertical(|ui| {
            ui.set_width((width - theme::SPACE_M * 2.0).max(120.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new(card.title)
                        .font(theme::font_display(theme::TYPE_TITLE))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let name = format!("Open the {} page", card.title);
                    if button_named(
                        ui,
                        "Open",
                        Some(&name),
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some(&format!("Go to the {} page.", card.title)),
                    ) {
                        open = true;
                    }
                });
            });
            ui.add_space(theme::SPACE_XS);
            // Manual rows, not a Grid: a wrapping value inside a Grid asks for its full
            // single-line width during measurement and can inflate the whole card. Here the label
            // column is exactly `LABEL_W` wide and the value gets the remaining width.
            for row in &card.rows {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_M;
                    ui.allocate_ui_with_layout(
                        egui::vec2(LABEL_W, LINE_H),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(LABEL_W);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(row.label)
                                        .font(theme::font_ui(theme::TYPE_BODY))
                                        .color(theme::muted()),
                                )
                                .truncate(),
                            );
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&row.value)
                                    .font(theme::font_ui(theme::TYPE_BODY))
                                    .color(theme::text()),
                            )
                            .wrap(),
                        );
                    });
                });
            }
        });
    });
    open
}

/// One Home preset card. The reason line is reserved at two lines so choosing a preset never
/// reflows the row.
fn preset_card(ui: &mut egui::Ui, preset: &presets::Preset, width: f32) -> bool {
    let mut clicked = false;
    theme::card().show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width((width - theme::SPACE_M * 2.0).max(120.0));
            ui.label(
                RichText::new(preset.name)
                    .font(theme::font_display(theme::TYPE_BODY))
                    .color(theme::text()),
            );
            ui.add_space(theme::SPACE_XS);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), LINE_H * 3.0),
                egui::Layout::left_to_right(egui::Align::Min),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(preset.summary)
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                },
            );
            ui.add_space(theme::SPACE_XS);
            let name = format!("Preview {}", preset.name);
            if button_named(
                ui,
                "Preview changes",
                Some(&name),
                Btn::Ghost,
                true,
                theme::control_height_compact(),
                Some("Writes the preset's fields into the draft. Nothing is applied until you press Apply."),
            ) {
                clicked = true;
            }
        });
    });
    clicked
}

pub struct SettingsWindow {
    pub open: bool,
    draft: Settings,
    tab: Tab,
    /// The active sub-nav section on a page that declares sections (0 otherwise).
    sub: usize,
    /// What's typed in the search box.
    search: String,
    /// Focus the search box the next time the window is shown (opening Settings).
    focus_search: bool,
    show_key: bool,
    outputs: Vec<String>,
    inputs: Vec<String>,
    scenes: Vec<(String, Vec<String>)>,
    /// Running Ferrous Link outputs as (name, listening port), set by the app.
    pub link_ports: Vec<(String, u16)>,
    /// The GoXLR/GoXLR Mini currently detected on this PC (by its Windows device names), if any;
    /// set each frame by the app. `None` hides the GoXLR setup control entirely.
    pub goxlr: Option<ferrous_audio::goxlr::GoxlrDevice>,
    presets: crate::presets_ui::PresetsUi,
    /// Settings as they were when the dialog opened. The pending-changes bar diffs the draft
    /// against this; a tab switch does not touch it, and closing/opening captures a fresh one.
    baseline: Option<settings_diff::Baseline>,
    /// The expanded pending list (the compact summary is always shown while there is one).
    show_diff: bool,
    /// "Show all N" past the first six rows.
    show_all_rows: bool,
    /// The destination a row click landed on, ringed for [`HIGHLIGHT_FOR`]: the tab key.
    jump_highlight: Option<(String, Instant)>,
    /// The field a search result landed on, ringed and scrolled into view for [`HIGHLIGHT_FOR`].
    pending_field: Option<(String, Instant)>,
    /// The highlighted row in the search results (0 = the first hit).
    search_selected: usize,
    /// The preset chosen in the Stream tab's Presets row (previewed into the draft).
    preset_id: Option<&'static str>,
    /// The hotkey row waiting for a chord, if any.
    hotkey_capture: Option<usize>,
    /// Why the last captured chord was refused (shown under the capturing row).
    hotkey_capture_error: Option<String>,
    /// Which hotkey actions the app registered with Windows, set by app.rs. Empty = not reported
    /// (the tab says "unknown" rather than implying the chord works). See
    /// docs/SETTINGS-HOTKEYS.md §5 for the one-line hook.
    pub hotkey_status: Vec<(ferrous_core::HotkeyAction, bool)>,
    /// What the engine detected about this PC (adapter and whether NVIDIA's encoder is there), for
    /// the "reset to recommended" action and the canvas capability warning. `HardwareFacts::unknown`
    /// until the app sets it (`docs/SETTINGS-DEFAULTS.md` §4): with nothing known the dialog says
    /// nothing about hardware and the reset stays disabled, rather than guessing.
    pub facts: HardwareFacts,
    /// The primary monitor's work area in points, set by the app while the window is open (like
    /// `link_ports`/`goxlr`). The dialog's floor and default size are clamped to it, so a 150 %
    /// display or a raised UI zoom cannot produce a dialog larger than the screen. `None` falls back
    /// to the window's own content rect, which is never larger than the screen either.
    pub work_area: Option<Vec2>,
}

pub enum SettingsAction {
    None,
    /// Boxed: returned every frame, and Settings is large.
    Apply(Box<Settings>),
    Reprobe,
}

impl SettingsWindow {
    pub fn new() -> Self {
        Self {
            open: false,
            draft: Settings::default(),
            tab: Tab::Home,
            sub: 0,
            search: String::new(),
            focus_search: false,
            show_key: false,
            outputs: Vec::new(),
            inputs: Vec::new(),
            scenes: Vec::new(),
            link_ports: Vec::new(),
            goxlr: None,
            presets: Default::default(),
            baseline: None,
            show_diff: false,
            show_all_rows: false,
            jump_highlight: None,
            pending_field: None,
            search_selected: 0,
            preset_id: None,
            hotkey_capture: None,
            hotkey_capture_error: None,
            hotkey_status: Vec::new(),
            facts: HardwareFacts::unknown(),
            work_area: None,
        }
    }

    pub fn open_with(&mut self, current: &Settings, scenes: &ferrous_core::SceneCollection) {
        self.scenes = scenes
            .scenes
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.items.iter().map(|i| i.name.clone()).collect(),
                )
            })
            .collect();
        self.draft = current.clone();
        // Home is the landing page; a rail click or a caller's tab moves on from here.
        self.tab = Tab::Home;
        self.sub = 0;
        // The pending-changes bar is "since you opened this"; a fresh open is a fresh baseline.
        self.baseline = Some(settings_diff::Baseline::capture(current));
        self.show_diff = false;
        self.show_all_rows = false;
        self.jump_highlight = None;
        self.pending_field = None;
        self.search_selected = 0;
        self.preset_id = None;
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
        self.outputs = ferrous_audio::list_output_devices();
        self.inputs = ferrous_audio::list_input_devices();
        self.open = true;
        self.focus_search = true;
    }

    /// Re-captures the baseline from the current draft. `app.rs` calls this after the engine has
    /// accepted an Apply (the one hook this lane needs); opening the dialog does the same thing.
    #[allow(dead_code)] // the app.rs lane's Apply handler calls this (docs/SETTINGS-DIFF.md §6)
    pub fn rebase_baseline(&mut self) {
        self.baseline = Some(settings_diff::Baseline::capture(&self.draft));
        self.show_diff = false;
        self.show_all_rows = false;
        self.jump_highlight = None;
        self.pending_field = None;
        self.search_selected = 0;
        self.hotkey_capture = None;
        self.hotkey_capture_error = None;
    }

    /// The path a search result landed on, while its 1.5 s ring is alive.
    fn pending_field_path(&self) -> Option<String> {
        self.pending_field
            .as_ref()
            .filter(|(_, at)| at.elapsed() < HIGHLIGHT_FOR)
            .map(|(path, _)| path.clone())
    }

    fn highlight_active(&self) -> bool {
        self.jump_highlight
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() < HIGHLIGHT_FOR)
    }

    fn is_tab_highlighted(&self, tab_key: &str) -> bool {
        self.highlight_active()
            && self
                .jump_highlight
                .as_ref()
                .is_some_and(|(tab, _)| tab == tab_key)
    }

    /// [`open_with`](Self::open_with) on a given tab ("stream", "audio"…).
    pub fn open_at(
        &mut self,
        current: &Settings,
        scenes: &ferrous_core::SceneCollection,
        tab: &str,
    ) {
        self.open_with(current, scenes);
        self.tab = Tab::from_key(tab);
        self.sub = 0;
        self.search.clear();
    }

    /// [`open_at`](Self::open_at) with the search box primed with a setting's name, so Eric's
    /// "Fix it" lands on the exact control (the index's first hit) instead of only its tab.
    #[allow(dead_code)] // the app.rs lane's Eric hook calls this (docs/APP-ERIC.md §6.5)
    pub fn open_at_setting(
        &mut self,
        current: &Settings,
        scenes: &ferrous_core::SceneCollection,
        tab: &str,
        field: Option<&str>,
    ) {
        self.open_at(current, scenes, tab);
        if let Some(field) = field {
            self.search = field.to_string();
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, probe: &ProbeState) -> SettingsAction {
        let mut action = SettingsAction::None;
        if !self.open {
            return action;
        }
        // The draft against the snapshot taken when the dialog opened. Cheap (one serialize of a
        // few-kilobyte document) and only while the window is visible.
        let changes = match self.baseline.as_ref() {
            Some(baseline) => settings_diff::diff(baseline, &self.draft),
            None => Vec::new(),
        };
        let mut open = self.open;
        let mut chosen: Option<settings_diff::Field> = None;
        // The dialog frame: 14 px panel corners and a uniform 16 px outer padding, which is the
        // grid the title row, the search box, the tab strip and the footer all share.
        // Opaque panel fill: Settings is a page of controls, and the Glass theme's translucent
        // window fill let the docks behind it read through the rail and field grid.
        let frame = egui::Frame::window(&ctx.global_style())
            .fill(theme::panel())
            .corner_radius(egui::CornerRadius::same(theme::radius_panel() as u8))
            .inner_margin(egui::Margin::same(theme::SPACE_L as i8));
        // Fit the screen the dialog is opening on. The design sizes are *preferred*, not fixed: at
        // 125 % a 1280 × 800 display is 1024 × 640 points, and the work area (or, before the app has
        // reported it, the window itself) is the ceiling, so a raised UI zoom cannot open the dialog
        // larger than the screen. The floor is `settings_floor`: 760 × 420, clamped to the work area.
        let screen = ctx.content_rect().size();
        let work = self.work_area.unwrap_or(screen);
        let want = egui::vec2(
            (screen.x - theme::SPACE_XL * 2.0).clamp(MIN_W, 1400.0),
            (screen.y - theme::SPACE_XL * 2.0).clamp(480.0, 860.0),
        );
        let size = egui::vec2(want.x.min(work.x), want.y.min(work.y));
        // The floor is clamped to the same area the default is: the work area when the app has
        // reported it, otherwise the window itself, so it is never larger than what is visible.
        let floor = settings_floor(Some(work));
        let min_h = (size.y - 120.0).max(floor.y).min(work.y);
        let default_pos = egui::pos2(
            ((screen.x - size.x) / 2.0).max(0.0),
            ((screen.y - size.y) / 2.0).max(0.0),
        );
        egui::Window::new("Settings")
            .open(&mut open)
            .title_bar(false)
            .drag_area(egui::WindowDrag::Anywhere)
            .frame(frame)
            .default_pos(default_pos)
            .default_size([size.x, size.y])
            .min_size([floor.x, min_h])
            .collapsible(false)
            .show(ctx, |ui| {
                // A hotkey row in capture mode takes the next key anywhere in the dialog, so Esc
                // cancels rather than closing and Backspace clears rather than editing a field.
                self.process_hotkey_capture(ui);
                // Ctrl+F focuses the search box, wherever focus is.
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                    self.focus_search = true;
                }
                let search_focused = self.header_row(ui);
                ui.add_space(theme::SPACE_M);
                rule(ui);
                ui.add_space(theme::SPACE_S);
                let searching = !self.search.trim().is_empty();
                let results = if searching {
                    let draft_json =
                        serde_json::to_value(&self.draft).unwrap_or(serde_json::Value::Null);
                    settings_diff::search(settings_diff::index(), &self.search, &draft_json)
                } else {
                    settings_diff::SearchResults {
                        hits: Vec::new(),
                        suggestion: None,
                    }
                };
                if searching && !results.hits.is_empty() {
                    if self.search_selected >= results.hits.len() {
                        self.search_selected = results.hits.len() - 1;
                    }
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
                    {
                        self.search_selected = (self.search_selected + 1) % results.hits.len();
                    }
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                        self.search_selected =
                            (self.search_selected + results.hits.len() - 1) % results.hits.len();
                    }
                    if search_focused && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        chosen = results
                            .hits
                            .get(self.search_selected)
                            .map(|hit| hit.field.clone());
                    }
                }
                // Size the body from the window we asked for, not from `ui.available_height()`:
                // in an auto-sized Window that is a circular dependency and the first frame's
                // small value would lock the dialog short.
                let body_h = (size.y - 120.0).max(260.0);
                if searching {
                    egui::ScrollArea::vertical()
                        .id_salt("settings_search")
                        .max_height(body_h)
                        .show(ui, |ui| {
                            search_results_ui(
                                ui,
                                &results,
                                &self.search,
                                self.search_selected,
                                &mut chosen,
                            );
                        });
                } else {
                    // The rail and the page share one fixed-height band; only the page body
                    // scrolls, so the title, sub-nav and footer never move.
                    let size = egui::vec2(ui.available_width(), body_h);
                    ui.allocate_ui_with_layout(
                        size,
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(size.x);
                            ui.horizontal_top(|ui| {
                                self.rail(ui, &changes);
                                ui.add_space(theme::SPACE_XL);
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    let band_top = ui.cursor().top();
                                    self.page_header(ui);
                                    ui.add_space(theme::SPACE_S);
                                    if !changes.is_empty() {
                                        self.pending_bar(ui, &changes);
                                    }
                                    if self.tab != Tab::Home {
                                        self.recommended_bar(ui);
                                    }
                                    // The page band ends at `band_top + body_h`; size the scroll
                                    // viewport from that, not from a nested `available_height`
                                    // (which can shrink to the content and leave dead space).
                                    let used = (ui.cursor().top() - band_top).max(0.0);
                                    let scroll_h = (body_h - used).max(140.0);
                                    let body_w = ui.available_width();
                                    egui::ScrollArea::vertical()
                                        .id_salt(("settings_body", self.tab.key()))
                                        .max_width(body_w)
                                        .max_height(scroll_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.set_width(body_w);
                                            match self.tab {
                                            Tab::Home => self.home_page(ui),
                                            Tab::General => self.appearance(ui),
                                            Tab::Stream => self.stream_tab(ui, probe),
                                            Tab::Recording => self.record_tab(ui, probe),
                                            Tab::Video => self.video_tab(ui),
                                            Tab::Audio => self.audio_tab(ui),
                                            Tab::Hotkeys => self.hotkeys_tab(ui),
                                            Tab::Link => self.link_tab(ui, probe),
                                            Tab::Advanced => {
                                                if self.advanced_tab(ui, probe) {
                                                    action = SettingsAction::Reprobe;
                                                }
                                            }
                                            }
                                        });
                                });
                            });
                        },
                    );
                }
                ui.add_space(theme::SPACE_S);
                rule(ui);
                ui.add_space(theme::SPACE_S);
                // Esc clears an active search first; a second Esc closes without applying, as
                // Cancel does. If a drop-down or menu is open, its own Esc handling runs first.
                if !egui::Popup::is_any_open(ctx) && ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    if self.search.is_empty() {
                        self.open = false;
                    } else {
                        self.search.clear();
                        self.search_selected = 0;
                    }
                }
                let hotkeys_ok = hotkey_issues(&self.draft.hotkeys)
                    .iter()
                    .all(|issues| issues.is_empty());
                // The footer: the pending summary sits left on the buttons' baseline; the actions
                // are right-aligned with 8 pt gaps and one rule. OK is the only filled accent,
                // Apply is its ghost twin that does not close, Cancel is the outlined secondary.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    // The pending bar above already carries the only change count. The footer's
                    // left side says something that is not a duplicate: what OK will do, or the
                    // one warning that blocks it.
                    if !hotkeys_ok {
                        footer_text(
                            ui,
                            "Resolve the hotkey warnings first",
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::warn(),
                        );
                    } else {
                        footer_text(
                            ui,
                            if changes.is_empty() {
                                "Esc closes without applying"
                            } else {
                                "Nothing is live until you press OK"
                            },
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::muted(),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        // right-to-left: OK (rightmost), then Apply, then Cancel, then Revert all.
                        if button(
                            ui,
                            "OK",
                            Btn::Primary,
                            hotkeys_ok,
                            theme::control_height(),
                            (!hotkeys_ok).then_some("Resolve the Hotkeys page warnings first."),
                        ) {
                            action = SettingsAction::Apply(Box::new(self.draft.clone()));
                            self.open = false;
                        }
                        if button(
                            ui,
                            "Apply",
                            Btn::Ghost,
                            hotkeys_ok,
                            theme::control_height(),
                            Some(if hotkeys_ok {
                                "Apply now and keep this window open."
                            } else {
                                "Resolve the warnings on the Hotkeys page first: a duplicate, \
                                 reserved or invalid chord cannot be applied."
                            }),
                        ) {
                            action = SettingsAction::Apply(Box::new(self.draft.clone()));
                        }
                        if button(
                            ui,
                            "Cancel",
                            Btn::Secondary,
                            true,
                            theme::control_height(),
                            None,
                        ) {
                            self.open = false;
                        }
                        if !changes.is_empty() {
                            ui.add_space(theme::SPACE_M);
                            if button(
                                ui,
                                "Revert all",
                                Btn::Ghost,
                                true,
                                theme::control_height(),
                                Some("Restore every pending value to what it was when Settings opened."),
                            ) {
                                if let Some(baseline) = self.baseline.as_ref() {
                                    settings_diff::revert_all(&mut self.draft, baseline);
                                }
                                self.show_all_rows = false;
                            }
                        }
                    });
                });
            });
        if !open {
            self.open = false;
        }
        // A search result or a pending-row click moves the dialog to its field.
        if let Some(field) = chosen.take() {
            self.jump_to_field(&field);
            ctx.request_repaint();
        }
        if self.open {
            self.presets.show(ctx, &mut self.draft, probe);
        } else {
            self.presets.open = false;
        }
        if !self.open {
            // Closed (X, Esc, Cancel, OK): the next open captures a fresh baseline, so reopening
            // after a real change shows nothing.
            self.baseline = None;
            self.show_diff = false;
            self.show_all_rows = false;
            self.jump_highlight = None;
            self.pending_field = None;
            self.search_selected = 0;
            self.hotkey_capture = None;
            self.hotkey_capture_error = None;
        } else if self.highlight_active() || self.pending_field_path().is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        action
    }

    /// The title and search share one header row: 15 pt "Settings" on the left, the search field
    /// on the right, the clear affordance and `Ctrl+F` in fixed slots, and the close button in the
    /// same 20 pt icon column a dock header uses.
    fn header_row(&mut self, ui: &mut egui::Ui) -> bool {
        let mut focused = false;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            ui.label(
                RichText::new("Settings")
                    .font(theme::font_display(theme::TYPE_DIALOG))
                    .color(theme::text()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                close = icon_button(ui, "✖", "Close Settings", true);
                ui.add_sized(
                    [SHORTCUT_W, theme::control_height()],
                    egui::Label::new(
                        RichText::new("Ctrl+F")
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::faint()),
                    ),
                );
                if icon_button(ui, "✖", "Clear the search", !self.search.is_empty()) {
                    self.search.clear();
                    self.search_selected = 0;
                }
                let field = (ui.available_width() - theme::SPACE_S).clamp(160.0, SEARCH_W);
                let search = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search every setting — label, page, key path or value")
                            .desired_width(field),
                    )
                    .accessible_name("Search");
                focused = search.has_focus();
                if self.focus_search {
                    search.request_focus();
                    self.focus_search = false;
                }
                if search.changed() {
                    self.search_selected = 0;
                }
            });
        });
        if close {
            self.open = false;
        }
        focused
    }

    /// The left rail: Home, then the three groups. One page at a time, a badge for a page with
    /// pending changes, and a search highlight ring when a row click landed here.
    ///
    /// The rail is a fixed 240 pt column, so only its height can run out. A vertical `ScrollArea`
    /// (the style's floating bar allocates no width, so the rows keep their 240 pt) keeps the last
    /// group reachable where the dialog body is shorter than the eight rows — at 150 % on a
    /// 1280 × 800 display, and at `ui_scale` 2.0 by a lot. The viewport output is returned so a
    /// headless test can assert whether the rail had to scroll.
    fn rail(
        &mut self,
        ui: &mut egui::Ui,
        changes: &[settings_diff::Change],
    ) -> egui::scroll_area::ScrollAreaOutput<()> {
        ui.allocate_ui_with_layout(
            egui::vec2(RAIL_W, ui.available_height()),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(RAIL_W);
                egui::ScrollArea::vertical()
                    .id_salt("settings_rail")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(RAIL_W);
                        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                        for (index, group) in RAIL.iter().enumerate() {
                            if index > 0 {
                                ui.add_space(theme::SPACE_M);
                            }
                            if !group.title.is_empty() {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(RAIL_W, LINE_H),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add_space(RAIL_INSET);
                                        ui.label(
                                            RichText::new(group.title)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::faint()),
                                        );
                                    },
                                );
                                ui.add_space(theme::SPACE_XS);
                            }
                            for tab in group.items {
                                let badge = changes
                                    .iter()
                                    .filter(|change| change.section.tab_key() == tab.key())
                                    .count();
                                let (_, clicked) = rail_item(
                                    ui,
                                    tab.label(),
                                    tab.icon(),
                                    self.tab == *tab,
                                    badge,
                                    self.is_tab_highlighted(tab.key()),
                                );
                                if clicked {
                                    self.tab = *tab;
                                    self.sub = 0;
                                }
                            }
                        }
                    })
            },
        )
        .inner
    }

    /// Switches to a search result's page and section and marks its field for the 1.5 s ring and
    /// scroll. A jump must land on a control that the active sub-nav actually draws.
    fn jump_to_field(&mut self, field: &settings_diff::Field) {
        self.tab = Tab::from_key(field.section.tab_key());
        self.sub = self.tab.section_for_path(&field.key_path).unwrap_or(0);
        self.search.clear();
        self.search_selected = 0;
        self.pending_field = Some((field.key_path.clone(), Instant::now()));
        self.jump_highlight = Some((field.section.tab_key().to_string(), Instant::now()));
    }

    /// The Stream tab's preset chooser. Choosing a preset writes only its declared fields into the
    /// draft, so the pending-changes panel shows exactly what it would change; Preview changes
    /// applies it again after a revert. Nothing is saved or applied here.
    ///
    /// The chooser, the one-line reason and the hardware warning share the field grid's control
    /// column, and both text lines are reserved whether or not they hold text, so choosing a preset
    /// or probing the hardware cannot reflow the tab.
    fn preset_row(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let hardware = match probe {
            ProbeState::Done(p) => Some(p.working.iter().any(|info| info.vendor.is_hardware())),
            _ => None,
        };
        theme::card().show(ui, |ui| {
            egui::Grid::new("settings_presets")
                .num_columns(2)
                .spacing([theme::SPACE_L, theme::SPACE_XS])
                .show(ui, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(LABEL_W, theme::control_height()),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.label(
                                RichText::new("Presets")
                                    .font(theme::font_display(theme::TYPE_BODY))
                                    .color(theme::text()),
                            );
                        },
                    );
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            let current = self
                                .preset_id
                                .and_then(presets::find)
                                .map(|preset| preset.name)
                                .unwrap_or("Choose a preset");
                            let mut chosen: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings_preset")
                                .selected_text(current)
                                .width(250.0)
                                .show_ui(ui, |ui| {
                                    for preset in presets::all() {
                                        if ui
                                            .selectable_label(
                                                self.preset_id == Some(preset.id),
                                                preset.name,
                                            )
                                            .on_hover_text(preset.source)
                                            .clicked()
                                        {
                                            chosen = Some(preset.id);
                                        }
                                    }
                                })
                                .response
                                .accessible_name("Preset");
                            if button(
                                ui,
                                "Preview changes",
                                Btn::Ghost,
                                self.preset_id.is_some(),
                                theme::control_height_compact(),
                                Some(
                                    "Writes the preset's fields into the draft. Nothing is applied \
                                     or saved until you press Apply.",
                                ),
                            ) {
                                chosen = self.preset_id;
                            }
                            if let Some(id) = chosen {
                                self.preset_id = Some(id);
                                if let Some(preset) = presets::find(id) {
                                    self.draft = preset.applied(&self.draft);
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                        let width = ui.available_width().clamp(120.0, 560.0);
                        // The one-line reason: reserved even with no preset chosen.
                        let reason = self.preset_id.and_then(presets::find);
                        let response = ui
                            .allocate_ui_with_layout(
                                egui::vec2(width, LINE_H),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(reason.map(|p| p.summary).unwrap_or(""))
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::muted()),
                                        )
                                        .truncate(),
                                    )
                                },
                            )
                            .inner;
                        if let Some(preset) = reason {
                            response.on_hover_text(format!(
                                "{} · {} fields · {}",
                                preset.platform.label(),
                                preset.fields.len(),
                                preset.source
                            ));
                        }
                        // The hardware warning: always two lines high, so the tab does not move
                        // when the rule starts (or stops) applying.
                        let warning =
                            reason.and_then(|preset| preset.warning(&self.draft, hardware));
                        match warning {
                            Some(warning) => {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, LINE_H * 2.0),
                                    egui::Layout::left_to_right(egui::Align::Min),
                                    |ui| {
                                        ui.add(egui::Label::new(
                                            RichText::new(warning)
                                                .font(theme::font_ui(theme::TYPE_MICRO))
                                                .color(theme::warn()),
                                        ));
                                    },
                                );
                            }
                            None => {
                                ui.allocate_exact_size(
                                    egui::vec2(width, LINE_H * 2.0),
                                    egui::Sense::hover(),
                                );
                            }
                        }
                    });
                    ui.end_row();
                });
        });
    }

    /// The pending-changes card: one line while collapsed, the grouped rows when expanded.
    ///
    /// Nothing is written here; the draft is only edited by the buttons, and only Apply reaches the
    /// engine and the profile (as before this panel).
    fn pending_bar(&mut self, ui: &mut egui::Ui, changes: &[settings_diff::Change]) {
        if changes.is_empty() {
            return;
        }
        let summary = settings_diff::summary(changes);
        let costly = settings_diff::expensive(changes).len();
        let mut revert: Option<usize> = None;
        let mut revert_all = false;
        let mut jump: Option<String> = None;

        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new("●")
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::warn()),
                );
                ui.label(
                    RichText::new(summary.to_string())
                        .font(theme::font_display(theme::TYPE_BODY))
                        .color(theme::text()),
                );
                if costly > 0 {
                    ui.label(
                        RichText::new(format!("· {costly} with side effects"))
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::warn()),
                    )
                    .on_hover_text(
                        "Expand the list: those rows restart or rebuild something when you apply.",
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    if button(
                        ui,
                        "Revert all",
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some(
                            "Restore every value in this list to what it was when Settings was \
                             opened.",
                        ),
                    ) {
                        revert_all = true;
                    }
                    let toggle = if self.show_diff {
                        "Hide list"
                    } else {
                        "Show list"
                    };
                    if button(
                        ui,
                        toggle,
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        None,
                    ) {
                        self.show_diff = !self.show_diff;
                    }
                });
            });
            ui.add_space(theme::SPACE_XS);
            ui.label(
                RichText::new(
                    "Applies when you press Apply — nothing is written or restarted until then.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );

            if !self.show_diff {
                return;
            }
            ui.add_space(theme::SPACE_S);
            rule(ui);
            ui.add_space(theme::SPACE_XS);
            if self.show_all_rows {
                egui::ScrollArea::vertical()
                    .id_salt("settings_pending")
                    .max_height(pending_list_height(changes, DIFF_VISIBLE_ROWS))
                    .show(ui, |ui| {
                        pending_rows(ui, changes, usize::MAX, &mut revert, &mut jump);
                    });
            } else {
                pending_rows(ui, changes, DIFF_VISIBLE_ROWS, &mut revert, &mut jump);
                if changes.len() > DIFF_VISIBLE_ROWS {
                    ui.add_space(theme::SPACE_XS);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if button(
                            ui,
                            &format!("Show all {} changes", changes.len()),
                            Btn::Ghost,
                            true,
                            theme::control_height_compact(),
                            None,
                        ) {
                            self.show_all_rows = true;
                        }
                    });
                }
            }
        });

        if revert_all {
            if let Some(baseline) = self.baseline.as_ref() {
                settings_diff::revert_all(&mut self.draft, baseline);
            }
            self.show_all_rows = false;
        }
        if let Some(index) = revert {
            if let Some(baseline) = self.baseline.as_ref() {
                if let Some(change) = changes.get(index) {
                    settings_diff::revert_change(&mut self.draft, baseline, change);
                }
            }
        }
        if let Some(path) = jump {
            let field = settings_diff::index()
                .iter()
                .find(|field| field.key_path == path || field.paths.iter().any(|p| p == &path));
            let tab = field
                .map(|field| field.section.tab_key().to_string())
                .or_else(|| {
                    changes
                        .iter()
                        .find(|change| change.key_path == path)
                        .map(|change| change.section.tab_key().to_string())
                })
                .unwrap_or_else(|| "general".to_string());
            self.tab = Tab::from_key(&tab);
            self.sub = self.tab.section_for_path(&path).unwrap_or(0);
            self.search.clear();
            if let Some(field) = field {
                self.pending_field = Some((field.key_path.clone(), Instant::now()));
            }
            self.jump_highlight = Some((tab, Instant::now()));
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Home: the recommendation banner, four live cards, then the presets row. Every value is read
    /// from the draft and `HardwareFacts`; none of it is an example string.
    fn home_page(&mut self, ui: &mut egui::Ui) {
        self.home_recommendation(ui);
        ui.add_space(theme::SPACE_M);
        let cards = home_cards(&self.draft, &self.facts);
        let gap = theme::SPACE_M;
        let two_up = ui.available_width() >= 900.0;
        let card_w = if two_up {
            (ui.available_width() - gap) / 2.0
        } else {
            ui.available_width()
        };
        let mut open_page = None;
        let columns = if two_up { 2 } else { 1 };
        egui::Grid::new("home_cards")
            .num_columns(columns)
            .spacing([gap, gap])
            .show(ui, |ui| {
                for (index, card) in cards.iter().enumerate() {
                    if home_card(ui, card, card_w) {
                        open_page = Some(card.open);
                    }
                    if (index + 1) % columns == 0 {
                        ui.end_row();
                    }
                }
            });
        if let Some(page) = open_page {
            self.tab = page;
            self.sub = 0;
        }
        ui.add_space(theme::SPACE_L);
        self.home_presets(ui);
    }

    /// The recommendation banner. It names the field and both values, and Review stages the
    /// recommended values in the draft so the pending panel shows exactly what would change.
    fn home_recommendation(&mut self, ui: &mut egui::Ui) {
        let rows = recommended_diff_rows(&self.draft, &self.facts);
        if rows.is_empty() {
            return;
        }
        let title = if rows.len() == 1 {
            "1 setting differs from the recommendation".to_string()
        } else {
            format!("{} settings differ from the recommendation", rows.len())
        };
        let detail = rows
            .iter()
            .map(|(path, current, wanted)| format!("{path}: {current} (recommended {wanted})"))
            .collect::<Vec<_>>()
            .join("  ·  ");
        let frame = egui::Frame::new()
            .fill(theme::warn().linear_multiply(0.10))
            .stroke(egui::Stroke::new(1.0, theme::warn().linear_multiply(0.40)))
            .corner_radius(egui::CornerRadius::same(theme::radius_card() as u8))
            .inner_margin(egui::Margin::same(theme::SPACE_M as i8));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                ui.label(
                    RichText::new(title)
                        .font(theme::font_display(theme::TYPE_BODY))
                        .color(theme::text()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if button(
                        ui,
                        "Review",
                        Btn::Ghost,
                        true,
                        theme::control_height_compact(),
                        Some("Stage the recommended values and show them in the pending-changes list."),
                    ) {
                        reset_to_recommended(&mut self.draft, &self.facts);
                        self.show_diff = true;
                    }
                });
            });
            ui.label(
                RichText::new(detail)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::warn()),
            );
        });
    }

    /// The presets row below the Home cards. A preset writes its declared fields into the draft
    /// only; the pending panel and Apply still decide when anything is saved.
    fn home_presets(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("QUICK PRESETS")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::faint()),
        );
        ui.add_space(theme::SPACE_XS);
        let width = ui.available_width();
        let gap = theme::SPACE_S;
        let count = presets::all().len().max(1);
        // Fit as many preset cards as the width honestly allows, up to the number that exists:
        // the whole row is visible at 100 % on a 1280-wide window, and wraps (still scrollable)
        // only when the interface scale makes it narrower.
        let columns: usize = (((width + gap) / (150.0 + gap)).floor() as usize).clamp(1, count);
        let card_w = (width - gap * (columns.saturating_sub(1) as f32)) / columns as f32;
        let mut chosen: Option<&'static str> = None;
        for row in presets::all().chunks(columns) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for preset in row {
                    if preset_card(ui, preset, card_w) {
                        chosen = Some(preset.id);
                    }
                }
            });
            ui.add_space(theme::SPACE_S);
        }
        if let Some(id) = chosen {
            self.preset_id = Some(id);
            if let Some(preset) = presets::find(id) {
                self.draft = preset.applied(&self.draft);
                ui.ctx().request_repaint();
            }
        }
    }

    /// The one switch for what the primary output is made for, with its consequence on the next
    /// line: the canvas sizes and the number of encoder sessions a start opens. `Vertical` without
    /// a vertical canvas offers the fix here instead of failing at Go Live.
    ///
    /// Stream's per-destination canvas and Recording's read-only summary both read this value, so
    /// there is exactly one place that can disagree — and it is this row.
    fn output_mode_control(&mut self, ui: &mut egui::Ui, focus: Option<&str>) {
        let mut fix_vertical = false;
        egui::Grid::new("stream_output")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "output", "Mode", focus);
                ui.vertical(|ui| {
                    let selected = OutputMode::ALL
                        .iter()
                        .position(|mode| *mode == self.draft.output)
                        .unwrap_or(0);
                    let sessions = format!(", {}", output_sessions_text(&self.draft));
                    if let Some(index) = segmented(
                        ui,
                        "output_mode",
                        "Output mode",
                        Some(&sessions),
                        &["Landscape", "Vertical", "Both"],
                        selected,
                        &[true; 3],
                        &[None; 3],
                        theme::font_ui(theme::TYPE_BODY),
                        theme::control_height(),
                    ) {
                        self.draft.output = OutputMode::ALL[index];
                        ui.ctx().request_repaint();
                    }
                    ui.add_space(theme::SPACE_XS);
                    // The consequence: exactly what this mode outputs and what it costs in
                    // sessions. Equal to the diff row's value, so the pending panel repeats it
                    // rather than saying something different.
                    let needs_vertical = output_needs_vertical(&self.draft);
                    ui.label(
                        RichText::new(output_consequence(&self.draft))
                            .font(theme::font_mono(theme::TYPE_BODY))
                            .color(if needs_vertical {
                                theme::warn()
                            } else {
                                theme::text()
                            }),
                    );
                    ui.add_space(theme::SPACE_XS);
                    // One sentence of plain language for the selected mode; it wraps instead of
                    // clipping when the interface scale narrows the control column.
                    ui.add(
                        egui::Label::new(
                            RichText::new(output_sentence(self.draft.output))
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .wrap(),
                    );
                    if needs_vertical {
                        ui.add_space(theme::SPACE_XS);
                        // Wraps instead of clipping when the interface scale makes the control
                        // column narrower than the sentence plus the fix.
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            ui.label(
                                RichText::new(if self.draft.output == OutputMode::Both {
                                    "Both needs the vertical canvas for its second canvas."
                                } else {
                                    "Vertical output needs the vertical canvas."
                                })
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::warn()),
                            );
                            fix_vertical = link_button(
                                ui,
                                "Turn on the vertical canvas",
                                Some(
                                    "Turns it on at 1080 × 1920 and opens Video → Canvas, where the \
                                     size is set.",
                                ),
                            );
                        });
                    }
                });
                ui.end_row();
            });
        if fix_vertical {
            // The fix is applied to the draft (one pending row) and the exact control it moved is
            // opened and ringed, so the size is one glance away.
            self.draft.video.vertical = Some((1080, 1920));
            self.tab = Tab::Video;
            self.sub = 0;
            self.search.clear();
            self.pending_field = Some(("video.vertical".to_string(), Instant::now()));
            ui.ctx().request_repaint();
        }
    }

    fn stream_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        // First on the page: what this output is made for, with its consequence. It is the one
        // choice the rest of the page and Recording follow.
        section(ui, "Output");
        self.output_mode_control(ui, focus.as_deref());
        self.preset_row(ui, probe);
        section(ui, "Stream service");
        let s = &mut self.draft.stream;
        egui::Grid::new("stream")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "stream.service", "Service", focus.as_deref());
                ComboBox::from_id_salt("service")
                    .selected_text(&s.service)
                    .show_ui(ui, |ui| {
                        for (name, url) in STREAM_SERVICES {
                            if ui.selectable_label(s.service == *name, *name).clicked() {
                                s.service = name.to_string();
                                if !url.is_empty() {
                                    s.server = url.to_string();
                                }
                            }
                        }
                    })
                    .response
                    .accessible_name("Stream service");
                ui.end_row();
                focus_row_label(ui, "stream.server", "Server", focus.as_deref());
                full_width_text(ui, &mut s.server).accessible_name("Stream server");
                ui.end_row();
                focus_row_label(ui, "stream.key", "Stream key", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut s.key)
                            .password(!self.show_key)
                            .desired_width(330.0),
                    )
                    .accessible_name("Stream key");
                    ui.toggle_value(&mut self.show_key, "Show")
                        .accessible_name("Show stream key");
                });
                ui.end_row();
                focus_row_label(
                    ui,
                    "stream.audio_bitrate_kbps",
                    "Audio bitrate",
                    focus.as_deref(),
                );
                ui.add(
                    DragValue::new(&mut s.audio_bitrate_kbps)
                        .range(64..=320)
                        .suffix(" kbps"),
                )
                .accessible_name("Stream audio bitrate");
                ui.end_row();
                focus_row_label(ui, "stream.audio_track", "Audio track", focus.as_deref());
                ComboBox::from_id_salt("strack")
                    .selected_text(format!("Track {}", s.audio_track + 1))
                    .show_ui(ui, |ui| {
                        for t in 0..6 {
                            ui.selectable_value(&mut s.audio_track, t, format!("Track {}", t + 1));
                        }
                    })
                    .response
                    .accessible_name("Stream audio track");
                ui.end_row();
                hint_row(
                    ui,
                    "RTMP/RTMPS, SRT (srt://…) and WHIP (https://…) are supported.",
                );
            });
        section(ui, "Video encoder");
        encoder_editor(
            ui,
            "stream_enc",
            "stream.encoder",
            &mut s.encoder,
            probe,
            focus.as_deref(),
        );

        section(ui, "Output");
        self.output_mode_control(ui, focus.as_deref());

        section(ui, "Additional destinations (multistream)");
        ui.label(RichText::new("Each destination starts with Start Streaming and has its own canvas, encoder and bitrate. Leave the main server empty to stream only to these.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        let output_mode = self.draft.output;
        let has_vertical = self.draft.video.vertical.is_some();
        // The canvas selector is shown only where the choice can actually differ: `Vertical` derives
        // every destination's canvas from the mode, and without a vertical canvas there is only one
        // canvas to stream. Either way a second control would be a value the user cannot change
        // (or one that silently disagrees with Output above).
        let canvas_selectable = output_mode != OutputMode::Vertical && has_vertical;
        if !canvas_selectable {
            ui.label(
                RichText::new(if output_mode == OutputMode::Vertical {
                    "Every destination streams the vertical canvas; the per-destination canvas is \
                     set by Output above."
                } else {
                    "Every destination streams the landscape canvas. Turn on the vertical canvas in \
                     Video → Canvas to give a destination the 9:16 one."
                })
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
        }
        let mut remove = None;
        for (i, d) in self.draft.destinations.iter_mut().enumerate() {
            ui.push_id(("dest", i), |ui| {
                theme::card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        ui.checkbox(&mut d.enabled, "")
                            .accessible_name(format!("Destination {} enabled", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(160.0))
                            .accessible_name(format!("Destination {} name", i + 1));
                        if canvas_selectable {
                            ComboBox::from_id_salt("canvas").selected_text(match d.canvas { Canvas::Main => "Main canvas", Canvas::Vertical => "Vertical canvas" }).show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.canvas, Canvas::Main, "Main canvas");
                                ui.selectable_value(&mut d.canvas, Canvas::Vertical, "Vertical canvas");
                            }).response.accessible_name(format!("Destination {} canvas", i + 1));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, "✖", &format!("Remove destination {}", i + 1), true) {
                                remove = Some(i);
                            }
                        });
                    });
                    if d.canvas == Canvas::Vertical && !has_vertical {
                        ui.colored_label(theme::warn(), "Turn on the vertical canvas in Settings > Video.");
                    }
                    ui.checkbox(&mut d.ask_each_time, "Ask for server and key each time I go live (TikTok issues new ones per session)")
                        .accessible_name(format!("Destination {} ask for server and key each time", i + 1));
                    if !d.ask_each_time {
                        ui.add(egui::TextEdit::singleline(&mut d.server).hint_text("Server URL").desired_width(f32::INFINITY))
                            .accessible_name(format!("Destination {} server", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut d.key).hint_text("Stream key").password(true).desired_width(f32::INFINITY))
                            .accessible_name(format!("Destination {} stream key", i + 1));
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        crate::widgets::row_label(ui, "Output");
                        ui.add(DragValue::new(&mut d.output_width).range(0..=7680))
                            .accessible_name(format!("Destination {} output width", i + 1));
                        ui.label("×");
                        ui.add(DragValue::new(&mut d.output_height).range(0..=7680))
                            .accessible_name(format!("Destination {} output height", i + 1));
                        ui.label(RichText::new("0 = canvas size").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        label_cell(ui, "Audio");
                        ui.add(DragValue::new(&mut d.audio_bitrate_kbps).range(64..=320).suffix(" kbps"))
                            .accessible_name(format!("Destination {} audio bitrate", i + 1));
                    });
                    egui::CollapsingHeader::new("Encoder").id_salt("enc").show(ui, |ui| {
                        encoder_editor(
                            ui,
                            &format!("dest_enc{i}"),
                            &format!("destinations.{i}.encoder"),
                            &mut d.encoder,
                            probe,
                            focus.as_deref(),
                        );
                    });
                });
            });
        }
        if let Some(i) = remove {
            self.draft.destinations.remove(i);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            if button(
                ui,
                "+ Add destination",
                Btn::Secondary,
                true,
                theme::control_height(),
                None,
            ) {
                self.draft
                    .destinations
                    .push(ferrous_core::StreamDestination {
                        name: format!("Destination {}", self.draft.destinations.len() + 1),
                        ..Default::default()
                    });
            }
            if button(
                ui,
                "+ TikTok LIVE (vertical)",
                Btn::Secondary,
                true,
                theme::control_height(),
                None,
            ) {
                let enc = match probe {
                    ProbeState::Done(p) => ferrous_encode::autoconfig::pick_encoder(
                        &p.working,
                        ferrous_encode::autoconfig::Goal::Streaming,
                    )
                    .map(|e| e.name)
                    .unwrap_or("libx264"),
                    _ => "libx264",
                };
                self.draft
                    .destinations
                    .push(ferrous_core::StreamDestination::tiktok(enc));
                if self.draft.video.vertical.is_none() {
                    self.draft.video.vertical = Some((1080, 1920));
                }
            }
        });
    }

    /// Recording has no canvas control of its own: Output mode on Stream decides it, and this row
    /// says what that means instead of offering a second value that could disagree. The action
    /// opens the one control.
    fn recording_follows(&mut self, ui: &mut egui::Ui) {
        let mode = self.draft.output;
        let mut open_stream = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            label_cell(ui, "Recording follows");
            ui.label(
                RichText::new(output_mode_name(mode))
                    .font(theme::font_ui(theme::TYPE_BODY))
                    .color(theme::text()),
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(CONTROL_X);
            open_stream = link_button(
                ui,
                "Change in Stream",
                Some("Opens Stream → Output, the one place this is set."),
            );
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(CONTROL_X);
            ui.add(
                egui::Label::new(
                    RichText::new(match mode {
                        OutputMode::Landscape => {
                            "One 16:9 file, from the same canvas the stream uses."
                        }
                        OutputMode::Vertical => {
                            "One 9:16 file; the horizontal canvas is not recorded."
                        }
                        OutputMode::Both => {
                            "Two files: the 16:9 recording and its 9:16 companion, in two encoder \
                             sessions."
                        }
                    })
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                )
                .wrap(),
            );
        });
        if open_stream {
            self.tab = Tab::Stream;
            self.sub = 0;
            self.search.clear();
            ui.ctx().request_repaint();
        }
    }

    /// Recording, split into the three sections its sub-nav declares: the file, the encoder it
    /// shares with Stream, and the replay buffer. No control is lost or duplicated.
    fn record_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        let focus = self.pending_field_path();
        self.recording_follows(ui);
        match self.sub {
            1 => {
                crate::presets_ui::quick_row(ui, &mut self.presets, &mut self.draft, probe);
                let r = &mut self.draft.record;
                let same = ui.checkbox(&mut r.same_as_stream, "Use the streaming encoder settings");
                focus_mark(ui, same, "record.same_as_stream", focus.as_deref());
                if !r.same_as_stream {
                    encoder_editor(
                        ui,
                        "rec_enc",
                        "record.encoder",
                        &mut r.encoder,
                        probe,
                        focus.as_deref(),
                    );
                }
                ui.add_space(theme::SPACE_XS);
                ui.label(
                    RichText::new(
                        "The encoder Recording shares with Stream. Service, server and key are on the Stream page.",
                    )
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                );
            }
            2 => {
                let has_vertical = self.draft.video.vertical.is_some();
                let rp = &mut self.draft.replay;
                if has_vertical {
                    let response = ui.checkbox(
                        &mut rp.vertical_too,
                        "Also save a vertical (9:16) clip, ready to post",
                    );
                    focus_mark(ui, response, "replay.vertical_too", focus.as_deref());
                    ui.add_space(theme::SPACE_XS);
                }
                egui::Grid::new("rec_replay")
                    .num_columns(2)
                    .spacing([theme::SPACE_L, theme::SPACE_S])
                    .show(ui, |ui| {
                        focus_row_label(ui, "replay.seconds", "Keep the last", focus.as_deref());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            ui.add(
                                DragValue::new(&mut rp.seconds)
                                    .range(5..=600)
                                    .suffix(" s"),
                            )
                            .accessible_name("Replay buffer length");
                            let combo = ComboBox::from_id_salt("rpfmt")
                                .selected_text(rp.format.label())
                                .show_ui(ui, |ui| {
                                    for f in [
                                        RecordingFormat::Mkv,
                                        RecordingFormat::Mp4,
                                        RecordingFormat::Mov,
                                    ] {
                                        ui.selectable_value(&mut rp.format, f, f.label());
                                    }
                                });
                            let combo_response =
                                combo.response.accessible_name("Replay clip format");
                            focus_mark(ui, combo_response, "replay.format", focus.as_deref());
                        });
                        ui.end_row();
                        hint_row(
                            ui,
                            "The buffer keeps this much video in memory, ready to save with the replay hotkey.",
                        );
                    });
            }
            _ => {
                let r = &mut self.draft.record;
                egui::Grid::new("rec")
                    .num_columns(2)
                    .spacing([theme::SPACE_L, theme::SPACE_S])
                    .show(ui, |ui| {
                        focus_row_label(ui, "record.folder", "Folder", focus.as_deref());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            let mut folder = r.folder.display().to_string();
                            if ui
                                .add(egui::TextEdit::singleline(&mut folder).desired_width(330.0))
                                .accessible_name("Recording folder")
                                .changed()
                            {
                                r.folder = folder.into();
                            }
                            if button(
                                ui,
                                "Browse…",
                                Btn::Secondary,
                                true,
                                theme::control_height_compact(),
                                None,
                            ) {
                                if let Some(dir) = rfd::FileDialog::new()
                                    .set_directory(&r.folder)
                                    .pick_folder()
                                {
                                    r.folder = dir;
                                }
                            }
                        });
                        ui.end_row();
                        focus_row_label(
                            ui,
                            "record.filename_format",
                            "File name",
                            focus.as_deref(),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut r.filename_format).desired_width(220.0),
                        )
                        .on_hover_text("strftime format, e.g. %Y-%m-%d %H-%M-%S")
                        .accessible_name("File name format");
                        ui.end_row();
                        focus_row_label(ui, "record.format", "Format", focus.as_deref());
                        ComboBox::from_id_salt("fmt")
                            .selected_text(r.format.label())
                            .show_ui(ui, |ui| {
                                for f in RecordingFormat::ALL {
                                    ui.selectable_value(&mut r.format, f, f.label());
                                }
                            })
                            .response
                            .accessible_name("Recording format");
                        ui.end_row();
                        focus_text(ui, "record.audio_codec", "Audio codec", focus.as_deref());
                        let opus_ok = matches!(probe, ProbeState::Done(p) if p.audio.opus);
                        ComboBox::from_id_salt("acodec")
                            .selected_text(r.audio_codec.label())
                            .show_ui(ui, |ui| {
                                for c in AudioCodec::ALL {
                                    let enabled = c != AudioCodec::Opus
                                        || opus_ok
                                        || !matches!(probe, ProbeState::Done(_));
                                    ui.add_enabled_ui(enabled, |ui| {
                                        ui.selectable_value(&mut r.audio_codec, c, c.label());
                                    });
                                }
                            })
                            .response
                            .accessible_name("Recording audio codec");
                        ui.end_row();
                        if matches!(r.audio_codec, AudioCodec::Aac | AudioCodec::Opus) {
                            focus_row_label(
                                ui,
                                "record.audio_bitrate_kbps",
                                "Audio bitrate",
                                focus.as_deref(),
                            );
                            ui.add(
                                DragValue::new(&mut r.audio_bitrate_kbps)
                                    .range(64..=512)
                                    .suffix(" kbps"),
                            )
                            .accessible_name("Recording audio bitrate");
                            ui.end_row();
                        }
                        focus_row_label(
                            ui,
                            "record.audio_tracks",
                            "Audio tracks",
                            focus.as_deref(),
                        );
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                            for t in 0..6 {
                                let mut on = r.audio_tracks & (1 << t) != 0;
                                let response = ui
                                    .checkbox(&mut on, format!("{}", t + 1))
                                    .accessible_name(format!("Audio track {}", t + 1));
                                if response.changed() {
                                    r.audio_tracks ^= 1 << t;
                                    if r.audio_tracks == 0 {
                                        r.audio_tracks = 1;
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    });
                if matches!(r.format, RecordingFormat::Mp4 | RecordingFormat::Mov) {
                    ui.add_space(theme::SPACE_XS);
                    ui.label(
                        RichText::new("⚠ MP4/MOV files are unreadable if the app crashes mid-recording. MKV or fragmented MP4 are safer.")
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::warn()),
                    );
                }
            }
        }
    }

    /// Video, split into the four sections its sub-nav declares. Each one is a normal field grid;
    /// moving between them never changes the label column or the control column.
    fn video_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        const PRESETS: &[(u32, u32)] = &[
            (3840, 2160),
            (2560, 1440),
            (1920, 1080),
            (1600, 900),
            (1280, 720),
            (854, 480),
        ];
        match self.sub {
            1 => self.video_output(ui, focus.as_deref(), PRESETS),
            2 => self.video_compositor(ui, focus.as_deref()),
            3 => self.video_performance(ui, focus.as_deref()),
            _ => self.video_canvas(ui, focus.as_deref(), PRESETS),
        }
        // Encoders want even dimensions for 4:2:0 chroma.
        self.draft.video.output_width &= !1;
        self.draft.video.output_height &= !1;
        if self.sub == 0 {
            ui.add_space(theme::SPACE_S);
            // Is this canvas something the machine can actually keep up with? The model's own
            // sentence, beside the numbers it is about. It never blocks Apply.
            self.capability_warning(ui);
        }
        ui.add_space(theme::SPACE_S);
        self.recommended_card(ui);
    }

    fn video_canvas(&mut self, ui: &mut egui::Ui, focus: Option<&str>, presets: &[(u32, u32)]) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_canvas")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "video.base_width",
                    "Base (canvas) resolution",
                    focus,
                );
                res_picker(
                    ui,
                    "base",
                    "Canvas resolution",
                    &mut v.base_width,
                    &mut v.base_height,
                    presets,
                );
                ui.end_row();
                focus_row_label(ui, "video.fps", "Frame rate", focus);
                ComboBox::from_id_salt("fps")
                    .selected_text(format!("{} fps", v.fps))
                    .show_ui(ui, |ui| {
                        for f in [24, 25, 30, 48, 50, 60, 120, 144] {
                            ui.selectable_value(&mut v.fps, f, format!("{f} fps"));
                        }
                    })
                    .response
                    .accessible_name("Frame rate");
                ui.end_row();
                focus_row_label(ui, "video.vertical", "Vertical canvas", focus);
                ui.horizontal(|ui| {
                    let mut on = v.vertical.is_some();
                    if ui
                        .checkbox(&mut on, "For TikTok / Shorts / Reels")
                        .changed()
                    {
                        v.vertical = on.then_some((1080, 1920));
                    }
                    if let Some((w, h)) = &mut v.vertical {
                        ui.add(DragValue::new(w).range(240..=2160))
                            .accessible_name("Vertical canvas width");
                        ui.label("×");
                        ui.add(DragValue::new(h).range(426..=3840))
                            .accessible_name("Vertical canvas height");
                        for (pw, ph) in [(1080, 1920), (720, 1280)] {
                            if button(
                                ui,
                                &format!("{pw}×{ph}"),
                                Btn::Secondary,
                                true,
                                theme::control_height_compact(),
                                None,
                            ) {
                                *w = pw;
                                *h = ph;
                            }
                        }
                    }
                });
                ui.end_row();
                hint_row(
                    ui,
                    "The canvas everything is composed on. Sources keep their positions when it changes.",
                );
            });
    }

    fn video_output(&mut self, ui: &mut egui::Ui, focus: Option<&str>, presets: &[(u32, u32)]) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_output")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "video.output_width",
                    "Output (scaled) resolution",
                    focus,
                );
                res_picker(
                    ui,
                    "out",
                    "Output resolution",
                    &mut v.output_width,
                    &mut v.output_height,
                    presets,
                );
                ui.end_row();
                hint_row(
                    ui,
                    "The size encoders receive. Same as the canvas unless you scale it.",
                );
            });
        if v.base_width == v.output_width && v.base_height == v.output_height {
            ui.add_space(theme::SPACE_XS);
            ui.label(
                RichText::new("Same as canvas.")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::faint()),
            );
        }
    }

    fn video_compositor(&mut self, ui: &mut egui::Ui, focus: Option<&str>) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_compositor")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "video.renderer", "Compositor", focus);
                ComboBox::from_id_salt("renderer")
                    .selected_text(match v.renderer {
                        RendererMode::Auto => "GPU (fall back to CPU)",
                        RendererMode::Cpu => "CPU only",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut v.renderer,
                            RendererMode::Auto,
                            "GPU (fall back to CPU)",
                        );
                        ui.selectable_value(&mut v.renderer, RendererMode::Cpu, "CPU only");
                    })
                    .response
                    .accessible_name("Compositor");
                ui.end_row();
                hint_row(
                    ui,
                    "GPU is the measured zero-copy path; CPU is the fallback for machines without a usable adapter.",
                );
            });
    }

    fn video_performance(&mut self, ui: &mut egui::Ui, focus: Option<&str>) {
        let v = &mut self.draft.video;
        egui::Grid::new("video_advanced")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "cpu_mode", "CPU placement (X3D)", focus);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Auto,
                            "Auto (while a game is focused)",
                        )
                        .accessible_name("CPU placement: Auto (while a game is focused)");
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Always,
                            "Always",
                        )
                        .accessible_name("CPU placement: Always");
                        ui.selectable_value(
                            &mut self.draft.cpu_mode,
                            ferrous_core::cpu::CpuMode::Off,
                            "Off",
                        )
                        .accessible_name("CPU placement: Off");
                    });
                    ui.label(
                        RichText::new(
                            "Auto keeps Ferrous's threads on the CCD without the extra 3D \
                             V-Cache while a fullscreen game is focused, leaving the cache \
                             CCD to the game. Always splits whenever the CPU has that layout; \
                             Off leaves affinity alone (normally all cores). Changes apply immediately.",
                        )
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                    );
                    match ferrous_core::cpu::describe() {
                        Some(text) => {
                            ui.label(
                                RichText::new(format!("Detected: {text}"))
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::faint()),
                            );
                        }
                        None => {
                            ui.label(
                                RichText::new("No dual-cache X3D CPU detected; all cores are used.")
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::faint()),
                            );
                        }
                    }
                });
                ui.end_row();
                crate::widgets::row_label(ui, "GPU priority");
                let gpu_priority = ui.checkbox(&mut v.gpu_priority, "Schedule Ferrous Studio's GPU work ahead of other programs")
                    .on_hover_text(GPU_PRIORITY_TIP);
                focus_mark(ui, gpu_priority, "video.gpu_priority", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "Zero-copy encoding");
                let zero_copy = ui.checkbox(&mut v.zero_copy_encoding, "Encode on the GPU without copying frames (NVIDIA)")
                    .on_hover_text("Recording, streaming and the replay buffer encode with NVENC inside Ferrous Studio, straight from the picture on the graphics card, the way OBS does; FFmpeg only writes the file or sends the stream. Much less CPU and memory traffic. Used with NVIDIA encoders on the GPU renderer; anything else, or any problem starting it, uses the FFmpeg path automatically. Turn off if a recording misbehaves. Applies to the next recording or stream.");
                focus_mark(ui, zero_copy, "video.zero_copy_encoding", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "Link pictures");
                let link_frames = ui.checkbox(&mut v.gpu_link_frames, "Keep Ferrous Link pictures on the GPU (experimental)")
                    .on_hover_text(GPU_LINK_FRAMES_TIP);
                focus_mark(ui, link_frames, "video.gpu_link_frames", focus);
                ui.end_row();
                crate::widgets::row_label(ui, "GPU preview");
                let gpu_preview = ui.checkbox(&mut v.gpu_preview, "Show the preview straight from the GPU (experimental)")
                    .on_hover_text("The window and the renderer share one graphics device, so the preview is drawn where the window shows it and never copied to system memory, as in OBS. Turn off if the preview looks wrong or the window misbehaves. Takes effect on restart.");
                focus_mark(ui, gpu_preview, "video.gpu_preview", focus);
                ui.end_row();
            });
    }

    /// The recommended encoder pair for this machine. `Settings::restore_recommended` decides what
    /// moves (only values still at the portable default); this only asks it.
    fn recommended_card(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Recommended for this machine")
                        .font(theme::font_display(theme::TYPE_BODY)),
                );
                self.reset_button(ui);
            });
            let pending = if self.facts.adapter.is_empty() {
                "The hardware probe has not reported this PC yet.".to_string()
            } else {
                let changes = reset_changes(&self.draft, &self.facts);
                if changes.is_empty() {
                    "Nothing to reset: every recommended field is already at this machine's \
                     recommendation or a value you chose."
                        .to_string()
                } else {
                    format!(
                        "Would set {} \u{2014} a value you chose is never touched, and the pending \
                         changes above show exactly what will change.",
                        changes.join(", ")
                    )
                }
            };
            ui.label(
                RichText::new(pending)
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
            );
        });
    }

    /// The header's answer to "am I on the right path?": how many of the machine-dependent settings
    /// the draft has moved away from the recommendation, with the list on hover and the reset
    /// button beside it. Absent when the draft is on the recommendation (or the PC is not known).
    fn recommended_bar(&mut self, ui: &mut egui::Ui) {
        if self.facts.adapter.is_empty() {
            return;
        }
        let rows = recommended_diff_rows(&self.draft, &self.facts);
        if rows.is_empty() {
            return;
        }
        ui.add_space(theme::SPACE_XS);
        // The Video page also draws the "Recommended for this machine" card, which names what
        // the reset would change and owns the action. There, this strip is state only, so the
        // page has one reset affordance rather than two framings of the same one.
        let card_on_page = self.tab == Tab::Video;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            let label = ui.label(
                RichText::new(recommended_summary(rows.len()))
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::accent2()),
            );
            let mut hover = String::from("Different from what this machine is recommended:\n");
            for (path, current, wanted) in &rows {
                hover.push_str(&format!(
                    "\u{2022} {path}: {current} (recommended {wanted})\n"
                ));
            }
            if !card_on_page {
                hover.push_str(
                    "\nReset to recommended fills in the settings still at their default; a value \
                     you chose stays.",
                );
            }
            label.on_hover_text(hover);
            if !card_on_page {
                self.reset_button(ui);
            }
        });
    }

    /// The capability warning rows for the draft's canvas and output. Nothing is shown while the
    /// adapter is unknown, and nothing blocks Apply.
    fn capability_warning(&mut self, ui: &mut egui::Ui) {
        let warnings = capability_warnings(&self.draft, &self.facts);
        let width = ui.available_width();
        // Reserve two short lines even with nothing to say: the verdict is recomputed from the
        // draft every frame, and typing a size must not move the recommended card below it.
        let slot_h = LINE_H * 2.0 + theme::SPACE_XS;
        ui.allocate_ui_with_layout(
            egui::vec2(width, slot_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                for warning in warnings {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("\u{26a0}").color(theme::warn()));
                        let sentence = ui.add(
                            egui::Label::new(
                                RichText::new(&warning.sentence)
                                    .font(theme::font_ui(theme::TYPE_MICRO))
                                    .color(theme::warn()),
                            )
                            .wrap(),
                        );
                        sentence.on_hover_text(&warning.detail);
                        let details = ui.label(
                            RichText::new("Details")
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted())
                                .underline(),
                        );
                        details.on_hover_text(&warning.detail);
                        // The model's reason names the evidence file; this opens the page that
                        // holds the whole matrix and every source.
                        ui.hyperlink_to(
                            RichText::new("evidence")
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                            CAPABILITY_DOC_URL,
                        );
                    });
                }
            },
        );
    }

    /// The one recommended action: `Settings::restore_recommended` on the draft. Disabled, with the
    /// reason in its hover, when the machine is unknown or there is nothing left at the default.
    fn reset_button(&mut self, ui: &mut egui::Ui) -> bool {
        let known = !self.facts.adapter.is_empty();
        let pending = if known {
            reset_changes(&self.draft, &self.facts)
        } else {
            Vec::new()
        };
        let clicked = button(
            ui,
            "Reset to recommended",
            Btn::Secondary,
            reset_enabled(&self.draft, &self.facts),
            theme::control_height_compact(),
            Some(reset_hover(known, &pending)),
        );
        if clicked {
            let changed = reset_to_recommended(&mut self.draft, &self.facts);
            log::info!(
                "settings: restored the recommended encoder settings ({})",
                if changed.is_empty() {
                    "nothing to change".to_string()
                } else {
                    changed.join(", ")
                }
            );
            return true;
        }
        false
    }

    fn audio_tab(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        let a = &mut self.draft.audio;
        egui::Grid::new("audio")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(
                    ui,
                    "audio.desktop_device",
                    "Desktop audio",
                    focus.as_deref(),
                );
                ui.horizontal(|ui| {
                    let enabled = ui
                        .checkbox(&mut a.desktop_enabled, "")
                        .accessible_name("Desktop audio enabled");
                    focus_mark(ui, enabled, "audio.desktop_enabled", focus.as_deref());
                    device_picker(
                        ui,
                        "desk",
                        "Desktop audio device",
                        &mut a.desktop_device,
                        &self.outputs,
                    );
                });
                ui.end_row();
                focus_row_label(ui, "audio.mic_device", "Microphone", focus.as_deref());
                ui.horizontal(|ui| {
                    let enabled = ui
                        .checkbox(&mut a.mic_enabled, "")
                        .accessible_name("Microphone enabled");
                    focus_mark(ui, enabled, "audio.mic_enabled", focus.as_deref());
                    device_picker(
                        ui,
                        "mic",
                        "Microphone device",
                        &mut a.mic_device,
                        &self.inputs,
                    );
                });
                ui.end_row();
                focus_row_label(
                    ui,
                    "audio.monitor_device",
                    "Monitoring device",
                    focus.as_deref(),
                );
                device_picker(
                    ui,
                    "mondev",
                    "Monitoring device",
                    &mut a.monitor_device,
                    &self.outputs,
                );
                ui.end_row();
            });
        ui.label(
            RichText::new(
                "Desktop audio is captured with WASAPI loopback from the chosen output device.",
            )
            .font(theme::font_ui(theme::TYPE_MICRO))
            .color(theme::muted()),
        );
        self.goxlr_section(ui);
    }

    /// The GoXLR setup control: offers to add its channels when one is detected and not already
    /// configured, or to remove them when it's configured, so the feature only ever shows up on a
    /// PC that actually has a GoXLR plugged in.
    fn goxlr_section(&mut self, ui: &mut egui::Ui) {
        let configured = self
            .draft
            .audio
            .extra_inputs
            .iter()
            .any(|e| e.group.as_deref() == Some("GoXLR"));
        if !configured && self.goxlr.is_none() {
            return;
        }
        section(ui, "GoXLR");
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            if self.goxlr.is_none() {
                ui.label(
                    RichText::new("not detected")
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
            } else if let Some(d) = &self.goxlr {
                ui.label(
                    RichText::new(if d.mini {
                        "GoXLR Mini detected"
                    } else {
                        "GoXLR detected"
                    })
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
                );
            }
        });
        if configured {
            ui.label(
                RichText::new(
                    "Its channels are in the Audio Mixer as a collapsible \"GoXLR\" group.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
            if button(
                ui,
                "Remove GoXLR channels",
                Btn::Secondary,
                true,
                theme::control_height_compact(),
                None,
            ) {
                self.draft
                    .audio
                    .extra_inputs
                    .retain(|e| e.group.as_deref() != Some("GoXLR"));
            }
        } else if let Some(d) = self.goxlr.clone() {
            ui.label(RichText::new("Adds System, Game, Chat, Music, Sample and the Chat Mic as their own mixer channels, grouped together.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
            if button(
                ui,
                "Set up my GoXLR",
                Btn::Secondary,
                true,
                theme::control_height_compact(),
                None,
            ) {
                let mut chans = ferrous_audio::goxlr::build_channels(&d);
                self.draft.audio.extra_inputs.append(&mut chans);
            }
        }
    }

    fn link_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) {
        use ferrous_core::{LinkCodec, LinkSourceTarget};
        let link_ports = self.link_ports.clone();
        ui.label(RichText::new("Send this PC's video and audio to another Ferrous Studio on your network (e.g. gaming PC → streaming PC). Receivers add an \"Ferrous Link\" source.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        ui.label(RichText::new("CPU placement for all of Ferrous is in Settings → Video → Advanced rendering (X3D CPUs).").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        ui.label(RichText::new("The hardware codec holds an unchanged picture instead of re-encoding it, so a static scene costs almost no GPU.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
        let scenes = self.scenes.clone();
        let hw: Vec<String> = match probe {
            ProbeState::Done(p) => p
                .working
                .iter()
                .filter(|e| e.codec != ferrous_encode::Codec::Av1)
                .map(|e| e.name.to_string())
                .collect(),
            _ => vec!["libx264".into()],
        };
        let mut remove = None;
        for (i, l) in self.draft.links.iter_mut().enumerate() {
            ui.push_id(("link", i), |ui| {
                crate::theme::card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                        ui.checkbox(&mut l.enabled, "")
                            .accessible_name(format!("Ferrous Link {} enabled", i + 1));
                        ui.add(egui::TextEdit::singleline(&mut l.name).desired_width(180.0))
                            .accessible_name(format!("Ferrous Link {} name", i + 1));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(
                                ui,
                                "✖",
                                &format!("Remove Ferrous Link output {}", i + 1),
                                true,
                            ) {
                                remove = Some(i);
                            }
                        });
                    });
                    egui::Grid::new("lg").num_columns(2).spacing([theme::SPACE_L, theme::SPACE_S]).show(ui, |ui| {
                        label_cell(ui, "Send");
                        let label = match &l.target {
                            LinkSourceTarget::Program => "Program output".to_string(),
                            LinkSourceTarget::Scene { name } => format!("Scene: {name}"),
                            LinkSourceTarget::Source { name } => format!("Source: {name}"),
                        };
                        ComboBox::from_id_salt("tgt").selected_text(label).width(240.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut l.target, LinkSourceTarget::Program, "Program output");
                            for (n, items) in &scenes {
                                ui.selectable_value(&mut l.target, LinkSourceTarget::Scene { name: n.clone() }, format!("Scene: {n}"));
                                for it in items {
                                    ui.selectable_value(&mut l.target, LinkSourceTarget::Source { name: it.clone() }, format!("    Source: {it}"));
                                }
                            }
                        }).response.accessible_name(format!("Ferrous Link {} source", i + 1));
                        ui.end_row();
                        label_cell(ui, "Codec");
                        ui.horizontal(|ui| {
                            let is = |c: &LinkCodec, k: u8| matches!((c, k), (LinkCodec::Jpeg { .. }, 0) | (LinkCodec::Lossless, 1) | (LinkCodec::Hardware { .. }, 2));
                            if ui.selectable_label(is(&l.codec, 0), "JPEG (lowest latency)").clicked() && !is(&l.codec, 0) {
                                l.codec = LinkCodec::Jpeg { quality: 92, full_chroma: false };
                            }
                            if ui.selectable_label(is(&l.codec, 1), "Lossless + alpha").clicked() {
                                l.codec = LinkCodec::Lossless;
                            }
                            if ui.selectable_label(is(&l.codec, 2), "Hardware (lowest bandwidth)").clicked() && !is(&l.codec, 2) {
                                l.codec = LinkCodec::Hardware { encoder: hw.first().cloned().unwrap_or("libx264".into()), bitrate_kbps: 20_000, preset: 6 };
                            }
                        });
                        ui.end_row();
                        match &mut l.codec {
                            LinkCodec::Jpeg { quality, full_chroma } => {
                                label_cell(ui, "Quality");
                                ui.horizontal(|ui| {
                                    ui.add(egui::Slider::new(quality, 30..=100))
                                        .accessible_name(format!(
                                            "Ferrous Link {} JPEG quality",
                                            i + 1
                                        ));
                                    ui.checkbox(full_chroma, "Full colour detail")
                                        .accessible_name(format!(
                                            "Ferrous Link {} full colour detail",
                                            i + 1
                                        ))
                                        .on_hover_text(
                                        "Keeps colour at full resolution (4:4:4): sharper coloured text, HUD and thin lines, but about twice the CPU work and more bandwidth. Off sends colour at quarter resolution, like obs-teleport.",
                                    );
                                });
                                ui.end_row();
                                hint_row_wrapped(
                                    ui,
                                    "Recommended on a wired network: works like obs-teleport \
                                     (whole-frame JPEG on several cores, paced playback). Needs \
                                     roughly 150–600 Mbps at 1080p–1440p60. Auto CPU placement keeps \
                                     the workers off the X3D cores; on Wi-Fi, use Hardware.",
                                );
                            }
                            LinkCodec::Hardware { encoder, bitrate_kbps, preset } => {
                                label_cell(ui, "Encoder");
                                ui.horizontal(|ui| {
                                    ComboBox::from_id_salt("lenc").selected_text(encoder.clone()).show_ui(ui, |ui| {
                                        for e in &hw {
                                            ui.selectable_value(encoder, e.clone(), e);
                                        }
                                    }).response.accessible_name(format!("Ferrous Link {} hardware encoder", i + 1));
                                    ui.add(DragValue::new(bitrate_kbps).range(1000..=200_000).speed(100).suffix(" kbps"))
                                        .accessible_name(format!("Ferrous Link {} hardware bitrate", i + 1));
                                });
                                ui.end_row();
                                label_cell(ui, "Preset");
                                ui.horizontal(|ui| {
                                    ui.add_enabled_ui(encoder.contains("nvenc"), |ui| {
                                        const NAMES: [&str; 7] = ["P1 (fastest)", "P2", "P3", "P4 (balanced)", "P5", "P6 (recommended)", "P7 (best quality)"];
                                        let current = NAMES[(*preset).clamp(1, 7) as usize - 1];
                                        ComboBox::from_id_salt("lpreset").selected_text(current).show_ui(ui, |ui| {
                                            for (i, n) in NAMES.iter().enumerate() {
                                                ui.selectable_value(preset, i as u8 + 1, *n);
                                            }
                                        }).response.accessible_name(format!("Ferrous Link {} preset", i + 1));
                                    })
                                    .response
                                    .on_hover_text("NVENC quality preset. Higher = cleaner detail at the same bitrate, but more GPU work per frame. P5 is the usual gaming sweet spot; P7 is for recordings.");
                                    if button(
                                        ui,
                                        "Gaming",
                                        Btn::Ghost,
                                        true,
                                        theme::control_height_compact(),
                                        Some("P5 and 40 Mbps: much less encode work, still excellent at 1440p60."),
                                    ) {
                                        *preset = 5;
                                        *bitrate_kbps = 40_000;
                                    }
                                });
                                ui.end_row();
                                hint_row_wrapped(
                                    ui,
                                    "For Wi-Fi or slower networks: GPU encode on this PC, GPU \
                                     decode on the receiver. 20,000–50,000 kbps looks near-lossless \
                                     at 1080p60; adds a few frames of latency. An unchanged picture \
                                     is held, not re-encoded.",
                                );
                            }
                            LinkCodec::Lossless => {
                                hint_row_wrapped(
                                    ui,
                                    "Exact pixels and transparency, for overlays and mostly-static \
                                     content. Full-screen motion at 1080p60 needs multiple Gbps.",
                                );
                            }
                        }
                        label_cell(ui, "Size / FPS");
                        ui.horizontal(|ui| {
                            ui.add(DragValue::new(&mut l.width).range(0..=7680).prefix("w "))
                                .accessible_name(format!("Ferrous Link {} width", i + 1));
                            ui.add(DragValue::new(&mut l.height).range(0..=4320).prefix("h "))
                                .accessible_name(format!("Ferrous Link {} height", i + 1));
                            ui.add(DragValue::new(&mut l.fps).range(0..=240).prefix("fps "))
                                .accessible_name(format!("Ferrous Link {} frame rate", i + 1));
                            ui.label(RichText::new("0 = same as canvas").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        });
                        ui.end_row();
                        label_cell(ui, "Audio");
                        ui.horizontal(|ui| {
                            crate::widgets::tip(ui.checkbox(&mut l.audio, "Send audio from"), "Send audio from");
                            ComboBox::from_id_salt("ltrack").selected_text(format!("Track {}", l.audio_track + 1)).show_ui(ui, |ui| {
                                for t in 0..6 {
                                    ui.selectable_value(&mut l.audio_track, t, format!("Track {}", t + 1));
                                }
                            }).response.accessible_name(format!("Ferrous Link {} audio track", i + 1));
                        });
                        ui.end_row();
                        label_cell(ui, "Pairing PIN");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut l.pin).desired_width(90.0).hint_text("none"))
                                .accessible_name(format!("Ferrous Link {} pairing PIN", i + 1));
                            ui.label(RichText::new(if l.pin.is_empty() { "Open link (anyone on the network can watch)" } else { "Encrypted; receivers need this PIN" }).font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                        });
                        ui.end_row();
                        label_cell(ui, "Port");
                        ui.add(DragValue::new(&mut l.port).range(0..=65535)).on_hover_text("0 = automatic (47778 or next free)")
                            .accessible_name(format!("Ferrous Link {} port", i + 1));
                        ui.end_row();
                        label_cell(ui, "Receivers use");
                        ui.vertical(|ui| {
                            // The port actually bound, once this output is running.
                            let live = link_ports.iter().find(|(n, _)| *n == l.name).map(|(_, p)| *p);
                            match live {
                                Some(port) => {
                                    let addrs = ferrous_link::discovery::local_addresses();
                                    if addrs.is_empty() {
                                        ui.label(RichText::new("No network adapter is connected.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::warn()));
                                    }
                                    for (adapter, ip, virt) in addrs {
                                        ui.horizontal(|ui| {
                                            let text = format!("{ip}:{port}");
                                            let r = ui.add(egui::Label::new(RichText::new(&text).monospace().color(if virt { theme::muted() } else { theme::text() })).sense(egui::Sense::click()));
                                            if r.on_hover_text("Click to copy").clicked() {
                                                ui.ctx().copy_text(text);
                                            }
                                            ui.label(RichText::new(if virt { format!("{adapter} (virtual — usually not this one)") } else { adapter }).font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                                        });
                                    }
                                    ui.label(RichText::new("Or pick it by name in the receiver's Ferrous Link source.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::muted()));
                                }
                                None => {
                                    ui.label(RichText::new("Not running: enable it and click Apply.").font(theme::font_ui(theme::TYPE_MICRO)).color(theme::warn()));
                                }
                            }
                        });
                        ui.end_row();
                    });
                });
            });
            ui.add_space(theme::SPACE_S);
        }
        if let Some(i) = remove {
            self.draft.links.remove(i);
        }
        if button(
            ui,
            "+ Add Ferrous Link output",
            Btn::Secondary,
            true,
            theme::control_height(),
            None,
        ) {
            let n = self.draft.links.len() + 1;
            self.draft.links.push(ferrous_core::LinkOutputSettings {
                enabled: true,
                name: format!("Ferrous Link {n}"),
                ..Default::default()
            });
        }
    }

    /// Consumes the next key press while a hotkey row is in capture mode. The event is removed from
    /// egui's input so it cannot type into the dialog or trigger the Esc-to-close path.
    fn process_hotkey_capture(&mut self, ui: &mut egui::Ui) {
        let Some(row) = self.hotkey_capture else {
            return;
        };
        let mut pressed = None;
        ui.input_mut(|input| {
            let mut index = 0;
            while index < input.events.len() {
                let is_key = matches!(
                    &input.events[index],
                    egui::Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                );
                if is_key {
                    if let egui::Event::Key { key, modifiers, .. } = input.events.remove(index) {
                        pressed = Some((key, modifiers));
                    }
                    break;
                }
                index += 1;
            }
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        match capture_into(&mut self.draft.hotkeys, row, key, modifiers) {
            CaptureResult::Set(_) | CaptureResult::Cleared | CaptureResult::Cancelled => {
                self.hotkey_capture = None;
                self.hotkey_capture_error = None;
            }
            CaptureResult::PendingModifier => {
                self.hotkey_capture_error =
                    Some("Ctrl, Shift and Alt are modifiers; press a key as well.".into());
            }
            CaptureResult::Refused(reason) => {
                self.hotkey_capture_error = Some(reason);
            }
        }
    }

    fn hotkeys_tab(&mut self, ui: &mut egui::Ui) {
        let issues = hotkey_issues(&self.draft.hotkeys);
        let status = self.hotkey_status.clone();
        let capture = self.hotkey_capture;
        let capture_error = self.hotkey_capture_error.clone();
        let scenes = self.scenes.clone();
        let mut rebind: Option<usize> = None;
        let mut remove: Option<usize> = None;
        let mut cancel = false;

        ui.label(
            RichText::new(
                "Global hotkeys work even while a game has focus. Click Rebind and press the chord; \
                 Esc cancels, Backspace clears.",
            )
            .font(theme::font_ui(theme::TYPE_MICRO))
            .color(theme::muted()),
        );
        for (i, hk) in self.draft.hotkeys.iter_mut().enumerate() {
            let capturing = capture == Some(i);
            let row_error = if capturing {
                capture_error.as_deref()
            } else {
                None
            };
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    if capturing {
                        // The capture box is the focused control: 2 px accent ring, always on,
                        // the same height as a keycap row so the row does not grow.
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(
                                HOTKEY_KEY_W + theme::SPACE_S + HOTKEY_REBIND_W,
                                theme::control_height(),
                            ),
                            egui::Sense::hover(),
                        );
                        let p = ui.painter();
                        let radius = egui::CornerRadius::same(theme::radius_control() as u8);
                        p.rect_filled(rect, radius, theme::selected_fill());
                        p.rect_stroke(
                            rect,
                            radius,
                            egui::Stroke::new(2.0, theme::accent()),
                            egui::StrokeKind::Inside,
                        );
                        p.text(
                            rect.left_center() + egui::vec2(theme::SPACE_M, 0.0),
                            egui::Align2::LEFT_CENTER,
                            "Press a chord…",
                            theme::font_ui(theme::TYPE_BODY),
                            theme::accent(),
                        );
                        p.text(
                            rect.right_center() - egui::vec2(theme::SPACE_M, 0.0),
                            egui::Align2::RIGHT_CENTER,
                            "Esc cancels · Backspace clears",
                            theme::font_ui(theme::TYPE_MICRO),
                            theme::muted(),
                        );
                        if button(
                            ui,
                            "Cancel",
                            Btn::Ghost,
                            true,
                            theme::control_height_compact(),
                            None,
                        ) {
                            cancel = true;
                        }
                    } else {
                        ui.allocate_ui_with_layout(
                            egui::vec2(HOTKEY_KEY_W, theme::control_height()),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                value_pill(ui, &settings_diff::hotkey_value(&hk.keys), false);
                            },
                        );
                        if button_named(
                            ui,
                            "Rebind",
                            Some(&format!("Rebind {}", hk.action.label())),
                            Btn::Ghost,
                            true,
                            theme::control_height_compact(),
                            Some("Click, then press the new chord."),
                        ) {
                            rebind = Some(i);
                        }
                    }
                    ComboBox::from_id_salt("act")
                        .selected_text(hk.action.label())
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for a in ferrous_core::HotkeyAction::all() {
                                let same = std::mem::discriminant(&a)
                                    == std::mem::discriminant(&hk.action);
                                if ui.selectable_label(same, a.label()).clicked() && !same {
                                    hk.action = a;
                                }
                            }
                        })
                        .response
                        .accessible_name(format!("Hotkey {} action", i + 1));
                    match &mut hk.action {
                        ferrous_core::HotkeyAction::SwitchScene { scene } => {
                            ComboBox::from_id_salt("sc")
                                .selected_text(scene.clone())
                                .show_ui(ui, |ui| {
                                    for (n, _) in &scenes {
                                        ui.selectable_value(scene, n.clone(), n);
                                    }
                                })
                                .response
                                .accessible_name("Hotkey scene");
                        }
                        ferrous_core::HotkeyAction::ToggleSourceVisibility { scene, source } => {
                            ComboBox::from_id_salt("sc")
                                .selected_text(scene.clone())
                                .show_ui(ui, |ui| {
                                    for (n, _) in &scenes {
                                        ui.selectable_value(scene, n.clone(), n);
                                    }
                                })
                                .response
                                .accessible_name("Hotkey scene");
                            let items = scenes
                                .iter()
                                .find(|(n, _)| n == scene)
                                .map(|(_, i)| i.clone())
                                .unwrap_or_default();
                            ComboBox::from_id_salt("src")
                                .selected_text(source.clone())
                                .show_ui(ui, |ui| {
                                    for n in &items {
                                        ui.selectable_value(source, n.clone(), n);
                                    }
                                })
                                .response
                                .accessible_name("Hotkey source");
                        }
                        ferrous_core::HotkeyAction::ToggleMute { channel } => {
                            ui.add(egui::TextEdit::singleline(channel).desired_width(110.0))
                                .accessible_name("Hotkey mixer channel");
                        }
                        _ => {}
                    }
                    match hotkey_registered(&status, &hk.action) {
                        Some(true) => crate::widgets::pill(ui, "Registered", theme::ok()),
                        Some(false) => crate::widgets::pill(ui, "Not registered", theme::warn()),
                        None => {
                            egui::Frame::new()
                                .fill(theme::surface())
                                .stroke(egui::Stroke::new(1.0, theme::line_soft()))
                                .corner_radius(egui::CornerRadius::same(
                                    theme::radius_control() as u8
                                ))
                                .inner_margin(egui::Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("state unknown")
                                            .font(theme::font_ui(theme::TYPE_MICRO))
                                            .color(theme::faint()),
                                    );
                                })
                                .response
                                .on_hover_text(
                                    "The dialog cannot see Windows' global registration; app.rs \
                                     reports it here (docs/SETTINGS-HOTKEYS.md §5).",
                                );
                        }
                    }
                    if icon_button(ui, "✖", &format!("Remove hotkey {}", i + 1), true) {
                        remove = Some(i);
                    }
                });
                // A conflict warning sits under its own row, indented to the action column,
                // never in a list at the bottom of the tab.
                for issue in &issues[i] {
                    ui.horizontal(|ui| {
                        ui.add_space(HOTKEY_KEY_W + theme::SPACE_S);
                        ui.label(
                            RichText::new(issue)
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::warn()),
                        );
                    });
                }
                if let Some(error) = row_error {
                    ui.horizontal(|ui| {
                        ui.add_space(HOTKEY_KEY_W + theme::SPACE_S);
                        ui.label(
                            RichText::new(error)
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::warn()),
                        );
                    });
                }
            });
        }
        if cancel {
            self.hotkey_capture = None;
            self.hotkey_capture_error = None;
        }
        if let Some(i) = rebind {
            self.hotkey_capture = Some(i);
            self.hotkey_capture_error = None;
        }
        if let Some(i) = remove {
            self.draft.hotkeys.remove(i);
            if self.hotkey_capture == Some(i) {
                self.hotkey_capture = None;
            }
        }
        if button(
            ui,
            "+ Add hotkey",
            Btn::Secondary,
            true,
            theme::control_height(),
            None,
        ) {
            self.draft.hotkeys.push(ferrous_core::Hotkey {
                keys: String::new(),
                action: ferrous_core::HotkeyAction::ToggleRecording,
            });
        }
        ui.add_space(theme::SPACE_M);
        ui.label(
            RichText::new(
                "Registered means Windows accepted the chord. While the window is hidden (close to \
                 tray) the app does not drain key presses, so a hotkey may not fire; see \
                 docs/APP-TRAY.md.",
            )
            .font(theme::font_ui(theme::TYPE_MICRO))
            .color(theme::faint()),
        );
    }

    /// The theme being picked while the window is open (previewed live).
    pub fn theme_preview(&self) -> Option<(&str, u8, u8)> {
        self.open.then_some((
            self.draft.ui.theme.as_str(),
            self.draft.ui.glass,
            self.draft.ui.motion,
        ))
    }

    fn appearance(&mut self, ui: &mut egui::Ui) {
        let focus = self.pending_field_path();
        section(ui, "Appearance");
        ui.label(
            RichText::new("Pick a style; it previews as you click and is kept when you press OK.")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        );
        ui.add_space(theme::SPACE_S);
        let cell = egui::vec2(210.0, 88.0);
        let per_row = ((ui.available_width() + theme::SPACE_S) / (cell.x + theme::SPACE_S))
            .floor()
            .max(1.0) as usize;
        for row in theme::PALETTES.chunks(per_row) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                for t in row {
                    let (rect, resp) = ui.allocate_exact_size(cell, egui::Sense::click());
                    let chosen = self.draft.ui.theme == t.id;
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            true,
                            chosen,
                            format!("Interface style: {}", t.name),
                        )
                    });
                    let p = ui.painter();
                    // A miniature of the shell: page, a panel with its hairline,
                    // and the accent used for state.
                    p.rect_filled(rect, theme::radius() as u8, t.bg);
                    let panel = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 10.0, rect.top() + 30.0),
                        egui::pos2(rect.right() - 10.0, rect.bottom() - 10.0),
                    );
                    p.rect_filled(panel, t.radius_sm as u8, t.panel);
                    p.rect_stroke(
                        panel,
                        t.radius_sm as u8,
                        egui::Stroke::new(1.0, t.border),
                        egui::StrokeKind::Inside,
                    );
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(panel.left() + 8.0, panel.top() + 9.0),
                        egui::pos2(panel.left() + 56.0, panel.top() + 15.0),
                    );
                    theme::gradient_rect(p, bar, t.accent, t.accent2, 3.0);
                    let dot = egui::pos2(panel.left() + 8.0, panel.bottom() - 12.0);
                    p.circle_filled(dot, 3.0, t.muted);
                    p.text(
                        rect.left_top() + egui::vec2(10.0, 8.0),
                        egui::Align2::LEFT_TOP,
                        t.name,
                        theme::font_display(theme::TYPE_TITLE),
                        t.text,
                    );
                    p.text(
                        egui::pos2(panel.left() + 12.0, panel.bottom() - 14.0),
                        egui::Align2::LEFT_CENTER,
                        t.tagline,
                        theme::font_ui(theme::TYPE_MICRO),
                        t.muted,
                    );
                    p.rect_stroke(
                        rect,
                        theme::radius() as u8,
                        egui::Stroke::new(
                            if chosen { 2.0 } else { 1.0 },
                            if chosen { t.accent } else { t.border },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    if resp.has_focus() {
                        p.rect_stroke(
                            rect,
                            theme::radius() as u8,
                            theme::focus_ring(),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let activated = resp.has_focus()
                        && ui.input(|i| {
                            i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space)
                        });
                    if resp.clicked() || activated {
                        self.draft.ui.theme = t.id.to_string();
                    }
                    let resp = resp.on_hover_text(t.tagline);
                    if chosen {
                        focus_mark(ui, resp, "ui.theme", focus.as_deref());
                    }
                }
            });
            ui.add_space(theme::SPACE_S);
        }
        egui::Grid::new("appearance")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                if self.draft.ui.theme == "glass" {
                    focus_row_label(ui, "ui.glass", "Panel style", focus.as_deref());
                    let name =
                        ["Solid", "Frosted", "Full"][usize::from(self.draft.ui.glass.min(2))];
                    egui::ComboBox::from_id_salt("glass")
                        .selected_text(name)
                        .show_ui(ui, |ui| {
                            for (i, n) in ["Solid", "Frosted", "Full"].iter().enumerate() {
                                ui.selectable_value(&mut self.draft.ui.glass, i as u8, *n);
                            }
                        })
                        .response
                        .accessible_name("Panel style");
                    ui.end_row();
                    hint_row(
                        ui,
                        "Solid is opaque; Frosted and Full let the backdrop glow through. Full \
                         adds the light sheen.",
                    );
                }
                focus_row_label(ui, "ui.max_fps", "Window frame rate", focus.as_deref());
                let label = |v: u32| {
                    if v == 0 {
                        "Unlimited".to_string()
                    } else {
                        format!("{v} fps")
                    }
                };
                egui::ComboBox::from_id_salt("ui_max_fps")
                    .selected_text(label(self.draft.ui.max_fps))
                    .show_ui(ui, |ui| {
                        for v in [30, 60, 120, 144, 240, 0] {
                            ui.selectable_value(&mut self.draft.ui.max_fps, v, label(v));
                        }
                    })
                    .response
                    .accessible_name("Window frame rate");
                ui.end_row();
                hint_row(
                    ui,
                    "The most times a second Ferrous Studio redraws its own window. It doesn't \
                     change your video's frame rate. Lower uses less GPU.",
                );
            });
        section(ui, "Accessibility");
        egui::Grid::new("appearance_a11y")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "ui.ui_scale", "Interface size", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
                    for (label, v) in [
                        ("Small", 0.85),
                        ("Normal", 1.0),
                        ("Large", 1.25),
                        ("Larger", 1.5),
                        ("Huge", 2.0),
                    ] {
                        if ui
                            .selectable_label((self.draft.ui.ui_scale - v).abs() < 0.04, label)
                            .accessible_name(format!("Interface size: {label}"))
                            .clicked()
                        {
                            self.draft.ui.ui_scale = v;
                        }
                    }
                });
                ui.end_row();
                hint_row(
                    ui,
                    "Makes text, buttons and everything else bigger or smaller. Ctrl + / Ctrl − \
                     / Ctrl 0 work anywhere.",
                );
            });
        let high_contrast = ui.checkbox(&mut self.draft.ui.high_contrast, "High-contrast colours").on_hover_text("Black background, white text and strong outlines. Easier on tired or low-vision eyes.");
        focus_mark(ui, high_contrast, "ui.high_contrast", focus.as_deref());
        let meter_patterns = ui.checkbox(&mut self.draft.ui.meter_patterns, "Colour-blind-friendly level meters").on_hover_text("Meters get a hatched pattern in the loud zones and a palette that doesn't rely on red versus green.");
        focus_mark(ui, meter_patterns, "ui.meter_patterns", focus.as_deref());
        section(ui, "Helpers");
        let preflight = ui.checkbox(&mut self.draft.ui.preflight, "Check for problems before recording or streaming").on_hover_text("Looks for a missing stream key, a muted microphone, a full drive and similar, and offers a one-click fix.");
        focus_mark(ui, preflight, "ui.preflight", focus.as_deref());
        ui.add_space(theme::SPACE_XS);
        let mut eric_on = !self.draft.ui.eric_dismissed;
        let eric = ui
            .checkbox(&mut eric_on, "Show Eric's warnings and tips before I go live")
            .on_hover_text("Eric checks the stream settings and points at the one to fix. Blockers always show; the 'Don't show this again' button hides warnings and tips for good.");
        let eric_changed = eric.changed();
        focus_mark(ui, eric, "ui.eric_dismissed", focus.as_deref());
        if eric_changed {
            self.draft.ui.eric_dismissed = !eric_on;
        }
        ui.add_enabled_ui(eric_on, |ui| {
            let animated = ui.checkbox(&mut self.draft.ui.eric_animated, "Animate Eric")
                .on_hover_text("Sway, blinking and the occasional twitch. Off freezes him completely; reduce-motion profiles leave him still but blinking.");
            focus_mark(ui, animated, "ui.eric_animated", focus.as_deref());
            let quips = ui.checkbox(&mut self.draft.ui.eric_quips, "Eric's quips")
                .on_hover_text("A short joke before each plain explanation. Off leaves the plain text only.");
            focus_mark(ui, quips, "ui.eric_quips", focus.as_deref());
        });
        let updates = ui.checkbox(&mut self.draft.ui.check_updates, "Check for updates at startup").on_hover_text("Asks GitHub for the latest release shortly after launch and shows a small notice. Nothing about you or this PC is sent. Help → Check for updates always runs it on demand.");
        focus_mark(ui, updates, "ui.check_updates", focus.as_deref());
        ui.add_space(theme::SPACE_M);
    }

    fn advanced_tab(&mut self, ui: &mut egui::Ui, probe: &ProbeState) -> bool {
        let focus = self.pending_field_path();
        let mut reprobe = false;
        egui::Grid::new("adv")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "ffmpeg_path", "FFmpeg path", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.ffmpeg_path)
                            .hint_text("auto: next to Ferrous Studio.exe, then PATH")
                            .desired_width(330.0),
                    )
                    .accessible_name("FFmpeg path");
                    if button(
                        ui,
                        "Browse…",
                        Btn::Secondary,
                        true,
                        theme::control_height_compact(),
                        None,
                    ) {
                        if let Some(f) = rfd::FileDialog::new()
                            .add_filter("ffmpeg", &["exe"])
                            .pick_file()
                        {
                            self.draft.ffmpeg_path = f.display().to_string();
                        }
                    }
                });
                ui.end_row();
            });
        section(ui, "Remote control (obs-websocket compatible)");
        let r = &mut self.draft.remote;
        let remote_enabled = crate::widgets::tip(
            ui.checkbox(&mut r.enabled, "Enable remote control server")
                .accessible_name("Enable remote control server"),
            "Enable remote control server",
        );
        focus_mark(ui, remote_enabled, "remote.enabled", focus.as_deref());
        ui.add_space(theme::SPACE_S);
        egui::Grid::new("adv_remote")
            .num_columns(2)
            .spacing([theme::SPACE_L, theme::SPACE_S])
            .show(ui, |ui| {
                focus_row_label(ui, "remote.port", "Port", focus.as_deref());
                ui.add(DragValue::new(&mut r.port).range(1024..=65535))
                    .accessible_name("Remote port");
                ui.end_row();
                focus_row_label(ui, "remote.password", "Password", focus.as_deref());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_S;
                    ui.add(
                        egui::TextEdit::singleline(&mut r.password)
                            .password(!self.show_key)
                            .desired_width(160.0),
                    )
                    .accessible_name("Remote password");
                    ui.toggle_value(&mut self.show_key, "Show")
                        .accessible_name("Show remote password");
                });
                ui.end_row();
            });
        let allow_network = crate::widgets::tip(
            ui.checkbox(&mut r.allow_network, "Let other PCs on my network connect")
                .accessible_name("Allow remote control from the network"),
            "Let other PCs on my network connect",
        );
        focus_mark(ui, allow_network, "remote.allow_network", focus.as_deref());
        if r.enabled && r.allow_network && r.password.is_empty() {
            ui.colored_label(
                theme::warn(),
                "Set a password: other PCs can't connect without one.",
            );
        } else if r.enabled && !r.allow_network && r.password.is_empty() {
            ui.label(
                RichText::new("Only apps on this PC can connect.")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::muted()),
            );
        }
        ui.label(
            RichText::new("Works with tools built for OBS WebSocket 5: Stream Deck, Touch Portal, Streamer.bot, TikFinity and others.")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        );
        section(ui, "Plugins");
        let plugins = ferrous_plugins::list();
        if plugins.is_empty() {
            ui.label(
                RichText::new(
                    "No plugins installed. Put plugin DLLs in %APPDATA%\\Ferrous Studio\\plugins.",
                )
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
            );
        }
        for (id, name, kind) in plugins {
            ui.label(format!("{name}  ({id}, {kind:?})"));
        }
        section(ui, "Encoders on this PC");
        if button(
            ui,
            "Re-scan",
            Btn::Ghost,
            true,
            theme::control_height_compact(),
            None,
        ) {
            reprobe = true;
        }
        ui.add_space(theme::SPACE_XS);
        match probe {
            ProbeState::Running => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Testing encoders…");
                });
            }
            ProbeState::Failed(e) => {
                ui.colored_label(theme::live(), e);
            }
            ProbeState::Done(p) => {
                ui.label(
                    RichText::new(&p.ffmpeg_version)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::muted()),
                );
                for e in &p.working {
                    ui.label(RichText::new(format!("✔ {}", e.display_name())).color(theme::ok()));
                }
                for (e, why) in &p.failed {
                    ui.label(
                        RichText::new(format!("✖ {}", e.display_name())).color(theme::muted()),
                    )
                    .on_hover_text(why);
                }
                let missing: Vec<_> = catalog::ENCODERS
                    .iter()
                    .filter(|e| {
                        !p.working.iter().any(|w| w.name == e.name)
                            && !p.failed.iter().any(|(f, _)| f.name == e.name)
                    })
                    .map(|e| e.name)
                    .collect();
                if !missing.is_empty() {
                    ui.label(
                        RichText::new(format!("Not in this FFmpeg build: {}", missing.join(", ")))
                            .font(theme::font_ui(theme::TYPE_MICRO))
                            .color(theme::muted()),
                    );
                }
            }
        }
        reprobe
    }
}

// ---------------------------------------------------------------------------------------------
// Hotkey rebinding and validation

/// What a key press in the Hotkeys tab's capture mode produced.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CaptureResult {
    Set(String),
    Cleared,
    Cancelled,
    /// A modifier alone; keep capturing (Ctrl/Shift/Alt).
    PendingModifier,
    Refused(String),
}

/// Chords Windows (or this app's own window) takes before Ferrous ever sees them. Deliberately
/// small: inventing a long list would refuse working combinations. Alt+F4 is also this app's quit
/// (the window close), which is why it is here even without a separate Quit action.
const RESERVED_HOTKEYS: &[(&str, &str)] = &[
    (
        "Alt+F4",
        "it closes the window, which is how Windows quits Ferrous Studio",
    ),
    ("Alt+Tab", "Windows uses it to switch windows"),
    (
        "Ctrl+Alt+Del",
        "Windows reserves it for the secure screen and never passes it to apps",
    ),
    ("Win+L", "Windows uses it to lock the PC"),
];

fn is_modifier_token(token: &str) -> bool {
    matches!(
        token.trim().to_ascii_lowercase().as_str(),
        "ctrl"
            | "control"
            | "shift"
            | "alt"
            | "option"
            | "win"
            | "super"
            | "meta"
            | "cmd"
            | "command"
    )
}

fn normalize_chord(keys: &str) -> String {
    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key = String::new();
    for token in keys.split('+').map(str::trim).filter(|t| !t.is_empty()) {
        let lower = token.to_ascii_lowercase();
        let modifier = match lower.as_str() {
            "ctrl" | "control" => Some("ctrl"),
            "shift" => Some("shift"),
            "alt" | "option" => Some("alt"),
            "win" | "super" | "meta" | "cmd" | "command" => Some("win"),
            _ => None,
        };
        if let Some(modifier) = modifier {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        } else {
            key = canonical_key(&lower);
        }
    }
    let rank = |modifier: &str| match modifier {
        "ctrl" => 0,
        "alt" => 1,
        "shift" => 2,
        _ => 3,
    };
    modifiers.sort_by_key(|modifier| rank(modifier));
    match (modifiers.is_empty(), key.is_empty()) {
        (true, _) => key,
        (false, true) => modifiers.join("+"),
        (false, false) => format!("{}+{key}", modifiers.join("+")),
    }
}

fn canonical_key(lower: &str) -> String {
    match lower {
        "del" | "delete" => "delete".into(),
        "esc" | "escape" => "escape".into(),
        "return" => "enter".into(),
        "arrowup" => "up".into(),
        "arrowdown" => "down".into(),
        "arrowleft" => "left".into(),
        "arrowright" => "right".into(),
        "pgup" => "pageup".into(),
        "pgdn" => "pagedown".into(),
        other => other.to_string(),
    }
}

/// A chord that can be stored and registered, or the reason it cannot. Empty is "unbound" and
/// valid. Only modifiers, the reserved list, and anything `hotkeys::parse` rejects are refused.
fn validate_chord(keys: &str) -> Result<(), String> {
    let trimmed = keys.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let tokens: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    if tokens.iter().any(|token| token.is_empty()) {
        return Err("That combination is incomplete; use e.g. Ctrl+Shift+R or F9.".into());
    }
    if tokens.iter().all(|token| is_modifier_token(token)) {
        return Err(
            "A hotkey needs a key: Ctrl, Shift, Alt and Win are modifiers on their own.".into(),
        );
    }
    let normalized = normalize_chord(trimmed);
    for (reserved, reason) in RESERVED_HOTKEYS {
        if normalize_chord(reserved) == normalized {
            return Err(format!("{reserved} is reserved: {reason}."));
        }
    }
    crate::hotkeys::parse(trimmed)
        .map(|_| ())
        .map_err(|error| format!("That combination isn't recognised: {error}"))
}

/// The chord captured from an egui key press. Modifiers are taken from the event, so the operator
/// holds Ctrl/Shift/Alt and presses the key exactly as with any Windows shortcut.
fn capture_into(
    bindings: &mut [ferrous_core::Hotkey],
    row: usize,
    key: egui::Key,
    modifiers: egui::Modifiers,
) -> CaptureResult {
    let Some(binding) = bindings.get_mut(row) else {
        return CaptureResult::Cancelled;
    };
    if key == egui::Key::Escape {
        return CaptureResult::Cancelled;
    }
    if matches!(key, egui::Key::Backspace | egui::Key::Delete) {
        binding.keys.clear();
        return CaptureResult::Cleared;
    }
    if matches!(
        key,
        egui::Key::ShiftLeft
            | egui::Key::ShiftRight
            | egui::Key::ControlLeft
            | egui::Key::ControlRight
            | egui::Key::AltLeft
            | egui::Key::AltRight
    ) {
        return CaptureResult::PendingModifier;
    }
    if matches!(key, egui::Key::SuperLeft | egui::Key::SuperRight) {
        return CaptureResult::Refused(
            "The Windows key isn't captured as a hotkey modifier here; Windows reserves most Win \
             chords."
                .into(),
        );
    }
    let Some(token) = key_token(key) else {
        return CaptureResult::Refused(
            "That key can't be used as a hotkey; press a letter, number, function or navigation \
             key."
                .into(),
        );
    };
    let mut parts = Vec::new();
    if modifiers.ctrl {
        parts.push("Ctrl");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.mac_cmd {
        parts.push("Super");
    }
    parts.push(token);
    let chord = parts.join("+");
    match validate_chord(&chord) {
        Ok(()) => {
            binding.keys = chord.clone();
            CaptureResult::Set(chord)
        }
        Err(reason) => CaptureResult::Refused(reason),
    }
}

/// egui key names to the tokens `crate::hotkeys::parse` and the formatter understand. Letters,
/// digits and F-keys already match; the punctuation that has a different name is mapped here.
fn key_token(key: egui::Key) -> Option<&'static str> {
    let name = key.name();
    Some(match name {
        "Equals" | "Plus" => "Equal",
        "OpenBracket" | "OpenCurlyBracket" => "BracketLeft",
        "CloseBracket" | "CloseCurlyBracket" => "BracketRight",
        "Backtick" => "Backquote",
        "Colon" => "Semicolon",
        "Questionmark" => "Slash",
        "Exclamationmark" => "1",
        "Pipe" => "Backslash",
        "Escape" | "Copy" | "Cut" | "Paste" => return None,
        other => other,
    })
}

/// Per-row problems, parallel to `bindings`: reserved/invalid bindings and duplicate chords. An
/// empty `String` (unbound) is fine; a duplicate names the other row's action on both rows.
fn hotkey_issues(bindings: &[ferrous_core::Hotkey]) -> Vec<Vec<String>> {
    let mut issues = vec![Vec::new(); bindings.len()];
    for (index, binding) in bindings.iter().enumerate() {
        if let Err(reason) = validate_chord(&binding.keys) {
            issues[index].push(reason);
        }
    }
    for index in 0..bindings.len() {
        if bindings[index].keys.trim().is_empty() {
            continue;
        }
        let normalized = normalize_chord(&bindings[index].keys);
        let mut others: Vec<&'static str> = Vec::new();
        for (other_index, other) in bindings.iter().enumerate() {
            if other_index == index || other.keys.trim().is_empty() {
                continue;
            }
            if normalize_chord(&other.keys) == normalized {
                let label = other.action.label();
                if !others.contains(&label) {
                    others.push(label);
                }
            }
        }
        for label in others {
            issues[index].push(format!("Also used by {label}"));
        }
    }
    issues
}

/// `Some(true|false)` once the app reports registration, `None` while it has not (the tab says so).
fn hotkey_registered(
    status: &[(ferrous_core::HotkeyAction, bool)],
    action: &ferrous_core::HotkeyAction,
) -> Option<bool> {
    status
        .iter()
        .find(|(candidate, _)| candidate == action)
        .map(|(_, registered)| *registered)
}

// ---------------------------------------------------------------------------------------------
// Search results

// ---------------------------------------------------------------------------------------------
// Field jump markers

// ---------------------------------------------------------------------------------------------
// Pending-changes card drawing

/// The height the collapsed list occupies for `limit` rows: the section labels it shows plus one
/// `control_height()` per row. The expanded scroll box is capped at this, so opening "Show all"
/// changes the dialog by at most the Show-all control (one row) instead of a block of rows.
fn pending_list_height(changes: &[settings_diff::Change], limit: usize) -> f32 {
    let mut shown = 0usize;
    let mut groups = 0usize;
    for (_, rows) in settings_diff::grouped(changes) {
        if shown >= limit {
            break;
        }
        groups += 1;
        shown += rows.len().min(limit - shown);
    }
    groups as f32 * (theme::SPACE_XS + LINE_H) + shown as f32 * theme::control_height()
}

/// One section header at a time, then up to `limit` rows across the whole list.
fn pending_rows(
    ui: &mut egui::Ui,
    changes: &[settings_diff::Change],
    limit: usize,
    revert: &mut Option<usize>,
    jump: &mut Option<String>,
) {
    let mut shown = 0usize;
    for (section, rows) in settings_diff::grouped(changes) {
        if shown >= limit {
            break;
        }
        ui.add_space(theme::SPACE_XS);
        ui.label(
            RichText::new(section.label().to_uppercase())
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::faint()),
        );
        for (index, change) in rows {
            if shown >= limit {
                break;
            }
            let (clicked, reverted) = pending_row(ui, change);
            if reverted {
                *revert = Some(index);
            }
            if clicked {
                *jump = Some(change.key_path.clone());
            }
            shown += 1;
        }
    }
}

/// The accessible name of a pending row: the sentence a screen reader reads.
fn pending_sentence(change: &settings_diff::Change) -> String {
    format!(
        "{}, {} to {}, applies on OK",
        change.label,
        match (change.before.unit.as_deref(), change.after.unit.as_deref()) {
            (Some(before), Some(after)) if before == after => change
                .before
                .text
                .strip_suffix(before)
                .map(str::trim_end)
                .unwrap_or(&change.before.text),
            _ => &change.before.text,
        },
        change.after.text
    )
}

/// One row is a button (jump to the field) with a revert arrow in the icon column on hover.
fn pending_row(ui: &mut egui::Ui, change: &settings_diff::Change) -> (bool, bool) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), theme::control_height()),
        egui::Sense::click(),
    );
    // A preset row says why it moved: it follows the encoder family the user picked.
    let response = match preset_row_hover(&change.key_path) {
        Some(why) => response.on_hover_text(why),
        None => response,
    };
    let sentence = pending_sentence(change);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, sentence.clone()));
    let focused = response.has_focus();
    let activated =
        focused && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(theme::radius_control() as u8),
            theme::hover_fill(),
        );
    }
    if focused {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(theme::radius_control() as u8),
            theme::focus_ring(),
            egui::StrokeKind::Inside,
        );
    }
    // Leave the icon column free for the revert arrow so the row never reflows on hover.
    let content = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(
            rect.right() - theme::icon_column() - theme::SPACE_S,
            rect.bottom(),
        ),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(content.shrink2(egui::vec2(theme::SPACE_S, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_S;
            ui.allocate_ui_with_layout(
                egui::vec2(150.0, theme::control_height() - theme::SPACE_XS * 2.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(change.label.as_str())
                                .font(theme::font_ui(theme::TYPE_MICRO))
                                .color(theme::muted()),
                        )
                        .truncate(),
                    )
                },
            );
            value_pill(ui, &change.before, false);
            ui.label(
                RichText::new("→")
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::faint()),
            );
            value_pill(ui, &change.after, true);
            if let Some(hint) = &change.after.hint {
                ui.label(
                    RichText::new(hint)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(theme::faint()),
                );
            }
            if let Some(cost) = change.cost {
                cost_chip(ui, cost);
            }
        },
    );

    let mut revert = false;
    if response.hovered() || response.has_focus() {
        let revert_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - theme::icon_column() / 2.0, rect.center().y),
            egui::vec2(theme::icon_column(), theme::icon_column()),
        );
        if icon_button_at(
            ui,
            revert_rect,
            ("revert", change.key_path.as_str()),
            "↺",
            &format!("Restore {}", change.before.text),
            true,
        ) {
            revert = true;
        }
    }
    let response = match &change.note {
        Some(note) => response.on_hover_text(note),
        None => response,
    };
    (((response.clicked() || activated) && !revert), revert)
}

/// `old` as a bordered muted pill; `new` as a filled accent pill. The unit is a weight smaller.
fn value_pill(ui: &mut egui::Ui, value: &settings_diff::FieldValue, filled: bool) {
    let color = if filled {
        theme::accent()
    } else {
        theme::muted()
    };
    let fill = if filled {
        theme::pill_new_fill()
    } else {
        theme::surface()
    };
    let stroke = if filled {
        theme::accent().linear_multiply(0.55)
    } else {
        theme::line_soft()
    };
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, 2));
    let inner = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
        if let Some(keys) = &value.keys {
            for key in keys {
                egui::Frame::new()
                    .fill(fill)
                    .stroke(egui::Stroke::new(1.0, stroke))
                    // Nested radius: the pill's 6 less its 2 px inner margin.
                    .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8 - 2))
                    .inner_margin(egui::Margin::symmetric(theme::SPACE_XS as i8, 1))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(key)
                                .font(theme::font_mono(theme::TYPE_MICRO))
                                .color(color),
                        );
                    });
            }
        } else {
            let (main, unit) = split_unit(&value.text, value.unit.as_deref());
            ui.label(
                RichText::new(main)
                    .font(theme::font_mono(theme::TYPE_MICRO))
                    .color(color),
            );
            if let Some(unit) = unit {
                ui.label(
                    RichText::new(unit)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(color),
                );
            }
        }
    });
    let detail = value.detail.clone().unwrap_or_else(|| value.text.clone());
    inner.response.on_hover_text(detail);
}

fn split_unit<'a>(text: &'a str, unit: Option<&str>) -> (&'a str, Option<&'a str>) {
    if let Some(unit) = unit {
        if let Some(main) = text.strip_suffix(unit) {
            let main = main.trim_end();
            return (main, Some(text[main.len()..].trim_start()));
        }
    }
    (text, None)
}

fn cost_chip(ui: &mut egui::Ui, cost: settings_diff::Cost) {
    egui::Frame::new()
        .fill(theme::warn().linear_multiply(0.10))
        .stroke(egui::Stroke::new(1.0, theme::warn().linear_multiply(0.40)))
        .corner_radius(egui::CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(cost.label())
                    .font(theme::font_ui(theme::TYPE_MICRO))
                    .color(theme::warn()),
            );
        })
        .response
        .on_hover_text(cost.detail());
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn search_finds_settings_by_name_or_by_what_people_type() {
        let names = |q: &str| {
            search_hits(q)
                .into_iter()
                .map(|(n, _)| n)
                .collect::<Vec<_>>()
        };
        assert!(names("key").contains(&"Stream key"));
        assert!(names("fps").contains(&"Frame rate"));
        assert!(names("tiktok").contains(&"Vertical canvas"));
        // Every word has to match.
        assert_eq!(names("stream key"), vec!["Stream key"]);
        assert!(names("zzzz").is_empty() && names("   ").is_empty());
        // The tab name counts too.
    }

    #[test]
    fn every_index_entry_points_at_a_real_tab() {
        for (name, tab, _) in INDEX {
            assert!(!tab_name(*tab).is_empty(), "{name}");
        }
    }
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};
    use ferrous_core::{Hotkey, HotkeyAction, Settings};

    fn bound(keys: &str, action: HotkeyAction) -> Hotkey {
        Hotkey {
            keys: keys.into(),
            action,
        }
    }

    #[test]
    fn capture_sets_the_chord_keeps_the_action_and_formats_keycaps() {
        let mut bindings = vec![bound("F10", HotkeyAction::ToggleRecording)];
        let result = capture_into(
            &mut bindings,
            0,
            egui::Key::F9,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(result, CaptureResult::Set("Ctrl+F9".into()));
        assert_eq!(bindings[0].keys, "Ctrl+F9");
        assert_eq!(bindings[0].action, HotkeyAction::ToggleRecording);
        assert!(crate::hotkeys::parse(&bindings[0].keys).is_ok());

        let value = crate::settings_diff::hotkey_value(&bindings[0].keys);
        assert_eq!(value.text, "Ctrl + F9");
        assert_eq!(value.keys, Some(vec!["Ctrl".to_string(), "F9".to_string()]));
    }

    #[test]
    fn duplicate_chords_name_the_other_action_on_both_rows() {
        let bindings = vec![
            bound("Ctrl+Shift+F9", HotkeyAction::ToggleRecording),
            // Case- and modifier-order-insensitive.
            bound("shift+ctrl+f9", HotkeyAction::ToggleStreaming),
        ];
        let issues = hotkey_issues(&bindings);
        assert_eq!(issues.len(), 2);
        assert!(issues[0]
            .iter()
            .any(|issue| issue == "Also used by Start/Stop Streaming"));
        assert!(issues[1]
            .iter()
            .any(|issue| issue == "Also used by Start/Stop Recording"));

        let unique = vec![
            bound("F9", HotkeyAction::ToggleRecording),
            bound("F10", HotkeyAction::ToggleStreaming),
        ];
        assert!(hotkey_issues(&unique)
            .iter()
            .all(|issues| issues.is_empty()));
    }

    #[test]
    fn the_reserved_list_is_refused_with_its_reason() {
        let cases = [
            ("Alt+F4", "quit"),
            ("Alt+Tab", "switch windows"),
            ("Ctrl+Alt+Del", "secure screen"),
            ("Win+L", "lock the PC"),
            ("Super+L", "lock the PC"),
        ];
        for (chord, reason) in cases {
            let error = validate_chord(chord).unwrap_err();
            assert!(error.contains(reason), "{chord}: {error}");
        }
        // F4 alone is not reserved by this list.
        assert!(validate_chord("F4").is_ok());
    }

    #[test]
    fn a_modifier_only_binding_is_refused() {
        for chord in ["Ctrl", "Ctrl+Shift", "Alt", "Win", "Super"] {
            let error = validate_chord(chord).unwrap_err();
            assert!(error.contains("modifier"), "{chord}: {error}");
        }
        let mut bindings = vec![bound("F9", HotkeyAction::ToggleRecording)];
        let result = capture_into(
            &mut bindings,
            0,
            egui::Key::ControlLeft,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(result, CaptureResult::PendingModifier);
        assert_eq!(bindings[0].keys, "F9");
    }

    #[test]
    fn backspace_clears_and_escape_cancels() {
        let mut bindings = vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)];
        assert_eq!(
            capture_into(
                &mut bindings,
                0,
                egui::Key::Backspace,
                egui::Modifiers::default()
            ),
            CaptureResult::Cleared
        );
        assert!(bindings[0].keys.is_empty());

        let mut bindings = vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)];
        let before = bindings[0].clone();
        assert_eq!(
            capture_into(
                &mut bindings,
                0,
                egui::Key::Escape,
                egui::Modifiers::default()
            ),
            CaptureResult::Cancelled
        );
        assert_eq!(bindings[0], before);
    }

    #[test]
    fn a_valid_rebind_is_one_pending_row_labelled_by_action() {
        let base = Settings {
            hotkeys: vec![bound("Ctrl+F9", HotkeyAction::ToggleRecording)],
            ..Settings::default()
        };
        let snapshot = Baseline::capture(&base);
        let mut draft = base.clone();

        assert_eq!(
            capture_into(
                &mut draft.hotkeys,
                0,
                egui::Key::F9,
                egui::Modifiers::default()
            ),
            CaptureResult::Set("F9".into())
        );

        let changes = diff(&snapshot, &draft);
        assert_eq!(changes.len(), 1, "only the binding may change");
        let change = &changes[0];
        assert_eq!(change.key_path, "hotkeys.0.keys");
        assert_eq!(change.section, crate::settings_diff::Section::Hotkeys);
        assert_eq!(change.label, "Start/Stop Recording");
        assert_eq!(change.before.text, "Ctrl + F9");
        assert_eq!(change.after.text, "F9");
        assert_eq!(
            format!(
                "{} · {} · {} → {}",
                change.section.label(),
                change.label,
                change.before,
                change.after
            ),
            "Hotkeys · Start/Stop Recording · Ctrl + F9 → F9"
        );
        assert_eq!(draft.hotkeys[0].action, HotkeyAction::ToggleRecording);
        assert_eq!(crate::settings_diff::summary(&changes).total, 1);
    }

    #[test]
    fn registration_state_is_only_claimed_when_reported() {
        let status = vec![(HotkeyAction::ToggleRecording, true)];
        assert_eq!(
            hotkey_registered(&status, &HotkeyAction::ToggleRecording),
            Some(true)
        );
        assert_eq!(
            hotkey_registered(&status, &HotkeyAction::ToggleStreaming),
            None
        );
        assert_eq!(hotkey_registered(&[], &HotkeyAction::ToggleRecording), None);
    }
}

#[cfg(test)]
mod recommendation_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};
    use ferrous_core::{GpuVendor, Settings};

    /// The measured gaming PC (`docs/HARDWARE.md`): NVIDIA's encoder present, so the recommendation
    /// is `h264_nvenc` p5 rather than the portable x264 pair.
    fn nvenc() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: GpuVendor::Nvidia,
        }
    }

    fn diff_paths(before: &Settings, after: &Settings) -> Vec<String> {
        let base = Baseline::capture(before);
        let mut paths: Vec<String> = diff(&base, after)
            .iter()
            .flat_map(|change| change.paths.clone())
            .collect();
        paths.sort();
        paths
    }

    /// A default (portable) draft reset for this machine becomes the recommended profile, and the
    /// pending-changes panel shows exactly the four leaves that moved.
    #[test]
    fn the_reset_produces_the_recommended_values_and_rows() {
        let facts = nvenc();
        let mut draft = Settings::default();
        let before = draft.clone();
        let changed = reset_to_recommended(&mut draft, &facts);
        assert_eq!(changed, vec!["stream.encoder", "record.encoder"]);
        assert_eq!(draft, Settings::recommended(&facts));
        assert_eq!(
            diff_paths(&before, &draft),
            vec![
                "record.encoder.encoder",
                "record.encoder.preset",
                "stream.encoder.encoder",
                "stream.encoder.preset",
            ],
            "the pending panel must show exactly the reset's rows and nothing else"
        );
    }

    /// The core function already refuses to touch a chosen value; the dialog must not work around
    /// it. A user who picked HEVC for the stream keeps it, and only the recording pair moves.
    #[test]
    fn a_chosen_encoder_survives_the_reset() {
        let facts = nvenc();
        let mut draft = Settings::default();
        draft.stream.encoder.encoder = "hevc_nvenc".into();
        draft.stream.encoder.preset = "p7".into();
        let before = draft.clone();
        let changed = reset_to_recommended(&mut draft, &facts);
        assert_eq!(changed, vec!["record.encoder"]);
        assert_eq!(
            (
                draft.stream.encoder.encoder.as_str(),
                draft.stream.encoder.preset.as_str()
            ),
            ("hevc_nvenc", "p7"),
            "a value the user chose is never touched"
        );
        assert_eq!(draft.record.encoder.encoder, "h264_nvenc");
        let rows = diff_paths(&before, &draft);
        assert!(
            rows.iter().all(|p| p.starts_with("record.encoder.")),
            "{rows:?}"
        );
        assert!(!rows.is_empty());
    }

    /// The warning is the model's sentence (which names the evidence) for the canvas and for the
    /// output, appears at Marginal and No, and disappears at Ok.
    #[test]
    fn the_warning_is_the_models_sentence_for_canvas_and_output() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        assert!(
            capability_rows(&draft, &facts).is_empty(),
            "1080p60 NVENC is Ok"
        );

        // Canvas 1440p60 on x264: Marginal, with the software-encoding reason.
        draft.stream.encoder.encoder = "libx264".into();
        draft.stream.encoder.preset = "veryfast".into();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        let rows = capability_rows(&draft, &facts);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].starts_with("Canvas 2560x1440 at 60 fps: "),
            "{}",
            rows[0]
        );
        assert!(
            rows[0].contains("APP-ERIC.md"),
            "the model cites its rule: {}",
            rows[0]
        );
        assert!(rows[0].contains("x264"), "{}", rows[0]);

        // Output 4K60 on x264: No, with the 4K-software sentence.
        draft.video.output_width = 3840;
        draft.video.output_height = 2160;
        let rows = capability_rows(&draft, &facts);
        let output = rows
            .iter()
            .find(|row| row.starts_with("Output 3840x2160 at 60 fps: "))
            .unwrap_or_else(|| panic!("no output row: {rows:?}"));
        assert!(output.contains("4K60"), "{output}");

        // Back to the recommendation: nothing to say.
        let draft = Settings::recommended(&facts);
        assert!(capability_rows(&draft, &facts).is_empty());

        // An unknown machine says nothing: the model would only say "unmeasured", which is noise
        // before the engine has reported.
        assert!(capability_rows(&Settings::default(), &HardwareFacts::unknown()).is_empty());
    }

    /// The form shows one readable sentence, combines identical canvas/output verdicts, and keeps
    /// the raw model text (paths, backticks, experiment) behind the `Details` hover.
    #[test]
    fn warnings_are_one_sentence_and_deduplicated() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        draft.stream.encoder.encoder = "libx264".into();
        draft.stream.encoder.preset = "veryfast".into();
        draft.record.same_as_stream = true;
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.video.output_width = 2560;
        draft.video.output_height = 1440;

        let warnings = capability_warnings(&draft, &facts);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(
            warnings[0].sentence,
            "Canvas and output: 1440p60 with x264 will compete with the game for the CPU"
        );
        assert!(!warnings[0].sentence.contains('`'));
        assert!(!warnings[0].sentence.contains("tools/"));
        assert!(!warnings[0].sentence.contains("ESTIMATE"));
        assert!(!warnings[0].sentence.contains("APP-ERIC.md"));
        // The full citation and the experiment still exist, but only on hover.
        assert!(
            warnings[0].detail.contains("ESTIMATE"),
            "{}",
            warnings[0].detail
        );
        assert!(
            warnings[0].detail.contains("APP-ERIC.md"),
            "{}",
            warnings[0].detail
        );

        // A different output size is a different verdict and must stay its own row.
        draft.video.output_width = 3840;
        draft.video.output_height = 2160;
        let warnings = capability_warnings(&draft, &facts);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].sentence.starts_with("Canvas: 1440p60 "));
        assert!(warnings[1].sentence.starts_with("Output: 4K60 "));

        // The recommendation is quiet, and so is an unprobed machine.
        let recommended = Settings::recommended(&facts);
        assert!(capability_warnings(&recommended, &facts).is_empty());
        assert!(capability_warnings(&Settings::default(), &HardwareFacts::unknown()).is_empty());
    }

    /// The header's count, singular included, and the list behind it.
    #[test]
    fn the_summary_counts_and_lists_the_differences() {
        let facts = nvenc();
        let mut draft = Settings::recommended(&facts);
        assert!(recommended_diff_rows(&draft, &facts).is_empty());
        assert_eq!(
            recommended_summary(1),
            "Custom setup \u{b7} 1 setting differs from the recommendation"
        );
        assert_eq!(
            recommended_summary(3),
            "Custom setup \u{b7} 3 settings differ from the recommendation"
        );

        draft.stream.encoder.preset = "p7".into();
        let rows = recommended_diff_rows(&draft, &facts);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0],
            (
                "stream.encoder.preset".to_string(),
                "p7".to_string(),
                "p5".to_string()
            )
        );

        // Both outputs moved: four rows, and the count says so.
        draft.record.encoder.encoder = "hevc_nvenc".into();
        draft.record.encoder.preset = "p7".into();
        draft.stream.encoder.encoder = "libx264".into();
        assert_eq!(recommended_diff_rows(&draft, &facts).len(), 4);
    }

    /// The button is disabled when there is nothing left at the default, and while the machine is
    /// unknown (the "recommendation" would be the portable default, a downgrade for an NVIDIA user).
    #[test]
    fn the_reset_button_is_disabled_when_there_is_nothing_to_reset() {
        let facts = nvenc();
        assert!(!reset_enabled(&Settings::recommended(&facts), &facts));
        assert!(reset_enabled(&Settings::default(), &facts));
        assert!(!reset_enabled(
            &Settings::default(),
            &HardwareFacts::unknown()
        ));
        assert!(
            !reset_hover(false, &[]).contains("Already"),
            "an unknown machine explains the probe, not 'nothing to reset'"
        );
        assert!(reset_hover(false, &[]).contains("has not reported"));
        assert!(reset_hover(true, &[]).contains("Nothing to reset"));
        assert!(reset_hover(true, &["stream.encoder"]).contains("never touched"));
    }

    /// Switching the encoder takes the preset with it: the two families do not share preset names.
    #[test]
    fn switching_the_encoder_rewrites_the_preset() {
        // NVENC -> x264 (the bug: `p5` is not a name x264 knows, so FFmpeg refused the recording).
        assert_eq!(preset_after_switch("libx264", "p5"), "veryfast");
        // x264 -> NVENC (`veryfast` is not a name NVENC knows).
        assert_eq!(preset_after_switch("h264_nvenc", "veryfast"), "p5");
        // A name the new encoder lists is kept, even when it is not that encoder's default.
        assert_eq!(preset_after_switch("libx265", "veryfast"), "veryfast");
        assert_eq!(preset_after_switch("h264_qsv", "medium"), "medium");
        assert_eq!(preset_after_switch("hevc_nvenc", "p7"), "p7");
        // Empty means "the encoder's default": nothing to rewrite.
        assert_eq!(preset_after_switch("h264_nvenc", ""), "");
        // An encoder with no presets at all drops the stale name to its (empty) default.
        assert_eq!(preset_after_switch("h264_d3d12va", "p5"), "");
        // An encoder this build does not know: no opinion.
        assert_eq!(preset_after_switch("some_new_encoder", "p5"), "p5");
    }

    /// The panel shows the switch as two rows, through the same diff the rest of the dialog uses.
    #[test]
    fn the_switch_is_two_pending_rows() {
        let facts = nvenc();
        let before = Settings::recommended(&facts); // h264_nvenc / p5
        let mut after = before.clone();
        after.stream.encoder.encoder = "libx264".into();
        after.stream.encoder.preset = preset_after_switch("libx264", &before.stream.encoder.preset);
        assert_eq!(after.stream.encoder.preset, "veryfast");
        assert_eq!(
            diff_paths(&before, &after),
            vec!["stream.encoder.encoder", "stream.encoder.preset"]
        );
        // The preset row explains itself; the encoder row does not need to.
        assert!(preset_row_hover("stream.encoder.preset").is_some());
        assert!(preset_row_hover("stream.encoder.encoder").is_none());
        assert!(preset_row_hover("record.encoder.preset").is_some());
        // The same for the recording encoder.
        let mut after = before.clone();
        after.record.encoder.encoder = "libx264".into();
        after.record.encoder.preset = preset_after_switch("libx264", &before.record.encoder.preset);
        assert_eq!(
            diff_paths(&before, &after),
            vec!["record.encoder.encoder", "record.encoder.preset"]
        );
    }

    /// The core's preset table mirrors the catalog (core cannot depend on `ferrous-encode`), so it is
    /// checked against the real one here, where both are in scope.
    #[test]
    fn the_core_preset_table_matches_the_encoder_catalog() {
        for info in ferrous_encode::catalog::ENCODERS {
            let family = ferrous_core::preset_family(info.name)
                .unwrap_or_else(|| panic!("{} is not in core's preset table", info.name));
            assert_eq!(family.presets, info.presets, "{} presets", info.name);
            assert_eq!(family.default, info.default_preset, "{} default", info.name);
        }
        for family in ferrous_core::PRESET_FAMILIES {
            for encoder in family.encoders {
                assert!(
                    ferrous_encode::catalog::find(encoder).is_some(),
                    "{encoder} is in core's table but not the catalog"
                );
            }
        }
    }

    /// Every quality profile the picker offers writes a preset its encoder lists (or empty for an
    /// encoder with no presets), so the picker cannot create a mismatched pair either.
    #[test]
    fn every_quality_profile_preset_is_listed_by_its_encoder() {
        for info in ferrous_encode::catalog::ENCODERS {
            for level in ferrous_encode::presets::Level::ALL {
                let want = ferrous_encode::presets::encoder_settings(info, level);
                assert_eq!(want.encoder, info.name);
                assert!(
                    want.preset.is_empty() || info.presets.contains(&want.preset.as_str()),
                    "{} {} -> {}",
                    info.name,
                    level.label(),
                    want.preset
                );
            }
        }
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    fn rail_tabs() -> Vec<Tab> {
        RAIL.iter()
            .flat_map(|group| group.items.iter().copied())
            .collect()
    }

    /// The mapping test the redesign asked for: each old horizontal tab still has exactly one rail
    /// item. A rename or a removed item fails here instead of orphaning a page.
    #[test]
    fn every_old_tab_is_reachable_from_exactly_one_rail_item() {
        let items = rail_tabs();
        for old in OLD_TABS {
            assert_eq!(
                items.iter().filter(|tab| *tab == old).count(),
                1,
                "{old:?} is not reachable from the rail"
            );
        }
        // Every page in the order is in the rail too, and nothing appears twice.
        for tab in TAB_ORDER {
            assert_eq!(
                items.iter().filter(|item| *item == tab).count(),
                1,
                "{tab:?} must appear once"
            );
        }
        assert_eq!(items.len(), TAB_ORDER.len());
        assert_eq!(items.first(), Some(&Tab::Home));
    }

    /// The alignment contract: the rail width, its icon column, the form label column and the
    /// control column are named constants, and the label's x is derived from the icon column (no
    /// literal x at a call site).
    #[test]
    fn rail_and_form_columns_are_named_constants() {
        assert_eq!(RAIL_W, 240.0);
        assert_eq!(RAIL_ICON_W, theme::icon_column());
        // The 168 pt number is asserted once, in `theme`; here it is only the same token.
        assert_eq!(LABEL_W, theme::LABEL_W);
        assert_eq!(LINE_H, theme::line_height_micro());
        assert_eq!(CONTROL_X, LABEL_W + theme::SPACE_L);
        assert_eq!(RAIL_LABEL_X, RAIL_INSET + RAIL_ICON_W + ICON_LABEL_GAP);
        assert_eq!(ICON_LABEL_GAP, 8.0);
    }

    /// The one centring rule every button goes through. With or without an icon, the content group
    /// has equal margins, and an icon keeps exactly one fixed 8 pt gap before the label.
    #[test]
    fn button_content_is_centred_as_one_group() {
        let rect = egui::Rect::from_min_size(
            egui::pos2(10.0, 10.0),
            egui::vec2(140.0, theme::control_height()),
        );
        let text_w = 46.0;
        let (icon, label) = button_content_x(rect, true, text_w, RAIL_ICON_W, ICON_LABEL_GAP);
        let icon = icon.expect("an icon button has an icon left");
        assert!((label - (icon + RAIL_ICON_W + ICON_LABEL_GAP)).abs() < 0.01);
        let left_margin = icon - rect.left();
        let right_margin = rect.right() - (label + text_w);
        assert!(
            (left_margin - right_margin).abs() < 0.01,
            "icon + label group is off-centre: {left_margin} vs {right_margin}"
        );

        // No icon: the label alone is centred, by the same function.
        let (none, label) = button_content_x(rect, false, text_w, RAIL_ICON_W, ICON_LABEL_GAP);
        assert!(none.is_none());
        assert!(((label - rect.left()) - (rect.right() - (label + text_w))).abs() < 0.01);
    }

    /// The Home cards are built from the live draft and facts. Change a value and the card must
    /// change; a hard-coded example fails this.
    #[test]
    fn home_cards_read_the_live_settings() {
        let mut draft = Settings::default();
        draft.video.base_width = 2560;
        draft.video.base_height = 1440;
        draft.video.fps = 30;
        draft.stream.service = "YouTube".into();
        draft.stream.encoder.encoder = "hevc_nvenc".into();
        draft.stream.encoder.rate_control = RateControl::Cbr;
        draft.stream.encoder.bitrate_kbps = 9000;
        draft.record.format = RecordingFormat::Mov;
        draft.audio.desktop_device = Some("Speakers (Realtek)".into());
        draft.audio.mic_enabled = false;
        draft.ui.check_updates = false;
        draft.record.folder = std::path::PathBuf::from("D:\\Clips");
        let facts = HardwareFacts::unknown();
        let cards = home_cards(&draft, &facts);
        let row = |title: &str, label: &str| {
            cards
                .iter()
                .find(|card| card.title == title)
                .and_then(|card| card.rows.iter().find(|row| row.label == label))
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("{title} · {label} is missing"))
        };
        assert_eq!(row("Hardware", "GPU"), "Not probed yet");
        assert_eq!(row("Hardware", "Capability"), "Not measured yet");
        assert_eq!(row("Output", "Canvas"), "2560 × 1440 · 30 fps");
        assert!(row("Output", "Stream").contains("YouTube"));
        assert!(row("Output", "Recording").starts_with("MOV"));
        assert_eq!(row("Audio", "Desktop"), "Speakers (Realtek)");
        assert_eq!(row("Audio", "Microphone"), "Off");
        assert_eq!(row("Files & updates", "Updates"), "Manual only");
        assert_eq!(row("Files & updates", "Recordings"), "D:\\Clips");

        // The Canvas row follows the output mode: a vertical profile never shows the 16:9 size as
        // its canvas.
        let mut vertical = draft.clone();
        vertical.video.vertical = Some((1080, 1920));
        vertical.output = OutputMode::Vertical;
        let cards = home_cards(&vertical, &facts);
        let canvas = |cards: &[HomeCard]| {
            cards
                .iter()
                .find(|card| card.title == "Output")
                .and_then(|card| card.rows.iter().find(|row| row.label == "Canvas"))
                .map(|row| row.value.clone())
                .unwrap()
        };
        assert_eq!(canvas(&cards), "1080 × 1920 · 30 fps");
        vertical.output = OutputMode::Both;
        let cards = home_cards(&vertical, &facts);
        assert_eq!(canvas(&cards), "2560 × 1440 + 1080 × 1920 · 30 fps");
        vertical.output = OutputMode::Vertical;
        vertical.video.vertical = None;
        let cards = home_cards(&vertical, &facts);
        assert_eq!(canvas(&cards), "Vertical canvas off");

        // A known machine fills the hardware card from `HardwareFacts`, not from the draft.
        let facts = HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: ferrous_core::GpuVendor::Nvidia,
        };
        let cards = home_cards(&Settings::recommended(&facts), &facts);
        let gpu = cards[0]
            .rows
            .iter()
            .find(|row| row.label == "GPU")
            .map(|row| row.value.clone())
            .unwrap();
        assert_eq!(gpu, "NVIDIA GeForce RTX 4070 Ti SUPER");
        assert!(row_of(&cards, "Hardware", "Capability").contains("Ok"));
        assert_eq!(row_of(&cards, "Hardware", "Encoder API"), "NVENC available");
    }

    fn row_of(cards: &[HomeCard], title: &str, label: &str) -> String {
        cards
            .iter()
            .find(|card| card.title == title)
            .and_then(|card| card.rows.iter().find(|row| row.label == label))
            .map(|row| row.value.clone())
            .unwrap_or_else(|| panic!("{title} · {label} is missing"))
    }

    /// Only the pages that declare real sections draw a sub-nav, and there are exactly two.
    #[test]
    fn subnav_only_appears_on_pages_that_declare_sections() {
        let declared: Vec<Tab> = TAB_ORDER
            .iter()
            .copied()
            .filter(|tab| !tab.sections().is_empty())
            .collect();
        assert_eq!(declared, vec![Tab::Recording, Tab::Video]);
        assert_eq!(
            Tab::Video.sections(),
            &["Canvas", "Output", "Compositor", "Performance"]
        );
        assert_eq!(
            Tab::Recording.sections(),
            &["Recording", "Stream", "Replay"]
        );
        for tab in [
            Tab::Home,
            Tab::General,
            Tab::Stream,
            Tab::Audio,
            Tab::Hotkeys,
            Tab::Link,
            Tab::Advanced,
        ] {
            assert!(tab.sections().is_empty(), "{tab:?} must not add a sub-nav");
        }
    }

    /// A search jump or a pending-row click must open the section that actually draws the control.
    #[test]
    fn a_jump_opens_the_section_that_holds_the_field() {
        assert_eq!(Tab::Video.section_for_path("video.base_width"), Some(0));
        assert_eq!(Tab::Video.section_for_path("video.output_width"), Some(1));
        assert_eq!(Tab::Video.section_for_path("video.renderer"), Some(2));
        assert_eq!(Tab::Video.section_for_path("video.gpu_preview"), Some(3));
        assert_eq!(Tab::Recording.section_for_path("record.folder"), Some(0));
        assert_eq!(
            Tab::Recording.section_for_path("record.encoder.encoder"),
            Some(1)
        );
        assert_eq!(Tab::Recording.section_for_path("replay.seconds"), Some(2));
        assert_eq!(Tab::General.section_for_path("ui.theme"), None);
    }
}

#[cfg(test)]
mod output_mode_tests {
    use super::*;
    use crate::settings_diff::{diff, Baseline};

    fn settings(mode: OutputMode, vertical: Option<(u32, u32)>) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.base_width = 1920;
        s.video.base_height = 1080;
        s.video.vertical = vertical;
        s
    }

    /// The consequence under the switch is exactly the canvas (or canvases) the engine outputs and
    /// the sessions it opens, so a user can see the cost before pressing Go Live.
    #[test]
    fn the_consequence_names_each_canvas_and_the_session_count() {
        let sizes = [
            (OutputMode::Landscape, None, "1920 × 1080 · 1 session"),
            (
                OutputMode::Vertical,
                Some((1080, 1920)),
                "1080 × 1920 · 1 session",
            ),
            (
                OutputMode::Both,
                Some((1080, 1920)),
                "1920 × 1080 + 1080 × 1920 · 2 sessions",
            ),
        ];
        for (mode, vertical, want) in sizes {
            assert_eq!(output_consequence(&settings(mode, vertical)), want);
            assert!(
                !output_needs_vertical(&settings(mode, vertical)),
                "{mode:?}"
            );
        }

        // Without the vertical canvas, Vertical has no canvas at all and Both has only one, so
        // both say so and offer the inline fix instead of showing a second canvas that will not
        // exist.
        let no_vertical = settings(OutputMode::Vertical, None);
        assert_eq!(
            output_consequence(&no_vertical),
            "No vertical canvas · 1 session"
        );
        assert!(output_needs_vertical(&no_vertical));
        let both = settings(OutputMode::Both, None);
        assert_eq!(output_consequence(&both), "1920 × 1080 · 1 session");
        assert!(output_needs_vertical(&both));
        // Landscape never needs it: the vertical canvas is not part of that output.
        assert!(!output_needs_vertical(&settings(
            OutputMode::Landscape,
            None
        )));
    }

    /// The plain sentence is per mode, and Vertical's is the engine's own promise word for word.
    #[test]
    fn the_sentence_explains_the_selected_mode() {
        assert_eq!(
            output_sentence(OutputMode::Vertical),
            "Vertical records and streams the 9:16 canvas only; the horizontal canvas is not composed."
        );
        for mode in OutputMode::ALL {
            let sentence = output_sentence(mode);
            assert!(sentence.ends_with('.'), "{mode:?}");
            assert!(!sentence.contains("  "), "{mode:?}");
        }
        assert_ne!(
            output_sentence(OutputMode::Landscape),
            output_sentence(OutputMode::Both)
        );
    }

    /// Changing the mode is one pending row in Stream, with the encoder cost chip, whatever else
    /// the profile says; that is the row the spec asks the panel to show.
    #[test]
    fn changing_the_mode_is_one_stream_row_that_recreates_the_encoder() {
        let base = Settings::default();
        let mut live = base.clone();
        live.output = OutputMode::Both;
        let changes = diff(&Baseline::capture(&base), &live);
        assert_eq!(changes.len(), 1, "{changes:#?}");
        let change = &changes[0];
        assert_eq!(change.key_path, "output");
        assert_eq!(change.label, "Output mode");
        assert_eq!(change.section, crate::settings_diff::Section::Stream);
        assert_eq!(change.before.text, "Landscape (16:9)");
        assert_eq!(change.after.text, "Both (one of each)");
        assert_eq!(
            change.cost.map(|cost| cost.label()),
            Some("recreates the encoder on the next start")
        );
    }
}

#[cfg(test)]
mod output_switch_tests {
    use super::*;

    fn settings(mode: OutputMode, vertical: Option<(u32, u32)>) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.base_width = 1920;
        s.video.base_height = 1080;
        s.video.vertical = vertical;
        s
    }

    /// The Controls switch's toast: idle says exactly what the mode outputs; live never claims the
    /// running stream changed shape.
    #[test]
    fn the_toast_is_honest_about_a_live_output() {
        let vertical = settings(OutputMode::Vertical, Some((1080, 1920)));
        assert_eq!(
            output_apply_toast(&vertical, OutputMode::Vertical, false),
            "Output: Vertical · 1080 × 1920 · 1 session"
        );
        assert_eq!(
            output_apply_toast(&vertical, OutputMode::Vertical, true),
            "Output: Vertical · takes effect on the next start"
        );
        let both = settings(OutputMode::Both, Some((1080, 1920)));
        assert_eq!(
            output_apply_toast(&both, OutputMode::Both, false),
            "Output: Both · 1920 × 1080 + 1080 × 1920 · 2 sessions"
        );
        let landscape = settings(OutputMode::Landscape, None);
        assert_eq!(
            output_apply_toast(&landscape, OutputMode::Landscape, false),
            "Output: Landscape · 1920 × 1080 · 1 session"
        );
    }

    /// The accessible name the switch reports: the active label plus the real session count (Both
    /// without a vertical canvas is one session, because there is nothing to compose the second
    /// from).
    #[test]
    fn the_accessible_detail_counts_the_sessions_the_start_would_open() {
        let modes = [
            (OutputMode::Landscape, None, "1 session"),
            (OutputMode::Vertical, Some((1080, 1920)), "1 session"),
            (OutputMode::Both, Some((1080, 1920)), "2 sessions"),
            (OutputMode::Both, None, "1 session"),
        ];
        for (mode, vertical, want) in modes {
            let s = settings(mode, vertical);
            assert_eq!(output_sessions_text(&s), want, "{mode:?}");
            assert_eq!(
                output_session_count(&s),
                if want == "2 sessions" { 2 } else { 1 },
                "{mode:?}"
            );
        }
        // The two states the spec names, as the assembled accessible name.
        let vertical = settings(OutputMode::Vertical, Some((1080, 1920)));
        assert_eq!(
            format!(
                "Output mode: {}, {}",
                output_mode_name(vertical.output),
                output_sessions_text(&vertical)
            ),
            "Output mode: Vertical, 1 session"
        );
        let both = settings(OutputMode::Both, Some((1080, 1920)));
        assert_eq!(
            format!(
                "Output mode: {}, {}",
                output_mode_name(both.output),
                output_sessions_text(&both)
            ),
            "Output mode: Both, 2 sessions"
        );
        assert_eq!(output_mode_name(OutputMode::Landscape), "Landscape");
        assert_eq!(output_mode_name(OutputMode::Vertical), "Vertical");
        assert_eq!(output_mode_name(OutputMode::Both), "Both");
    }

    /// A mode the Controls switch shows sizes for must preview that mode's consequence, not the
    /// profile's current one.
    #[test]
    fn the_hover_previews_each_mode() {
        let s = settings(OutputMode::Landscape, Some((1080, 1920)));
        assert_eq!(
            output_consequence_for(&s, OutputMode::Both),
            "1920 × 1080 + 1080 × 1920 · 2 sessions"
        );
        assert_eq!(
            output_consequence_for(&s, OutputMode::Vertical),
            "1080 × 1920 · 1 session"
        );
    }
}

/// Headless egui tests for the surfaces that landed without coverage: the rail and page swap, the
/// Home cards/banner/presets, the pending panel and the footer. A real `egui::Context` runs the
/// app's own `SettingsWindow::show` and page methods; no window, no GPU, no engine. Assertions read
/// the recorded text shapes (their wording and positions) and the draft/model the UI produced.
#[cfg(test)]
mod egui_surface_tests {
    use super::*;

    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))
    }

    fn raw_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen()),
            events,
            ..Default::default()
        }
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        let modifiers = egui::Modifiers::default();
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ]
    }

    fn collect_texts(out: &egui::FullOutput, into: &mut Vec<(String, egui::Rect)>) {
        fn walk(shape: &egui::Shape, into: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    into.push((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, into);
                    }
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(&clipped.shape, into);
        }
    }

    fn texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        let mut all = Vec::new();
        collect_texts(out, &mut all);
        all
    }

    fn find_text(out: &egui::FullOutput, needle: &str, x_max: f32) -> Option<egui::Rect> {
        texts(out)
            .into_iter()
            .find(|(text, rect)| text == needle && rect.center().x < x_max)
            .map(|(_, rect)| rect)
    }

    /// A fixture whose values differ from every preset, so each preset click really writes rows.
    fn fixture() -> Settings {
        let mut s = Settings::default();
        s.stream.service = "Custom".into();
        s.stream.server = "rtmp://example.invalid/app".into();
        s.stream.encoder.encoder = "hevc_nvenc".into();
        s.stream.encoder.bitrate_kbps = 1234;
        s.stream.encoder.rate_control = RateControl::Vbr;
        s.stream.encoder.keyframe_interval_secs = 7;
        s.video.base_width = 1280;
        s.video.base_height = 720;
        s.video.output_width = 1280;
        s.video.output_height = 720;
        s.video.fps = 30;
        s.video.vertical = Some((1080, 1920));
        s.record.same_as_stream = false;
        s.record.format = RecordingFormat::Mp4;
        s.record.encoder.rate_control = RateControl::Cbr;
        s.record.encoder.bitrate_kbps = 1111;
        s.record.encoder.quality = 30;
        s.audio.desktop_device = Some("Speakers (Realtek)".into());
        s.audio.mic_enabled = false;
        s.ui.check_updates = false;
        s.record.folder = std::path::PathBuf::from(r"D:\Clips");
        s
    }

    fn known_facts() -> HardwareFacts {
        HardwareFacts {
            nvenc: true,
            adapter: "GPU: NVIDIA GeForce RTX 4070 Ti SUPER (Dx12)".into(),
            vendor: ferrous_core::GpuVendor::Nvidia,
        }
    }

    fn window_with(draft: Settings, tab: Tab) -> SettingsWindow {
        let mut w = SettingsWindow::new();
        w.open = true;
        w.draft = draft.clone();
        w.baseline = Some(settings_diff::Baseline::capture(&draft));
        w.tab = tab;
        w
    }

    fn run_settings(
        ctx: &egui::Context,
        w: &mut SettingsWindow,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let probe = ProbeState::Failed("headless: no FFmpeg probe".into());
        let mut out = ctx.run_pass(raw_input(events), |ctx| {
            let _ = w.show(ctx, &probe);
        });
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    fn run_ui(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut add: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(raw_input(events), |ui| add(ui));
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    /// Every old horizontal tab is still one rail row, the rail has no `More`, and every row
    /// opens the page whose header carries the same label. The click goes through `rail_item`'s
    /// real response; the title assertion reads the painted header text, not a constant.
    #[test]
    fn every_rail_item_opens_its_page_and_none_is_more() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Home);
        // Two frames: the window settles its position and finishes fading in before it paints
        // its labels (a first-run area is still animating on the very first pass).
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let out = run_settings(&ctx, &mut w, Vec::new());
        let header_left = texts(&out)
            .into_iter()
            .find(|(text, _)| text == "Settings")
            .map(|(_, rect)| rect.left())
            .expect("the Settings header is painted");
        let rail_right = header_left + RAIL_W + theme::SPACE_XL;

        // The rail's order is the page order, and each old tab appears exactly once.
        let rail_tabs: Vec<Tab> = RAIL
            .iter()
            .flat_map(|group| group.items.iter().copied())
            .collect();
        assert_eq!(rail_tabs, TAB_ORDER);
        for old in OLD_TABS {
            assert_eq!(
                rail_tabs.iter().filter(|tab| *tab == old).count(),
                1,
                "{old:?} is not reachable from the rail"
            );
        }

        let mut last = out;
        for tab in TAB_ORDER {
            // The rail row clicks through the same response the app uses.
            let pos = find_text(&last, tab.label(), rail_right)
                .map(|rect| rect.center())
                .unwrap_or_else(|| panic!("rail row {:?} is not painted", tab.label()));
            let _ = run_settings(&ctx, &mut w, click_events(pos));
            assert_eq!(
                w.tab,
                *tab,
                "clicking {:?} must select its page",
                tab.label()
            );

            // And that page paints its own title (same label) in the page column.
            let page = run_settings(&ctx, &mut w, Vec::new());
            let title = texts(&page)
                .into_iter()
                .find(|(text, rect)| text == tab.label() && rect.center().x > rail_right);
            assert!(
                title.is_some(),
                "{:?} page did not paint its title",
                tab.label()
            );
            assert!(
                !texts(&page).iter().any(|(text, _)| text == "More"),
                "the old More tab must not be painted"
            );
            last = page;
        }
    }

    /// The canvas-header and Settings footer live outside the page body: switching pages keeps the
    /// pending panel and the footer's widgets and counts identical.
    #[test]
    fn switching_pages_keeps_the_pending_panel_and_footer_stable() {
        let mut w = window_with(fixture(), Tab::Stream);
        w.draft.stream.service = "YouTube (RTMPS)".into();
        w.draft.stream.encoder.bitrate_kbps = 4321;
        w.show_diff = true;
        let baseline = w.baseline.clone().unwrap();
        let changes = settings_diff::diff(&baseline, &w.draft);
        assert_eq!(changes.len(), 2, "two independent fields, two rows");
        let summary = settings_diff::summary(&changes).to_string();

        let ctx = egui::Context::default();
        // Warm the window: its first pass is still fading in and paints no labels.
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let footer = "Nothing is live until you press OK";
        let counts = |out: &egui::FullOutput| {
            let all = texts(out);
            let count = |label: &str| all.iter().filter(|(text, _)| text == label).count();
            (
                all.iter().filter(|(text, _)| *text == summary).count(),
                count(footer),
                count("OK"),
                count("Apply"),
                count("Cancel"),
                count("Revert all"),
            )
        };

        let mut seen = None;
        for tab in [Tab::Stream, Tab::Video, Tab::Audio] {
            w.tab = tab;
            let out = run_settings(&ctx, &mut w, Vec::new());
            let here = counts(&out);
            assert_eq!(
                here,
                (1, 1, 1, 1, 1, 2),
                "{tab:?}: the summary once, the footer line once, the four actions and the \
                 panel/footer pair of Revert all"
            );
            if let Some(before) = seen {
                assert_eq!(here, before, "a page swap must not move the footer");
            }
            seen = Some(here);
        }
    }

    /// The Home cards are painted from the fixture: the live values are the strings the person
    /// reads, and all four cards are present.
    #[test]
    fn home_cards_paint_the_fixture_values() {
        let mut w = window_with(fixture(), Tab::Home);
        w.facts = known_facts();
        let ctx = egui::Context::default();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        let all = texts(&out);
        let has = |needle: &str| {
            all.iter().any(|(text, _)| text == needle)
                || all.iter().any(|(text, _)| text.contains(needle))
        };
        for title in ["Hardware", "Output", "Audio", "Files & updates"] {
            assert!(has(title), "missing {title} card");
        }
        assert!(has("NVIDIA GeForce RTX 4070 Ti SUPER"));
        assert!(has("1280 × 720 · 30 fps"));
        assert!(has("Custom"));
        assert!(has("1234 kbps"));
        assert!(
            all.iter()
                .any(|(text, _)| text.starts_with("MP4") && text.contains("1111 kbps")),
            "the Recording row must read the fixture's container and encoder"
        );
        assert!(has("Speakers (Realtek)"));
        assert!(has("Off"));
        assert!(has("D:\\Clips"));
        assert!(has("Manual only"));
        assert!(has("NVENC available"));
    }

    /// The recommendation banner is absent exactly while the draft is on the recommendation, and
    /// appears (with the field and both values) once one recommended field differs.
    #[test]
    fn the_recommendation_banner_only_appears_for_a_difference() {
        let facts = known_facts();
        let ctx = egui::Context::default();
        let mut w = window_with(Settings::recommended(&facts), Tab::Home);
        w.facts = facts.clone();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        assert!(
            !texts(&out)
                .iter()
                .any(|(text, _)| text.contains("differs from the recommendation")),
            "an on-recommendation draft must not show the banner"
        );

        w.draft.stream.encoder.encoder = "libx264".into();
        let out = run_ui(&ctx, Vec::new(), |ui| w.home_page(ui));
        let all = texts(&out);
        assert!(
            all.iter()
                .any(|(text, _)| text == "1 setting differs from the recommendation"),
            "the banner is missing: {:?}",
            all.iter().map(|(text, _)| text).collect::<Vec<_>>()
        );
        assert!(all
            .iter()
            .any(|(text, _)| text.contains("stream.encoder.encoder")));
        assert!(all.iter().any(|(text, _)| text == "Review"));
    }

    /// The presets row paints five cards, and clicking each card's own button writes exactly the
    /// rows `settings_diff` predicts for that preset.
    #[test]
    fn every_home_preset_paints_and_clicking_it_fills_the_pending_rows() {
        assert_eq!(presets::all().len(), 5, "five preset cards");
        let ctx = egui::Context::default();
        for preset in presets::all() {
            let base = fixture();
            let mut w = window_with(base.clone(), Tab::Home);
            let baseline = w.baseline.clone().unwrap();
            let expected = settings_diff::diff(&baseline, &preset.applied(&base));
            assert!(
                !expected.is_empty(),
                "{} must write at least one row",
                preset.name
            );

            // Paint the row, find this card's button by its name and the button under it.
            let out = run_ui(&ctx, Vec::new(), |ui| {
                ui.set_width(1300.0);
                w.home_presets(ui);
            });
            let all = texts(&out);
            assert!(
                all.iter().any(|(text, _)| text == preset.name),
                "{} card is missing",
                preset.name
            );
            let name_rect = all
                .iter()
                .find(|(text, _)| text == preset.name)
                .map(|(_, rect)| *rect)
                .unwrap();
            let button = all
                .iter()
                .filter(|(text, rect)| {
                    text == "Preview changes"
                        && rect.top() > name_rect.bottom()
                        && (rect.center().x - name_rect.center().x).abs() < 180.0
                })
                .min_by(|a, b| a.1.top().total_cmp(&b.1.top()))
                .map(|(_, rect)| *rect)
                .unwrap_or_else(|| panic!("{} has no Preview changes button", preset.name));

            let _ = run_ui(&ctx, click_events(button.center()), |ui| {
                ui.set_width(1300.0);
                w.home_presets(ui);
            });
            assert_eq!(w.preset_id, Some(preset.id));
            assert_eq!(
                settings_diff::diff(&baseline, &w.draft),
                expected,
                "{} clicked the wrong pending rows",
                preset.name
            );
        }
    }

    /// The pending panel is one row per changed field, Revert all restores the baseline, and the
    /// footer's left text is not a second copy of the count.
    #[test]
    fn the_pending_panel_has_one_row_per_change_and_reverts_all() {
        let mut draft = fixture();
        let baseline = settings_diff::Baseline::capture(&draft);
        draft.stream.service = "YouTube (RTMPS)".into();
        draft.stream.encoder.bitrate_kbps = 4321;
        let changes = settings_diff::diff(&baseline, &draft);
        assert_eq!(changes.len(), 2, "one row per changed field");

        let mut w = window_with(fixture(), Tab::Stream);
        w.draft = draft.clone();
        w.baseline = Some(baseline.clone());
        w.show_diff = true;

        let ctx = egui::Context::default();
        let out = run_ui(&ctx, Vec::new(), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &changes);
        });
        let all = texts(&out);
        for change in &changes {
            assert!(
                all.iter().any(|(text, _)| text == &change.label),
                "row {} is missing",
                change.label
            );
        }
        assert_eq!(
            all.iter().filter(|(text, _)| text == "→").count(),
            changes.len(),
            "the panel paints exactly one row per change"
        );

        let pos = all
            .iter()
            .find(|(text, _)| text == "Revert all")
            .map(|(_, rect)| rect.center())
            .expect("the pending panel's Revert all is painted");
        let after_changes = settings_diff::diff(&baseline, &w.draft);
        let _ = run_ui(&ctx, click_events(pos), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &after_changes);
        });
        assert_eq!(
            w.draft,
            baseline.settings().clone(),
            "Revert all restores the baseline"
        );
        assert!(settings_diff::diff(&baseline, &w.draft).is_empty());
        let empty = settings_diff::diff(&baseline, &w.draft);
        let after = run_ui(&ctx, Vec::new(), |ui| {
            ui.set_width(900.0);
            w.pending_bar(ui, &empty);
        });
        assert!(
            !texts(&after).iter().any(|(text, _)| text == "Revert all"),
            "the panel disappears with nothing left to revert"
        );
    }

    /// The footer's left text is its own sentence, never the change count the pending panel shows.
    #[test]
    fn the_footer_left_text_is_not_a_second_change_count() {
        let mut w = window_with(fixture(), Tab::Stream);
        w.draft.stream.encoder.bitrate_kbps = 4321;
        let baseline = w.baseline.clone().unwrap();
        let summary = settings_diff::summary(&settings_diff::diff(&baseline, &w.draft)).to_string();

        let ctx = egui::Context::default();
        let _ = run_settings(&ctx, &mut w, Vec::new());
        let out = run_settings(&ctx, &mut w, Vec::new());
        let all = texts(&out);
        let footer_text = all
            .iter()
            .find(|(text, _)| text == "Nothing is live until you press OK")
            .map(|(text, _)| text.clone())
            .expect("the footer should say what OK does");
        assert_ne!(footer_text, summary, "the footer is not the count again");
        assert!(
            !footer_text.contains("change"),
            "the footer's left text is not a second change count"
        );
        assert_eq!(
            all.iter().filter(|(text, _)| text == &summary).count(),
            1,
            "the count appears once, in the pending bar"
        );
    }

    // ------------------------------------------------------ DPI: rail scroll, floor, hover

    fn raw_input_on(screen: egui::Rect, events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        }
    }

    fn run_settings_on(
        ctx: &egui::Context,
        w: &mut SettingsWindow,
        screen: egui::Rect,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let probe = ProbeState::Failed("headless: no FFmpeg probe".into());
        let mut out = ctx.run_pass(raw_input_on(screen, events), |ctx| {
            let _ = w.show(ctx, &probe);
        });
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    /// A wheel notch over `pos`; negative moves the content up (scrolls down).
    fn wheel(pos: egui::Pos2, dy: f32) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Text that is actually inside its clip rect: a row of a scroll area is only on screen when
    /// its own rect lies within the viewport it was clipped to.
    fn visible_texts(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, clip: egui::Rect, into: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    let rect = text.visual_bounding_rect();
                    if clip.contains_rect(rect) {
                        into.push((text.galley.text().to_owned(), rect));
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, clip, into);
                    }
                }
                _ => {}
            }
        }
        let mut all = Vec::new();
        for clipped in &out.shapes {
            walk(&clipped.shape, clipped.clip_rect, &mut all);
        }
        all
    }

    fn is_visible(out: &egui::FullOutput, needle: &str) -> bool {
        visible_texts(out).iter().any(|(text, _)| text == needle)
    }

    /// The rail is a fixed 240 pt column with a vertical scroll: it scrolls when its eight rows do
    /// not fit the dialog body and does not when they do. Asserted through egui's own
    /// `ScrollAreaOutput`, not a screenshot.
    #[test]
    fn the_rail_scrolls_only_when_its_rows_do_not_fit() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Home);
        let rail_at = |ctx: &egui::Context, w: &mut SettingsWindow, height: f32| {
            let mut got = None;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(RAIL_W, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        got = Some(w.rail(ui, &[]));
                    },
                );
            });
            out.textures_delta.clear();
            got.expect("the rail lays out once")
        };

        // A tall body: every row fits and the rail has nothing to scroll.
        let tall = rail_at(&ctx, &mut w, 600.0);
        assert!(
            tall.content_size.y <= tall.inner_rect.height() + 0.5,
            "content {} pt in a {} pt viewport must not scroll",
            tall.content_size.y,
            tall.inner_rect.height()
        );

        // 150 % on 1280×800 leaves a 365 pt body; the eight rows do not fit and the rail scrolls.
        let short = rail_at(&ctx, &mut w, 300.0);
        assert!(
            short.content_size.y > short.inner_rect.height() + 0.5,
            "content {} pt in a {} pt viewport should scroll",
            short.content_size.y,
            short.inner_rect.height()
        );
        assert_eq!(short.state.offset().y, 0.0, "the rail opens at the top");
        // The last row is part of the content, so reaching it is a scroll rather than a lost row.
        assert!(short.content_size.y >= 8.0 * theme::control_height());
    }

    /// The dialog's floor is the 760 × 420 design minimum clamped to the work area: on a 150 %
    /// 1280 × 800 display it is the design floor, at `ui_scale 2.0` it is the work area.
    #[test]
    fn the_settings_floor_never_exceeds_the_work_area() {
        assert_eq!(
            settings_floor(Some(Vec2::new(853.0, 501.0))),
            egui::vec2(760.0, 420.0),
            "the design floor fits a 150 % work area"
        );
        assert_eq!(
            settings_floor(Some(Vec2::new(640.0, 400.0))),
            egui::vec2(640.0, 400.0),
            "ui_scale 2.0: the floor is the work area"
        );
        // Per axis, like the main window's floor.
        assert_eq!(
            settings_floor(Some(Vec2::new(640.0, 900.0))),
            egui::vec2(640.0, 420.0)
        );
        assert_eq!(settings_floor(None), egui::vec2(760.0, 420.0));
        for area in [
            Vec2::new(320.0, 240.0),
            Vec2::new(853.0, 501.0),
            Vec2::new(1024.0, 640.0),
            Vec2::new(1920.0, 1040.0),
        ] {
            let floor = settings_floor(Some(area));
            assert!(floor.x <= area.x + 0.01 && floor.y <= area.y + 0.01);
            assert_eq!(
                floor,
                egui::vec2(760.0f32.min(area.x), 420.0f32.min(area.y))
            );
        }
    }

    /// The GPU-frames hover states the per-picture behaviour, and the old reconnect/restart promise
    /// is gone from the shipped sentence and from the tooltip the checkbox actually shows.
    #[test]
    fn the_link_gpu_hover_says_the_setting_applies_to_the_next_picture() {
        assert!(GPU_LINK_FRAMES_TIP.contains(
            "Applies to the next picture: the compositor re-evaluates it when the setting changes, so no reconnect is needed."
        ));
        assert!(
            !GPU_LINK_FRAMES_TIP.contains("Takes effect when the Link reconnects or on restart.")
        );
        assert!(!GPU_LINK_FRAMES_TIP.contains("on restart"));

        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Video);
        // The GPU rows live under Video → Performance (the page's fourth section).
        w.sub = 3;
        // Tall enough that the whole section is on screen, so the checkbox can be hovered.
        let tall = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1600.0));
        // Warm the window's fade-in: the first pass paints `Shape::Noop` while its opacity is 0.
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let first = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let label = "Keep Ferrous Link pictures on the GPU (experimental)";
        let at = find_text(&first, label, f32::INFINITY).unwrap_or_else(|| {
            panic!(
                "the GPU-frames checkbox is painted; saw {:?}",
                texts(&first)
            )
        });
        let center = at.center();
        // Hover it and keep the pointer still past `tooltip_delay` (0.5 s at the headless dt).
        let mut out = run_settings_on(&ctx, &mut w, tall, vec![egui::Event::PointerMoved(center)]);
        for _ in 0..50 {
            out = run_settings_on(&ctx, &mut w, tall, Vec::new());
        }
        assert!(
            visible_texts(&out)
                .iter()
                .any(|(text, _)| text.contains("no reconnect is needed")),
            "the checkbox's tooltip shows the new sentence"
        );
    }

    /// The GPU-priority hover says the raise happens on apply, matching the engine
    /// (`video_actions().gpu_priority` → `raise_gpu_priority()`), and that turning it off waits for
    /// a restart because Windows cannot lower it again. Asserted on the shipped string and on the
    /// tooltip the checkbox actually shows.
    #[test]
    fn the_gpu_priority_hover_says_it_applies_immediately() {
        assert!(GPU_PRIORITY_TIP.contains(
            "Applies immediately: turning it on raises the process's GPU scheduling priority when you press OK."
        ));
        assert!(GPU_PRIORITY_TIP.contains("turning it off takes effect on restart"));
        assert!(!GPU_PRIORITY_TIP.contains("Takes effect on restart."));
        assert!(!GPU_PRIORITY_TIP.contains("Takes effect on restart"));

        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Video);
        w.sub = 3;
        let tall = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 1600.0));
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let _ = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let first = run_settings_on(&ctx, &mut w, tall, Vec::new());
        let label = "Schedule Ferrous Studio's GPU work ahead of other programs";
        let at = find_text(&first, label, f32::INFINITY).unwrap_or_else(|| {
            panic!(
                "the GPU-priority checkbox is painted; saw {:?}",
                texts(&first)
            )
        });
        let mut out = run_settings_on(
            &ctx,
            &mut w,
            tall,
            vec![egui::Event::PointerMoved(at.center())],
        );
        for _ in 0..50 {
            out = run_settings_on(&ctx, &mut w, tall, Vec::new());
        }
        assert!(
            visible_texts(&out)
                .iter()
                .any(|(text, _)| text.contains("Applies immediately")),
            "the checkbox's tooltip says the raise happens on apply"
        );
    }

    /// With a long page in a 150 % window body, scrolling reaches its last row while the rail stays
    /// at the top: the new rail scroll did not steal the page's height or scroll. The Hotkeys page
    /// is the longest single-scroll form and ends with "+ Add hotkey" and its hint.
    #[test]
    fn a_long_page_reaches_its_last_row_with_the_rail_at_the_top() {
        let ctx = egui::Context::default();
        let mut w = window_with(fixture(), Tab::Hotkeys);
        w.work_area = Some(egui::vec2(853.0, 501.0));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(853.0, 533.0));
        let _ = run_settings_on(&ctx, &mut w, screen, Vec::new());
        // The body sits right of the 240 pt rail.
        let body = egui::pos2(520.0, 300.0);
        let reached = |out: &egui::FullOutput| {
            is_visible(out, "+ Add hotkey")
                && visible_texts(out)
                    .iter()
                    .any(|(text, _)| text.contains("Registered means Windows accepted the chord"))
        };
        let mut out = run_settings_on(&ctx, &mut w, screen, wheel(body, -600.0));
        for _ in 0..60 {
            if reached(&out) {
                break;
            }
            out = run_settings_on(&ctx, &mut w, screen, wheel(body, -600.0));
        }
        assert!(
            reached(&out),
            "the form scrolls to its last row (+ Add hotkey and its hint)"
        );
        assert!(
            is_visible(&out, "Home"),
            "the rail is still at the top while the page scrolls"
        );
    }
}
