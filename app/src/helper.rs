//! Eric: the pre-stream helper.
//!
//! Before Go Live, Eric looks at the settings that actually break a stream — an empty
//! destination, a scene with no picture, an encoder the PC cannot run, a bitrate the
//! resolution cannot live on, audio that is muted by configuration — and points at the exact
//! Settings tab and setting that fixes each one. He never probes a device, reads a file or
//! waits on the network: [`EngineStatus`] is a snapshot the shell already has, and every rule
//! is a handful of comparisons.
//!
//! The character lives in [`crate::eric`]. He is drawn procedurally, blinks and twitches on a
//! deterministic LCG schedule, and speaks one short quip per rule before the plain
//! explanation. Both switches (`eric_animated`, `eric_quips`) and the "Don't show this again"
//! flag (`eric_dismissed`) are persisted in `settings.ui`.
//!
//! Wiring into `app/src/app.rs` is in `docs/archive/APP-ERIC.md`; this module deliberately has no
//! dependency on the app shell apart from `theme`/`widgets`, so it can be checked on its own.

#![allow(dead_code)] // the app.rs lane adds the hooks (see docs/archive/APP-ERIC.md)

use std::collections::HashSet;
use std::time::Duration;

use eframe::egui::{self, Align, Layout, RichText};
use ferrous_core::{Canvas, EncoderSettings, RateControl, Settings};

use crate::eric::{Eric, Mood, Prefs};
use crate::icons::{self, Icon};
use crate::{kit, theme};

/// How badly an advice blocks a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Starting would fail, or produce something nobody can watch.
    Blocker,
    /// Starting works, but the result is worse than it needs to be.
    Warning,
    /// A habit worth changing; never a reason to hold the stream.
    Tip,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Blocker => "Fix first",
            Self::Warning => "Warning",
            Self::Tip => "Tip",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Self::Blocker => theme::live(),
            Self::Warning => theme::warn(),
            Self::Tip => theme::accent(),
        }
    }
}

/// A Settings page, by the same keys `SettingsWindow::open_at` accepts. Kept in step with
/// `settings_ui::index()` by test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Stream,
    Recording,
    Video,
    Audio,
    Hotkeys,
    Link,
    Advanced,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 8] = [
        Self::General,
        Self::Stream,
        Self::Recording,
        Self::Video,
        Self::Audio,
        Self::Hotkeys,
        Self::Link,
        Self::Advanced,
    ];

    /// The key `SettingsWindow::open_at` takes.
    pub fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Stream => "stream",
            Self::Recording => "recording",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Hotkeys => "hotkeys",
            Self::Link => "link",
            Self::Advanced => "advanced",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Stream => "Stream",
            Self::Recording => "Recording",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Hotkeys => "Hotkeys",
            Self::Link => "Ferrous Link",
            Self::Advanced => "Advanced",
        }
    }
}

/// Where a row's "Fix it" goes.
///
/// The Settings variant is the shape the dialog can act on: a tab key, plus the name of a real
/// entry from `settings_ui::index()` when one names the setting (`None` when the exact control
/// has no index entry, e.g. the stream's audio-track picker). The other two cover the two
/// blockers no Settings page can fix — an empty scene and a source that needs selecting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    Settings {
        tab: SettingsTab,
        field: Option<&'static str>,
        label: String,
    },
    AddSource {
        label: String,
    },
    Source {
        id: u64,
        label: String,
    },
    /// Nothing to click: a passed check or an in-flight row. The panel hides its button.
    None {
        label: String,
    },
}

impl Fix {
    pub fn label(&self) -> &str {
        match self {
            Self::Settings { label, .. }
            | Self::AddSource { label }
            | Self::Source { label, .. }
            | Self::None { label } => label,
        }
    }

    /// The hover text: the exact destination of the click.
    pub fn hint(&self) -> String {
        match self {
            Self::Settings { tab, field, .. } => match field {
                Some(f) => format!("Open Settings → {} → {f}", tab.label()),
                None => format!("Open Settings → {}", tab.label()),
            },
            Self::AddSource { .. } => "Open Add Source".into(),
            Self::Source { .. } => "Select it in the Sources list".into(),
            Self::None { .. } => "No action needed".into(),
        }
    }

    /// True when the row should not offer "Fix it →".
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None { .. })
    }
}

/// One thing worth saying before going live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    /// Stable rule name; also the key for Eric's quip.
    pub id: &'static str,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub fix: Fix,
}

/// Eric's view of the engine: cheap facts the shell already holds.
///
/// This is not [`ferrous_engine::EngineStatus`] — that snapshot has no scene contents and no
/// probe verdict, which is exactly what these rules need. The shell builds this once when the
/// panel is opened (see `docs/archive/APP-ERIC.md`), never per frame.
#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    /// The scene that will go live.
    pub scene: String,
    pub sources: Vec<SourceState>,
    /// Encoders that passed the startup probe, by FFmpeg name. `None` = still probing, so
    /// Eric says nothing about encoders rather than guessing.
    pub working_encoders: Option<Vec<String>>,
    /// FFmpeg was found and probed. `None` = unknown.
    pub ffmpeg_found: Option<bool>,
    /// The replay buffer is armed (an extra encoder is running or about to be).
    pub replay_active: bool,
    pub streaming: bool,
    pub recording: bool,
    /// Monitors the capture crate can see, for a display capture that moved.
    pub monitors: usize,
}

/// One source in the current scene, as much as Eric needs.
#[derive(Clone, Debug, Default)]
pub struct SourceState {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    /// Draws a picture (not an audio-only source such as Application Audio).
    pub video: bool,
    /// Feeds the mixer.
    pub audio: bool,
    pub audio_muted: bool,
    /// Mixer track mask, bit 0 = track 1.
    pub audio_tracks: u32,
    pub audio_volume: f32,
    /// The engine's complaint about this source, if it has one.
    pub error: Option<String>,
    /// A display capture's monitor index.
    pub display: Option<usize>,
}

/// Every rule id, for docs and for the test that keeps a quip on each one.
pub const RULE_IDS: &[&str] = &[
    "destination",
    "key-space",
    "scene-empty",
    "scene-hidden",
    "scene-unavailable",
    "ffmpeg",
    "encoder",
    "twitch-codec",
    "bitrate-low",
    "bitrate-high",
    "4k-software",
    "audio-muted",
    "audio-unrouted",
    "canvas-scale",
    "fps-high",
    "keyframe",
    "vertical-off",
    "record-same",
    "replay-headroom",
    "no-hotkeys",
];

/// The pre-stream check. Honours "Don't show this again": blockers always survive, warnings and
/// tips do not. Use [`check_my_setup`] for the on-demand palette entry, which ignores the flag.
pub fn pre_stream_advice(settings: &Settings, status: &EngineStatus) -> Vec<Advice> {
    let mut out = collect(settings, status);
    if settings.ui.eric_dismissed {
        out.retain(|a| a.severity == Severity::Blocker);
    }
    out
}

/// The same checks, always complete: what "Check my setup" runs.
pub fn check_my_setup(settings: &Settings, status: &EngineStatus) -> Vec<Advice> {
    collect(settings, status)
}

fn collect(settings: &Settings, status: &EngineStatus) -> Vec<Advice> {
    let mut out = Vec::new();
    let outputs = outputs(settings);

    // Blockers first: each of these means the stream cannot start or cannot be watched.
    if let Some(a) = destination_advice(settings) {
        out.push(a);
    }
    if let Some(a) = key_space_advice(settings) {
        out.push(a);
    }
    if let Some(a) = scene_advice(status) {
        out.push(a);
    }
    if let Some(a) = ffmpeg_advice(&outputs, status) {
        out.push(a);
    }
    if let Some(a) = encoder_advice(&outputs, status) {
        out.push(a);
    }
    if let Some(a) = twitch_codec_advice(&outputs) {
        out.push(a);
    }

    // Warnings: the stream starts, but it is not the stream it should be.
    if let Some(a) = bitrate_advice(settings) {
        out.push(a);
    }
    if let Some(a) = software_4k_advice(settings) {
        out.push(a);
    }
    if let Some(a) = audio_advice(settings, status) {
        out.push(a);
    }
    if let Some(a) = canvas_advice(settings) {
        out.push(a);
    }
    if let Some(a) = fps_advice(settings) {
        out.push(a);
    }
    if let Some(a) = keyframe_advice(&outputs) {
        out.push(a);
    }
    if let Some(a) = vertical_advice(settings) {
        out.push(a);
    }

    // Tips: worth knowing, never a reason to wait.
    if let Some(a) = hotkeys_advice(settings) {
        out.push(a);
    }
    if let Some(a) = record_same_advice(settings) {
        out.push(a);
    }
    if let Some(a) = replay_advice(settings, status) {
        out.push(a);
    }

    let out = dedupe(out);
    let mut out = out;
    // Stable: severity first, then the rule order above.
    out.sort_by_key(|a| a.severity);
    out
}

fn advice(id: &'static str, severity: Severity, title: String, detail: String, fix: Fix) -> Advice {
    Advice {
        id,
        severity,
        title,
        detail,
        fix,
    }
}

fn settings_fix(tab: SettingsTab, field: Option<&'static str>, label: &str) -> Fix {
    Fix::Settings {
        tab,
        field,
        label: label.to_string(),
    }
}

fn dedupe(mut advice: Vec<Advice>) -> Vec<Advice> {
    let mut seen = HashSet::new();
    advice.retain(|a| seen.insert(a.title.clone()));
    advice
}

// ---------------------------------------------------------------------------------------------
// Destinations

fn configured(server: &str, key: &str) -> bool {
    let server = server.trim();
    // SRT and WHIP carry their credentials in the URL or accept an empty key; the app's Go Live
    // path only insists on a key for RTMP, and Eric follows the app rather than inventing a rule.
    !server.is_empty()
        && (!key.trim().is_empty() || !server.to_ascii_lowercase().starts_with("rtmp"))
}

fn main_configured(s: &Settings) -> bool {
    configured(&s.stream.server, &s.stream.key)
}

fn any_destination_enabled(s: &Settings) -> bool {
    s.destinations.iter().any(|d| d.enabled)
}

fn destination_advice(s: &Settings) -> Option<Advice> {
    let prompt_ready = s
        .destinations
        .iter()
        .any(|d| d.enabled && (d.ask_each_time || configured(&d.server, &d.key)));
    if main_configured(s) || prompt_ready {
        return None;
    }
    let server = s.stream.server.trim();
    let late = s
        .destinations
        .iter()
        .find(|d| d.enabled && !d.ask_each_time && !configured(&d.server, &d.key));

    let (field, label, detail) = if let Some(d) = late {
        (
            Some("Multistream destinations"),
            "Fill in the destination",
            format!(
                "“{}” is enabled but has no server or key, and the main stream has none either. Fill it in, or put your stream key in the main slot above.",
                d.name
            ),
        )
    } else if server.is_empty() {
        (
            Some("Stream service and server"),
            "Choose a server",
            "Pick your service in Settings → Stream. Without a server there is nowhere to send the stream.".into(),
        )
    } else {
        (
            Some("Stream key"),
            "Open the stream key",
            "Paste the stream key from your service's dashboard into Settings → Stream. It is long; copy all of it.".into(),
        )
    };
    Some(advice(
        "destination",
        Severity::Blocker,
        "Nothing to stream to".into(),
        detail,
        settings_fix(SettingsTab::Stream, field, label),
    ))
}

fn key_space_advice(s: &Settings) -> Option<Advice> {
    let bad_main =
        !s.stream.key.trim().is_empty() && s.stream.key.chars().any(|c| c.is_whitespace());
    let bad_dest = s
        .destinations
        .iter()
        .find(|d| !d.key.trim().is_empty() && d.key.chars().any(|c| c.is_whitespace()));
    if !bad_main && bad_dest.is_none() {
        return None;
    }
    let where_ = match bad_dest {
        Some(d) if !bad_main => format!("“{}”", d.name),
        _ => "your main stream".into(),
    };
    Some(advice(
        "key-space",
        Severity::Blocker,
        "A stream key has stray whitespace".into(),
        format!(
            "The key for {where_} contains a space, tab or line break. Services reject the whole key in that case. Copy it again from the dashboard; it is one unbroken string."
        ),
        settings_fix(SettingsTab::Stream, Some("Stream key"), "Fix the stream key"),
    ))
}

// ---------------------------------------------------------------------------------------------
// The picture

fn source_works(source: &SourceState, monitors: usize) -> bool {
    source.error.is_none() && source.display.is_none_or(|d| d < monitors.max(1))
}

fn scene_advice(status: &EngineStatus) -> Option<Advice> {
    let scene = if status.scene.trim().is_empty() {
        "this scene"
    } else {
        &status.scene
    };
    let add = || Fix::AddSource {
        label: "Add a source".into(),
    };
    if status.sources.is_empty() {
        return Some(advice(
            "scene-empty",
            Severity::Blocker,
            format!("“{scene}” is empty"),
            "You would send a blank picture. Add a screen, window, game or camera first.".into(),
            add(),
        ));
    }
    let video: Vec<&SourceState> = status.sources.iter().filter(|s| s.video).collect();
    if video.is_empty() {
        return Some(advice(
            "scene-empty",
            Severity::Blocker,
            format!("“{scene}” has no picture"),
            "The scene only has audio sources. Add a screen, window, game, image or camera.".into(),
            add(),
        ));
    }
    let visible: Vec<&SourceState> = video.iter().copied().filter(|s| s.visible).collect();
    if visible.is_empty() {
        let first = video[0];
        return Some(advice(
            "scene-hidden",
            Severity::Blocker,
            format!("Everything in “{scene}” is hidden"),
            "Click the eye next to a source in the Sources list to show it. Nobody can watch a hidden scene."
                .into(),
            Fix::Source {
                id: first.id,
                label: format!("Select “{}”", first.name),
            },
        ));
    }
    if visible.iter().any(|s| source_works(s, status.monitors)) {
        return None;
    }
    // Every visible picture source failed. Name the most actionable one.
    let broken = visible
        .iter()
        .find(|s| s.display.is_some_and(|d| d >= status.monitors.max(1)))
        .copied()
        .unwrap_or(visible[0]);
    let detail = match broken.display {
        Some(d) if d >= status.monitors.max(1) => format!(
            "“{}” is set to display {}, but only {} found. Pick another display in the source's properties.",
            broken.name,
            d + 1,
            status.monitors.max(1)
        ),
        _ => match &broken.error {
            Some(e) => format!(
                "“{}” stopped: {e}. Re-pick the display or window in its properties, or remove it and add a fresh capture.",
                broken.name
            ),
            None => format!(
                "“{}” is visible but the engine is not producing a picture from it. Re-pick the display or window in its properties.",
                broken.name
            ),
        },
    };
    Some(advice(
        "scene-unavailable",
        Severity::Blocker,
        "The display capture is not available".into(),
        detail,
        Fix::Source {
            id: broken.id,
            label: format!("Check “{}”", broken.name),
        },
    ))
}

// ---------------------------------------------------------------------------------------------
// Encoders

fn is_hardware_encoder(name: &str) -> bool {
    name.contains("nvenc")
        || name.contains("_amf")
        || name.contains("_qsv")
        || name.contains("d3d12va")
        || name.contains("_vulkan")
        || name.starts_with("mf_")
}

fn is_software_encoder(name: &str) -> bool {
    name.starts_with("lib") || name == "x264"
}

/// The outputs a stream would really open: the main stream (unless only destinations are
/// configured) plus every enabled destination.
struct Out<'a> {
    label: String,
    size: (u32, u32),
    encoder: &'a EncoderSettings,
    server: &'a str,
    audio_track: usize,
}

fn main_size(v: &ferrous_core::VideoSettings) -> (u32, u32) {
    let base = (v.base_width.max(2), v.base_height.max(2));
    if v.output_width == 0 || v.output_height == 0 {
        base
    } else {
        (v.output_width, v.output_height)
    }
}

fn canvas_size(v: &ferrous_core::VideoSettings, canvas: Canvas) -> (u32, u32) {
    match canvas {
        Canvas::Vertical => v.vertical.unwrap_or_else(|| main_size(v)),
        Canvas::Main => main_size(v),
    }
}

fn outputs(s: &Settings) -> Vec<Out<'_>> {
    let mut out = Vec::new();
    if main_configured(s) || !any_destination_enabled(s) {
        out.push(Out {
            label: "your stream".into(),
            size: main_size(&s.video),
            encoder: &s.stream.encoder,
            server: &s.stream.server,
            audio_track: s.stream.audio_track,
        });
    }
    for d in s.destinations.iter().filter(|d| d.enabled) {
        let size = if d.output_width > 0 && d.output_height > 0 {
            (d.output_width, d.output_height)
        } else {
            canvas_size(&s.video, d.canvas)
        };
        out.push(Out {
            label: format!("“{}”", d.name),
            size,
            encoder: &d.encoder,
            server: &d.server,
            audio_track: d.audio_track,
        });
    }
    out
}

fn ffmpeg_advice(outputs: &[Out<'_>], status: &EngineStatus) -> Option<Advice> {
    if status.ffmpeg_found != Some(false) {
        return None;
    }
    // Media Foundation encoders run in-process; everything else goes through FFmpeg.
    if outputs.iter().all(|o| o.encoder.encoder.starts_with("mf_")) {
        return None;
    }
    Some(advice(
        "ffmpeg",
        Severity::Blocker,
        "FFmpeg was not found".into(),
        "Ferrous needs ffmpeg.exe to encode. Put it next to Ferrous Studio.exe, or point to it in Settings → Advanced → FFmpeg path."
            .into(),
        settings_fix(SettingsTab::Advanced, Some("FFmpeg path"), "Set the FFmpeg path"),
    ))
}

fn encoder_advice(outputs: &[Out<'_>], status: &EngineStatus) -> Option<Advice> {
    let working = status.working_encoders.as_ref()?;
    let missing: Vec<&Out<'_>> = outputs
        .iter()
        .filter(|o| !working.iter().any(|w| w == &o.encoder.encoder))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let names: Vec<String> = missing
        .iter()
        .map(|o| format!("“{}” ({})", o.encoder.encoder, o.label))
        .collect();
    let any_hardware = missing
        .iter()
        .any(|o| is_hardware_encoder(&o.encoder.encoder));
    let detail = if any_hardware {
        format!(
            "{} failed its test on this PC, so the stream falls back to CPU x264. At 1080p60 that means the CPU encodes every frame, which usually shows up as dropped frames and a busy machine. Pick Software (x264) in Settings → Stream so the bitrate matches what you get, or re-test the hardware in Settings → Advanced → Encoders on this PC.",
            names.join(" and ")
        )
    } else {
        format!(
            "{} is not in this FFmpeg build. Pick another encoder in Settings → Stream, or point Settings → Advanced → FFmpeg path at a full build.",
            names.join(" and ")
        )
    };
    Some(advice(
        "encoder",
        Severity::Blocker,
        "The chosen encoder is not usable".into(),
        detail,
        settings_fix(
            SettingsTab::Stream,
            Some("Streaming encoder and bitrate"),
            "Pick a working encoder",
        ),
    ))
}

fn not_h264(name: &str) -> bool {
    name.contains("hevc") || name.contains("265") || name.contains("av1")
}

fn twitch_codec_advice(outputs: &[Out<'_>]) -> Option<Advice> {
    let refused: Vec<String> = outputs
        .iter()
        .filter(|o| o.server.to_ascii_lowercase().contains("twitch"))
        .filter(|o| not_h264(&o.encoder.encoder))
        .map(|o| format!("“{}” ({})", o.encoder.encoder, o.label))
        .collect();
    if refused.is_empty() {
        return None;
    }
    Some(advice(
        "twitch-codec",
        Severity::Blocker,
        "Twitch only accepts H.264".into(),
        format!(
            "{} sends HEVC or AV1, and Twitch refuses the connection when it opens (FFmpeg reports only a bare I/O error). Pick h264_nvenc, h264_amf, h264_qsv or Software (x264) for Twitch.",
            refused.join(" and ")
        ),
        settings_fix(
            SettingsTab::Stream,
            Some("Streaming encoder and bitrate"),
            "Switch to an H.264 encoder",
        ),
    ))
}

// ---------------------------------------------------------------------------------------------
// Bitrate

/// The practical floor for an H.264 stream at a size and rate, in kbps: the same 4 Mbit/s per
/// 1080p30 that auto-config uses, scaled, with 1.5x for frame rates above 30, and 75% of it as
/// the point where blocking starts to dominate motion.
fn bitrate_floor(w: u32, h: u32, fps: u32) -> u32 {
    let px = (w.max(2) * h.max(2)) as f32 / (1920.0 * 1080.0);
    let motion = if fps > 30 { 1.5 } else { 1.0 };
    (4000.0 * px * motion * 0.75).round() as u32
}

fn bitrate_advice(s: &Settings) -> Option<Advice> {
    let outs = outputs(s);
    let fps = s.video.fps.max(1);
    let mut worst: Option<(&Out<'_>, u32)> = None;
    for o in &outs {
        let floor = bitrate_floor(o.size.0, o.size.1, fps);
        if o.encoder.bitrate_kbps < floor {
            let deficit = floor - o.encoder.bitrate_kbps;
            if worst.is_none_or(|(_, d)| deficit > d) {
                worst = Some((o, deficit));
            }
        }
    }
    if let Some((o, _)) = worst {
        let floor = bitrate_floor(o.size.0, o.size.1, fps);
        return Some(advice(
            "bitrate-low",
            Severity::Warning,
            format!(
                "Bitrate is too low for {}×{} at {} fps",
                o.size.0, o.size.1, fps
            ),
            format!(
                "{} kbps cannot carry this size and rate: fast motion breaks into blocks and the encoder spends its bits on smears. About {} kbps is the practical floor; 6000–8000 suits Twitch's 1080p60 guide. Keep the bitrate under roughly 80% of your upload speed.",
                o.encoder.bitrate_kbps, floor
            ),
            settings_fix(
                SettingsTab::Stream,
                Some("Streaming encoder and bitrate"),
                "Raise the bitrate",
            ),
        ));
    }
    let twitch_high = outs
        .iter()
        .filter(|o| o.server.to_ascii_lowercase().contains("twitch"))
        .find(|o| o.encoder.bitrate_kbps > 8500);
    if let Some(o) = twitch_high {
        return Some(advice(
            "bitrate-high",
            Severity::Warning,
            "Bitrate is above Twitch's limit".into(),
            format!(
                "{} kbps is more than Twitch accepts reliably (about 8500 for H.264). The ingest may throttle it or drop the connection; lower it to 8500 or less.",
                o.encoder.bitrate_kbps
            ),
            settings_fix(
                SettingsTab::Stream,
                Some("Streaming encoder and bitrate"),
                "Lower the bitrate",
            ),
        ));
    }
    None
}

fn software_4k_advice(s: &Settings) -> Option<Advice> {
    let outs = outputs(s);
    let o = outs.first()?;
    let (w, h) = o.size;
    if w * h >= 3840 * 2160 && s.video.fps > 30 && is_software_encoder(&o.encoder.encoder) {
        return Some(advice(
            "4k-software",
            Severity::Warning,
            "x264 cannot sustain 4K at this frame rate".into(),
            format!(
                "Software encoding at {}×{} and {} fps is more than most CPUs can do live: frames arrive late and the stream stutters. Use a hardware encoder, drop to 30 fps, or send 1440p.",
                w, h, s.video.fps
            ),
            settings_fix(
                SettingsTab::Stream,
                Some("Streaming encoder and bitrate"),
                "Use a hardware encoder or a smaller frame",
            ),
        ));
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Audio

struct AudioSource {
    name: String,
    muted: bool,
    tracks: u32,
    volume: f32,
    main: bool,
}

fn audio_sources(s: &Settings, status: &EngineStatus) -> Vec<AudioSource> {
    let mut out = Vec::new();
    if s.audio.mic_enabled {
        out.push(AudioSource {
            name: "the microphone".into(),
            muted: s.audio.mic_muted,
            tracks: s.audio.mic_tracks,
            volume: s.audio.mic_volume,
            main: true,
        });
    }
    if s.audio.desktop_enabled {
        out.push(AudioSource {
            name: "desktop audio".into(),
            muted: s.audio.desktop_muted,
            tracks: s.audio.desktop_tracks,
            volume: s.audio.desktop_volume,
            main: true,
        });
    }
    for e in s.audio.extra_inputs.iter().filter(|e| e.enabled) {
        out.push(AudioSource {
            name: format!("“{}”", e.name),
            muted: e.muted,
            tracks: e.tracks,
            volume: e.volume,
            main: false,
        });
    }
    for it in status.sources.iter().filter(|i| i.audio) {
        out.push(AudioSource {
            name: format!("“{}”", it.name),
            muted: it.audio_muted,
            tracks: it.audio_tracks,
            volume: it.audio_volume,
            main: false,
        });
    }
    out
}

fn audio_advice(s: &Settings, status: &EngineStatus) -> Option<Advice> {
    let outs = outputs(s);
    let mut tracks: Vec<usize> = outs.iter().map(|o| o.audio_track).collect();
    tracks.sort_unstable();
    tracks.dedup();
    if tracks.is_empty() {
        return None;
    }
    let sources = audio_sources(s, status);
    let bit = |t: usize| 1u32.checked_shl(t as u32).unwrap_or(0);
    // A track used by any output must have something routed to it, even if another track is
    // audible: a click on that destination would otherwise be a silent one.
    if let Some(track) = tracks
        .iter()
        .copied()
        .find(|t| !sources.iter().any(|a| a.tracks & bit(*t) != 0))
    {
        return Some(advice(
            "audio-unrouted",
            Severity::Warning,
            format!("Nothing is routed to Track {}", track + 1),
            format!(
                "The stream sends Track {}, but no source feeds it, so that output will be silent. Pick another Audio track in Settings → Stream, or tick Track {} on a source in the Audio Mixer's gear menu.",
                track + 1,
                track + 1
            ),
            settings_fix(SettingsTab::Stream, None, "Open Stream settings"),
        ));
    }
    let routed: Vec<&AudioSource> = sources
        .iter()
        .filter(|a| tracks.iter().any(|t| a.tracks & bit(*t) != 0))
        .collect();
    if routed.iter().any(|a| !a.muted && a.volume > 0.001) {
        return None;
    }
    let used = tracks
        .iter()
        .map(|t| format!("Track {}", t + 1))
        .collect::<Vec<_>>()
        .join(" and ");

    let names = routed
        .iter()
        .take(3)
        .map(|a| a.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let main_muted = routed.iter().any(|a| a.main && a.muted);
    Some(advice(
        "audio-muted",
        Severity::Warning,
        format!("Everything on {used} is silent"),
        format!(
            "{names} {} muted or at zero volume. Click the speaker in the Audio Mixer to unmute, or raise the fader. Silence can be deliberate; if it is not, nobody will hear the stream.",
            if routed.len() == 1 { "is" } else { "are" }
        ),
        settings_fix(
            SettingsTab::Audio,
            main_muted.then_some("Desktop and microphone devices"),
            "Open Audio settings",
        ),
    ))
}

// ---------------------------------------------------------------------------------------------
// Canvas, frame rate, keyframes

fn canvas_advice(s: &Settings) -> Option<Advice> {
    let base = (s.video.base_width.max(2), s.video.base_height.max(2));
    let out = main_size(&s.video);
    let mut lines = Vec::new();
    if (main_configured(s) || !any_destination_enabled(s)) && base != out {
        lines.push(format!(
            "The main canvas is {}×{} and the encoder is sent {}×{}.",
            base.0, base.1, out.0, out.1
        ));
    }
    for d in s.destinations.iter().filter(|d| d.enabled) {
        let canvas = canvas_size(&s.video, d.canvas);
        if d.output_width > 0 && d.output_height > 0 {
            let size = (d.output_width, d.output_height);
            if size != canvas {
                lines.push(format!(
                    "“{}” composes {}×{} and is sent {}×{}.",
                    d.name, canvas.0, canvas.1, size.0, size.1
                ));
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(advice(
        "canvas-scale",
        Severity::Warning,
        "The canvas and the stream are different sizes".into(),
        format!(
            "{} Every frame takes a scaling step, which costs a little GPU time and softens fine detail. Set the output to the canvas size to skip it; keep the downscale only when the bitrate cannot carry the canvas.",
            lines.join(" ")
        ),
        settings_fix(
            SettingsTab::Video,
            Some("Canvas and output resolution"),
            "Match the canvas and output",
        ),
    ))
}

fn fps_advice(s: &Settings) -> Option<Advice> {
    if s.video.fps <= 60 {
        return None;
    }
    Some(advice(
        "fps-high",
        Severity::Warning,
        "Frame rate is above what live services take".into(),
        format!(
            "{} fps is {}x the frames a live service accepts (Twitch and YouTube Live ingest at most 60). The extra frames are either refused or paid for in bitrate. Set Frame rate to 60 in Settings → Video unless this profile is only for local recording.",
            s.video.fps,
            s.video.fps.div_ceil(60)
        ),
        settings_fix(SettingsTab::Video, Some("Frame rate"), "Set 60 fps"),
    ))
}

fn keyframe_advice(outputs: &[Out<'_>]) -> Option<Advice> {
    let o = outputs.first()?;
    let kf = o.encoder.keyframe_interval_secs;
    if kf == 2 {
        return None;
    }
    let detail = if kf == 0 {
        "A keyframe interval of 0 is treated as 1 second. More keyframes than needed cost bitrate that the picture could use.".to_string()
    } else if kf > 2 {
        format!(
            "A keyframe every {kf} seconds means a new viewer can wait up to {kf} seconds for a clean picture, and seeking or the replay buffer is coarser. Live services are built around roughly 2 seconds."
        )
    } else {
        "A keyframe every second doubles the keyframes for no visible benefit and costs bitrate. Live services are built around roughly 2 seconds.".to_string()
    };
    Some(advice(
        "keyframe",
        Severity::Warning,
        format!("Keyframes are every {kf} s, not 2 s"),
        detail,
        settings_fix(
            SettingsTab::Stream,
            Some("Streaming encoder and bitrate"),
            "Set keyframes to 2 s",
        ),
    ))
}

fn vertical_advice(s: &Settings) -> Option<Advice> {
    if s.video.vertical.is_some() {
        return None;
    }
    let d = s
        .destinations
        .iter()
        .find(|d| d.enabled && d.canvas == Canvas::Vertical)?;
    Some(advice(
        "vertical-off",
        Severity::Warning,
        "A vertical destination has no vertical canvas".into(),
        format!(
            "“{}” is set to the vertical canvas, but it is off, so the destination would send the main 16:9 picture to a 9:16 platform. Turn on Vertical canvas in Settings → Video, or switch the destination to Main canvas.",
            d.name
        ),
        settings_fix(SettingsTab::Video, Some("Vertical canvas"), "Turn on the vertical canvas"),
    ))
}

// ---------------------------------------------------------------------------------------------
// Tips

/// A fresh profile ships with no keys bound: F9–F12 do nothing until the Controls page has one.
/// This is a Tip on purpose — the buttons and the tray work without a single chord, so it must
/// never hold a stream.
fn hotkeys_advice(s: &Settings) -> Option<Advice> {
    if s.hotkeys.iter().any(|h| !h.keys.trim().is_empty()) {
        return None;
    }
    Some(advice(
        "no-hotkeys",
        Severity::Tip,
        "No hotkeys bound".into(),
        "The buttons all work without them. Set keys if you want to start, stop or switch scenes from inside a game."
            .into(),
        settings_fix(SettingsTab::Hotkeys, None, "Bind a hotkey"),
    ))
}

fn record_same_advice(s: &Settings) -> Option<Advice> {
    if !s.record.same_as_stream {
        return None;
    }
    let e = &s.stream.encoder;
    let gb = crate::preflight::per_hour_gb(e.bitrate_kbps, s.stream.audio_bitrate_kbps);
    if e.rate_control == RateControl::Cbr && gb < 6.0 {
        return None;
    }
    Some(advice(
        "record-same",
        Severity::Tip,
        "Recording is a copy of the stream".into(),
        format!(
            "With “Same as stream” the recording reuses the stream encoder ({} kbps, {}), so the file is about {gb:.1} GB per hour and only stream quality. A separate recording encoder at Constant quality keeps a clean master.",
            e.bitrate_kbps,
            e.rate_control.label()
        ),
        settings_fix(SettingsTab::Recording, Some("Recording encoder"), "Give recording its own encoder"),
    ))
}

fn replay_advice(s: &Settings, status: &EngineStatus) -> Option<Advice> {
    if !status.replay_active {
        return None;
    }
    let outs = outputs(s);
    let o = outs.first()?.encoder;
    let tight = o.bitrate_kbps >= 8000 || is_software_encoder(&o.encoder);
    if !tight {
        return None;
    }
    Some(advice(
        "replay-headroom",
        Severity::Tip,
        "The replay buffer has no encoding headroom".into(),
        format!(
            "The replay buffer runs a second encoder at your stream settings ({} kbps, {}). That competes for the same encoder or CPU and can cost the stream frames. Stop the replay buffer while streaming, or move the stream to a hardware encoder.",
            o.bitrate_kbps, o.encoder
        ),
        settings_fix(SettingsTab::Recording, Some("Replay buffer"), "Open Replay buffer settings"),
    ))
}

// ---------------------------------------------------------------------------------------------
// The once-a-session idle nudge

/// True at most once a session, ten minutes into an idle app, only when Eric has a Tip to give.
/// Never while streaming or recording. The caller keeps `already` in its own state and sets it
/// when it shows the nudge; `settings.ui.eric_dismissed` removes the tips beforehand, so a
/// dismissed Eric never reaches this point.
pub fn idle_nudge_due(
    status: &EngineStatus,
    advice: &[Advice],
    idle: Duration,
    already: bool,
) -> bool {
    !already
        && !status.streaming
        && !status.recording
        && idle >= Duration::from_secs(10 * 60)
        && advice.iter().any(|a| a.severity == Severity::Tip)
}

// ---------------------------------------------------------------------------------------------
// UI

/// What a click in Eric's panel means. The shell applies it; the module stays free of app state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Fix(Fix),
    /// Persist `settings.ui.eric_dismissed = true`. Blockers will still be shown.
    Dismiss,
    /// Run [`check_my_setup`] now, ignoring the dismiss flag.
    CheckNow,
    /// Put the card away; nothing is remembered.
    Close,
    /// "Go live anyway": the host starts the stream without re-running the check.
    Continue,
}

/// The base pose for a card: a warning face when anything is a blocker or warning, a happy one
/// when the list is empty, and the idle face for tips only (the character switches to Talking
/// while the quip is delivered).
pub fn mood_for(advice: &[Advice]) -> Mood {
    match advice.first() {
        None => Mood::Celebrate,
        Some(a) if a.severity != Severity::Tip => Mood::Warning,
        // A card that only says "6 checks passed" is good news, not a tip to fix.
        Some(_) if advice.iter().all(|a| a.id == "probe-pass") => Mood::Celebrate,
        Some(_) => Mood::Idle,
    }
}

/// One thing found: what it is at the left, what to do about it at the right. Returns the row and
/// whether its button was clicked.
pub fn finding(
    ui: &mut egui::Ui,
    (icon, hue, word): Mark,
    title: &str,
    detail: &str,
    action: Option<(&str, &str)>,
) -> (egui::Response, bool) {
    let mut clicked = false;
    let row = egui::Frame::new()
        .fill(theme::card_fill())
        .corner_radius(theme::radius_card() as u8)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            // The button is measured first, so the words end where it starts.
            let button = action.map(|(label, _)| {
                let font = egui::TextStyle::Button.resolve(ui.style());
                let words = ui
                    .painter()
                    .layout_no_wrap(label.to_owned(), font, theme::text());
                words.size().x + 2.0 * ui.spacing().button_padding.x
            });
            let words = width - 34.0 - 12.0 - button.map_or(0.0, |w| w + 12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                // Its shape and its word say what the colour says.
                icons::tile_ui(ui, 34.0, icon, hue)
                    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, word));
                ui.vertical(|ui| {
                    ui.set_width(words);
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .font(theme::font_display(theme::TYPE_BODY))
                                .color(theme::text()),
                        )
                        .wrap(),
                    );
                    if !detail.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(detail).size(13.0).color(theme::muted()),
                            )
                            .wrap(),
                        );
                    }
                });
                if let Some((label, tip)) = action {
                    // The one that has to be done stands out.
                    let first = word == Severity::Blocker.label();
                    let (fill, ink) = if first {
                        (theme::accent(), theme::on_accent())
                    } else {
                        (theme::hover_fill(), theme::text())
                    };
                    let button = egui::Button::new(RichText::new(label).color(ink))
                        .fill(fill)
                        .min_size(egui::vec2(0.0, kit::FIELD_H));
                    clicked = ui.add(button).on_hover_text(tip).clicked();
                }
            });
        });
    (row.response, clicked)
}

/// Eric's card: how things stand, what he found, and what to do next.
///
/// `prefs` comes from `Prefs::from_settings`; `dismissed` from `settings.ui.eric_dismissed`.
/// `continue_label` adds the way past him; `mood` overrides the one the advice gives.
pub fn eric_panel_with(
    ui: &mut egui::Ui,
    advice: &[Advice],
    prefs: Prefs,
    dismissed: bool,
    continue_label: Option<&str>,
    mood: Option<Mood>,
) -> Option<Reply> {
    const FACE: f32 = 76.0;
    let mood = mood.unwrap_or_else(|| mood_for(advice));
    let voice = prefs.quips.then(|| topic(advice));
    let mut reply = None;
    crate::sheet::frame(ui.ctx(), theme::SPACE_L).show(ui, |ui| {
        ui.set_width(480.0);
        ui.spacing_mut().item_spacing.y = theme::SPACE_S;

        // Painted after the rows, so his hand can point at the one under the mouse.
        let mut face = egui::Rect::NOTHING;
        let mut pointed: Option<f32> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let words = ui.available_width() - FACE - 14.0 - kit::FIELD_H - 14.0;
            let (rect, resp) =
                ui.allocate_exact_size(egui::Vec2::splat(FACE), egui::Sense::hover());
            resp.on_hover_text("Eric. Drag to move this card")
                .on_hover_cursor(egui::CursorIcon::Grab);
            face = rect;
            ui.vertical(|ui| {
                ui.set_width(words);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(
                    egui::Label::new(
                        RichText::new(headline(advice))
                            .font(theme::font_display(theme::TYPE_DIALOG))
                            .color(theme::text()),
                    )
                    .wrap(),
                );
                let line = voice
                    .and_then(|t| Eric::remark(ui, t))
                    .unwrap_or_else(|| plain(advice));
                ui.add(
                    egui::Label::new(
                        RichText::new(line)
                            .size(theme::TYPE_BODY)
                            .color(theme::muted()),
                    )
                    .wrap(),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if kit::icon_button(ui, Icon::Close, "Close").clicked() {
                    reply = Some(Reply::Close);
                }
            });
        });
        ui.add_space(2.0);

        for a in advice.iter().take(5) {
            let hint = a.fix.hint();
            let action = (!a.fix.is_none()).then_some(("Fix it", hint.as_str()));
            let (row, clicked) = finding(ui, mark(a), &a.title, &a.detail, action);
            if clicked {
                reply = Some(Reply::Fix(a.fix.clone()));
            }
            if row.contains_pointer() {
                pointed = Some(row.rect.center().y - face.center().y);
            }
        }
        if advice.len() > 5 {
            kit::note(
                ui,
                &format!("And {} more once these are done.", advice.len() - 5),
            );
        }
        ui.add_space(2.0);

        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), kit::FIELD_H),
            Layout::right_to_left(Align::Center),
            |ui| {
                if let Some(label) = continue_label {
                    if kit::button(ui, None, label)
                        .on_hover_text("Start even though Eric found something.")
                        .clicked()
                    {
                        reply = Some(Reply::Continue);
                    }
                }
                if kit::button(ui, None, "Check my setup")
                    .on_hover_text(
                        "Test the encoder, stream server, disk, microphone and picture now.",
                    )
                    .clicked()
                {
                    reply = Some(Reply::CheckNow);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if dismissed {
                        ui.label(
                            RichText::new("Tips are off")
                                .size(13.0)
                                .color(theme::muted()),
                        );
                    } else {
                        let quiet = RichText::new("Don't show this again")
                            .size(13.0)
                            .color(theme::muted());
                        if ui
                            .add(egui::Button::new(quiet).frame(false))
                            .on_hover_text(
                                "Hides warnings and tips from now on. Anything that would stop \
                                 your stream still shows.",
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            reply = Some(Reply::Dismiss);
                        }
                    }
                });
            },
        );

        Eric::stand(ui, face, prefs, mood, pointed, voice);
    });
    reply
}

/// An icon, its colour, and the word a screen reader says for them.
pub type Mark = (Icon, egui::Color32, &'static str);

pub fn severity_mark(severity: Severity) -> Mark {
    let icon = match severity {
        Severity::Blocker => Icon::Block,
        Severity::Warning => Icon::Warn,
        Severity::Tip => Icon::Bulb,
    };
    (icon, severity.color(), severity.label())
}

fn mark(a: &Advice) -> Mark {
    match a.id {
        "probe-pass" => (Icon::Check, theme::ok(), "Passed"),
        "probe-checking" => (Icon::Spinner, theme::accent(), "Checking"),
        _ => severity_mark(a.severity),
    }
}

/// How things stand, in a few words.
fn headline(advice: &[Advice]) -> String {
    let count = |s: Severity| {
        advice
            .iter()
            .filter(|a| a.severity == s && !a.id.starts_with("probe-"))
            .count()
    };
    let many = |n: usize, one: &str, more: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {more}"),
    };
    if advice.iter().any(|a| a.id == "probe-checking") {
        "Checking your setup…".into()
    } else if count(Severity::Blocker) > 0 {
        let n = count(Severity::Blocker);
        many(n, "thing to fix first", "things to fix first")
    } else if count(Severity::Warning) > 0 {
        let n = count(Severity::Warning);
        many(n, "thing worth a look", "things worth a look")
    } else if count(Severity::Tip) > 0 {
        let n = count(Severity::Tip);
        many(n, "tip for you", "tips for you")
    } else {
        "You're all set".into()
    }
}

/// What his line is about: the first thing on the list, or how it all went.
fn topic(advice: &[Advice]) -> &'static str {
    if advice.iter().any(|a| a.id == "probe-checking") {
        return "checking";
    }
    match advice.first().map(|a| a.id) {
        None | Some("probe-pass") => "all-clear",
        Some(id) => id,
    }
}

/// What he says when he has no joke for it, or jokes are off.
fn plain(advice: &[Advice]) -> &'static str {
    if advice.iter().any(|a| a.id == "probe-checking") {
        "This takes a few seconds."
    } else if advice.iter().all(|a| a.id == "probe-pass") {
        "Everything I check looks right. Have a good stream!"
    } else if advice[0].severity == Severity::Blocker {
        "Your stream won't work right until this is sorted."
    } else {
        "You can go live like this, but it could be better."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::{Hotkey, HotkeyAction, StreamDestination};

    fn healthy() -> (Settings, EngineStatus) {
        let mut s = Settings::default();
        s.stream.key = "live_ABC123".into();
        s.stream.encoder.encoder = "h264_nvenc".into();
        // A real profile has at least one chord, so the "no hotkeys" tip stays quiet.
        s.hotkeys = vec![Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::ToggleStreaming,
        }];
        let st = EngineStatus {
            scene: "Main".into(),
            sources: vec![SourceState {
                id: 1,
                name: "Screen".into(),
                visible: true,
                video: true,
                audio: true,
                audio_volume: 1.0,
                audio_tracks: 1,
                ..Default::default()
            }],
            working_encoders: Some(vec!["h264_nvenc".into(), "libx264".into()]),
            ffmpeg_found: Some(true),
            ..Default::default()
        };
        (s, st)
    }

    fn ids(advice: &[Advice]) -> Vec<&'static str> {
        advice.iter().map(|a| a.id).collect()
    }

    fn has(advice: &[Advice], id: &str) -> bool {
        advice.iter().any(|a| a.id == id)
    }

    fn one(s: &Settings, st: &EngineStatus, id: &str) -> Option<Advice> {
        check_my_setup(s, st).into_iter().find(|a| a.id == id)
    }

    /// The colour is never the only cue: each kind has its own icon and word.
    #[test]
    fn each_severity_has_its_own_icon_and_word() {
        let all = [Severity::Blocker, Severity::Warning, Severity::Tip].map(severity_mark);
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.0, b.0);
                assert_ne!(a.2, b.2);
            }
        }
    }

    #[test]
    fn the_headline_counts_what_matters_most() {
        let (s, st) = healthy();
        assert_eq!(headline(&[]), "You're all set");
        let mut a = Advice {
            id: "destination",
            severity: Severity::Blocker,
            title: String::new(),
            detail: String::new(),
            fix: Fix::None {
                label: String::new(),
            },
        };
        let tip = Advice {
            severity: Severity::Tip,
            id: "no-hotkeys",
            ..a.clone()
        };
        assert_eq!(headline(&[a.clone(), tip.clone()]), "1 thing to fix first");
        assert_eq!(headline(&[a.clone(), a.clone()]), "2 things to fix first");
        assert_eq!(headline(&[tip]), "1 tip for you");
        a.id = "probe-checking";
        assert_eq!(headline(&[a]), "Checking your setup…");
        assert_eq!(headline(&check_my_setup(&s, &st)), "You're all set");
    }

    #[test]
    fn all_good_is_empty() {
        let (s, st) = healthy();
        assert_eq!(check_my_setup(&s, &st), Vec::new());
        assert!(pre_stream_advice(&s, &st).is_empty());
    }

    #[test]
    fn no_destination_fires_and_clears() {
        let (mut s, st) = healthy();
        s.stream.key.clear();
        let a = one(&s, &st, "destination").expect("no key should block");
        assert_eq!(a.severity, Severity::Blocker);
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                tab: SettingsTab::Stream,
                field: Some("Stream key"),
                ..
            }
        ));

        s.stream.key = "live_ABC123".into();
        assert!(one(&s, &st, "destination").is_none());

        // SRT/WHIP carry their credentials in the URL; an empty key is not a blocker.
        s.stream.server = "srt://host:9000".into();
        s.stream.key.clear();
        assert!(one(&s, &st, "destination").is_none());

        // A destination that asks each time is a valid destination by itself.
        s.stream.server.clear();
        s.destinations.push(StreamDestination {
            enabled: true,
            ask_each_time: true,
            ..Default::default()
        });
        assert!(one(&s, &st, "destination").is_none());

        // ... but an enabled destination with nothing in it is not.
        s.destinations[0].ask_each_time = false;
        let a = one(&s, &st, "destination").unwrap();
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                field: Some("Multistream destinations"),
                ..
            }
        ));
    }

    #[test]
    fn whitespace_in_a_key_blocks() {
        let (mut s, st) = healthy();
        s.stream.key = " live_ABC123".into();
        let a = one(&s, &st, "key-space").expect("a space in the key is a blocker");
        assert_eq!(a.severity, Severity::Blocker);
        s.stream.key = "live_ABC123".into();
        assert!(one(&s, &st, "key-space").is_none());
    }

    #[test]
    fn scene_rules() {
        let (s, mut st) = healthy();
        st.sources.clear();
        let a = one(&s, &st, "scene-empty").expect("an empty scene blocks");
        assert!(matches!(a.fix, Fix::AddSource { .. }));

        st.sources = vec![SourceState {
            id: 4,
            name: "Screen".into(),
            visible: false,
            video: true,
            ..Default::default()
        }];
        let a = one(&s, &st, "scene-hidden").expect("all hidden blocks");
        assert!(matches!(a.fix, Fix::Source { id: 4, .. }));

        st.monitors = 1;
        st.sources[0].visible = true;
        st.sources[0].display = Some(2);
        let a = one(&s, &st, "scene-unavailable").expect("a missing display blocks");
        assert!(matches!(a.fix, Fix::Source { id: 4, .. }));
        assert!(a.detail.contains("display 3"));

        st.sources[0].display = None;
        st.sources[0].error = None;
        assert!(one(&s, &st, "scene-unavailable").is_none());
    }

    #[test]
    fn unavailable_encoder_blocks_and_names_it() {
        let (s, mut st) = healthy();
        st.working_encoders = Some(vec!["libx264".into()]);
        let a = one(&s, &st, "encoder").expect("missing NVENC blocks");
        assert_eq!(a.severity, Severity::Blocker);
        assert!(a.detail.contains("h264_nvenc"));
        assert!(a.detail.contains("x264"));
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                tab: SettingsTab::Stream,
                field: Some("Streaming encoder and bitrate"),
                ..
            }
        ));

        st.working_encoders = Some(vec!["h264_nvenc".into()]);
        assert!(one(&s, &st, "encoder").is_none());

        // Unknown is not a failure: while the probe runs Eric says nothing.
        st.working_encoders = None;
        assert!(one(&s, &st, "encoder").is_none());
    }

    #[test]
    fn missing_ffmpeg_blocks() {
        let (s, mut st) = healthy();
        st.ffmpeg_found = Some(false);
        let a = one(&s, &st, "ffmpeg").unwrap();
        assert_eq!(a.severity, Severity::Blocker);
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                tab: SettingsTab::Advanced,
                field: Some("FFmpeg path"),
                ..
            }
        ));
        st.ffmpeg_found = Some(true);
        assert!(one(&s, &st, "ffmpeg").is_none());
    }

    #[test]
    fn hevc_to_twitch_blocks() {
        let (mut s, st) = healthy();
        s.stream.encoder.encoder = "hevc_nvenc".into();
        let mut st = st;
        st.working_encoders = Some(vec!["hevc_nvenc".into()]);
        let a = one(&s, &st, "twitch-codec").expect("Twitch refuses HEVC");
        assert_eq!(a.severity, Severity::Blocker);
        s.stream.encoder.encoder = "h264_nvenc".into();
        assert!(one(&s, &st, "twitch-codec").is_none());
    }

    #[test]
    fn bitrate_boundaries() {
        let (mut s, st) = healthy();
        s.stream.encoder.bitrate_kbps = 4499;
        let a = one(&s, &st, "bitrate-low").expect("1080p60 below 4500 is too thin");
        assert_eq!(a.severity, Severity::Warning);
        assert!(a.title.contains("1920×1080"));
        s.stream.encoder.bitrate_kbps = 4500;
        assert!(one(&s, &st, "bitrate-low").is_none());

        // Twitch's ceiling.
        s.stream.encoder.bitrate_kbps = 8600;
        assert!(one(&s, &st, "bitrate-low").is_none());
        let a = one(&s, &st, "bitrate-high").expect("Twitch caps around 8500");
        assert_eq!(a.severity, Severity::Warning);
        s.stream.encoder.bitrate_kbps = 8500;
        assert!(one(&s, &st, "bitrate-high").is_none());
    }

    #[test]
    fn fourk_on_x264_warns() {
        let (mut s, st) = healthy();
        s.video.base_width = 3840;
        s.video.base_height = 2160;
        s.video.output_width = 3840;
        s.video.output_height = 2160;
        s.stream.encoder.encoder = "libx264".into();
        s.stream.encoder.bitrate_kbps = 20000;
        let mut st = st;
        st.working_encoders = Some(vec!["libx264".into()]);
        assert!(one(&s, &st, "4k-software").is_some());
        s.video.fps = 30;
        assert!(one(&s, &st, "4k-software").is_none());
    }

    #[test]
    fn audio_rules() {
        let (mut s, mut st) = healthy();
        s.audio.mic_muted = true;
        s.audio.desktop_muted = true;
        st.sources[0].audio_muted = true;
        let a = one(&s, &st, "audio-muted").expect("all muted is a warning");
        assert_eq!(a.severity, Severity::Warning);
        // One audible source is enough to clear it.
        s.audio.mic_muted = false;
        assert!(one(&s, &st, "audio-muted").is_none());
        st.sources[0].audio_muted = false;
        s.audio.desktop_muted = false;
        assert!(one(&s, &st, "audio-muted").is_none());

        // Nothing routed to the stream track at all.
        let (mut s, mut st) = healthy();
        s.audio.mic_enabled = false;
        s.audio.desktop_enabled = false;
        st.sources[0].audio_tracks = 0;
        let a = one(&s, &st, "audio-unrouted").expect("an empty track is silent");
        assert_eq!(a.severity, Severity::Warning);
        st.sources[0].audio_tracks = 1;
        assert!(one(&s, &st, "audio-unrouted").is_none());
    }

    #[test]
    fn canvas_and_frame_rate_mismatch() {
        let (mut s, st) = healthy();
        s.video.output_width = 1280;
        s.video.output_height = 720;
        let a = one(&s, &st, "canvas-scale").expect("a downscale is worth mentioning");
        assert_eq!(a.severity, Severity::Warning);
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                tab: SettingsTab::Video,
                field: Some("Canvas and output resolution"),
                ..
            }
        ));
        s.video.output_width = 1920;
        s.video.output_height = 1080;
        assert!(one(&s, &st, "canvas-scale").is_none());

        s.video.fps = 120;
        assert!(one(&s, &st, "fps-high").is_some());
        s.video.fps = 60;
        assert!(one(&s, &st, "fps-high").is_none());
    }

    #[test]
    fn keyframe_boundary() {
        let (mut s, st) = healthy();
        s.stream.encoder.keyframe_interval_secs = 6;
        let a = one(&s, &st, "keyframe").expect("6 s is not a live interval");
        assert_eq!(a.severity, Severity::Warning);
        s.stream.encoder.keyframe_interval_secs = 2;
        assert!(one(&s, &st, "keyframe").is_none());
    }

    #[test]
    fn vertical_destination_needs_a_vertical_canvas() {
        let (mut s, st) = healthy();
        s.stream.key.clear();
        s.stream.server.clear();
        s.destinations.push(StreamDestination {
            enabled: true,
            ask_each_time: true,
            canvas: Canvas::Vertical,
            ..Default::default()
        });
        let a = one(&s, &st, "vertical-off").expect("vertical without a canvas warns");
        assert_eq!(a.severity, Severity::Warning);
        assert!(matches!(
            &a.fix,
            Fix::Settings {
                tab: SettingsTab::Video,
                field: Some("Vertical canvas"),
                ..
            }
        ));
        s.video.vertical = Some((1080, 1920));
        assert!(one(&s, &st, "vertical-off").is_none());
    }

    #[test]
    fn tips_fire_at_their_edges() {
        let (mut s, st) = healthy();
        s.record.same_as_stream = true;
        s.stream.encoder.bitrate_kbps = 6000;
        assert!(one(&s, &st, "record-same").is_none());
        s.stream.encoder.bitrate_kbps = 40000;
        let a = one(&s, &st, "record-same").expect("a 40 Mbit/s recording copy is huge");
        assert_eq!(a.severity, Severity::Tip);

        let (mut s, mut st) = healthy();
        st.replay_active = true;
        s.stream.encoder.bitrate_kbps = 7999;
        assert!(one(&s, &st, "replay-headroom").is_none());
        s.stream.encoder.bitrate_kbps = 8000;
        assert!(one(&s, &st, "replay-headroom").is_some());
        // Software encoding always has too little headroom for a second session.
        s.stream.encoder.bitrate_kbps = 4000;
        s.stream.encoder.encoder = "libx264".into();
        st.working_encoders = Some(vec!["libx264".into()]);
        assert!(one(&s, &st, "replay-headroom").is_some());
    }

    #[test]
    fn unbound_hotkeys_are_a_tip_and_clear() {
        let (mut s, st) = healthy();
        // A fresh profile: `Settings::default()` ships `hotkeys: Vec::new()`.
        s.hotkeys.clear();
        let a = one(&s, &st, "no-hotkeys").expect("no bindings is worth a tip");
        assert_eq!(a.severity, Severity::Tip);
        assert_eq!(a.title, "No hotkeys bound");
        assert!(a.detail.contains("work without them"));
        assert!(a.detail.contains("work without them"));
        assert!(a.detail.contains("work without them"));
        match &a.fix {
            Fix::Settings { tab, field, .. } => {
                assert_eq!(*tab, SettingsTab::Hotkeys);
                assert_eq!(tab.key(), "hotkeys");
                assert!(field.is_none(), "the page itself is the destination");
            }
            other => panic!("unexpected fix {other:?}"),
        }
        // The fix's tab is a real Settings tab, not an invented id.
        assert!(crate::settings_ui::index()
            .into_iter()
            .any(|(_, key, _)| key == "hotkeys"));

        // A row with no chord is not a binding.
        s.hotkeys = vec![Hotkey {
            keys: "   ".into(),
            action: HotkeyAction::ToggleRecording,
        }];
        assert!(one(&s, &st, "no-hotkeys").is_some());

        // Any bound action, with any chord, clears it.
        for action in [HotkeyAction::ToggleStreaming, HotkeyAction::SaveReplay] {
            s.hotkeys = vec![Hotkey {
                keys: "F9".into(),
                action,
            }];
            assert!(one(&s, &st, "no-hotkeys").is_none());
        }
    }

    #[test]
    fn no_hotkeys_tip_is_dismissable_and_never_blocks() {
        let (mut s, st) = healthy();
        s.hotkeys.clear();
        let shown = pre_stream_advice(&s, &st);
        assert_eq!(ids(&shown), vec!["no-hotkeys"]);
        assert!(shown.iter().all(|a| a.severity == Severity::Tip));

        s.ui.eric_dismissed = true;
        assert!(
            pre_stream_advice(&s, &st).is_empty(),
            "a dismissed tip stays hidden"
        );
        // The on-demand check ignores the flag, like every other tip.
        assert!(has(&check_my_setup(&s, &st), "no-hotkeys"));
    }

    #[test]
    fn advice_is_ordered_blocker_warning_tip() {
        let (mut s, mut st) = healthy();
        s.stream.key.clear(); // blocker
        s.stream.encoder.keyframe_interval_secs = 6; // warning
        st.replay_active = true; // tip at 998... but the default 6000 is not tight
        s.record.same_as_stream = true;
        s.stream.encoder.bitrate_kbps = 40000; // tip (and a warning above Twitch's cap)
        let out = check_my_setup(&s, &st);
        assert!(out.windows(2).all(|w| w[0].severity <= w[1].severity));
        assert!(has(&out, "destination"));
        assert!(has(&out, "record-same"));
    }

    #[test]
    fn dedupe_keeps_one_row_per_title() {
        let (s, st) = healthy();
        let a = check_my_setup(&s, &st);
        assert!(a.is_empty());
        let mut s = s;
        s.stream.key.clear();
        let base = check_my_setup(&s, &st);
        assert_eq!(base.len(), 1);
        let doubled = dedupe(vec![base[0].clone(), base[0].clone()]);
        assert_eq!(doubled.len(), 1);
    }

    #[test]
    fn dismissal_hides_warnings_and_tips_but_never_blockers() {
        let (mut s, st) = healthy();
        s.ui.eric_dismissed = true;
        s.stream.encoder.keyframe_interval_secs = 6;
        s.record.same_as_stream = true;
        s.stream.encoder.bitrate_kbps = 40000;
        let shown = pre_stream_advice(&s, &st);
        assert!(shown.is_empty(), "tips and warnings are off: {shown:?}");

        s.stream.key.clear();
        let shown = pre_stream_advice(&s, &st);
        assert_eq!(ids(&shown), vec!["destination"]);

        // The on-demand check ignores the flag.
        let all = check_my_setup(&s, &st);
        assert!(has(&all, "keyframe"));
        assert!(has(&all, "record-same"));
    }

    #[test]
    fn idle_nudge_once_and_never_live() {
        let (s, mut st) = healthy();
        let mut s = s;
        s.record.same_as_stream = true;
        s.stream.encoder.bitrate_kbps = 40000;
        let tips = pre_stream_advice(&s, &st);
        assert!(tips.iter().any(|a| a.severity == Severity::Tip));

        assert!(idle_nudge_due(&st, &tips, Duration::from_secs(600), false));
        assert!(!idle_nudge_due(&st, &tips, Duration::from_secs(599), false));
        assert!(!idle_nudge_due(&st, &tips, Duration::from_secs(600), true));

        st.streaming = true;
        assert!(!idle_nudge_due(&st, &tips, Duration::from_secs(900), false));
        st.streaming = false;
        st.recording = true;
        assert!(!idle_nudge_due(&st, &tips, Duration::from_secs(900), false));

        // No tips means no nudge, however long the app idles.
        st.recording = false;
        let (clean, st2) = healthy();
        let none = pre_stream_advice(&clean, &st2);
        assert!(!idle_nudge_due(
            &st2,
            &none,
            Duration::from_secs(900),
            false
        ));
    }

    #[test]
    fn tab_keys_are_the_dialogs_keys() {
        let keys: HashSet<&str> = crate::settings_ui::index()
            .into_iter()
            .map(|(_, key, _)| key)
            .collect();
        for tab in SettingsTab::ALL {
            assert!(
                keys.contains(tab.key()),
                "{} is not a Settings tab",
                tab.key()
            );
        }
    }

    #[test]
    fn fix_fields_are_real_settings_names() {
        let names: HashSet<&str> = crate::settings_ui::index()
            .into_iter()
            .map(|(name, _, _)| name)
            .collect();
        let (mut s, mut st) = healthy();
        // Drive every rule with a field at once.
        s.stream.key.clear();
        s.stream.encoder.encoder = "h264_nvenc".into();
        s.stream.encoder.keyframe_interval_secs = 6;
        s.video.output_width = 1280;
        s.video.output_height = 720;
        s.video.fps = 120;
        s.audio.mic_muted = true;
        s.audio.desktop_muted = true;
        s.record.same_as_stream = true;
        s.stream.encoder.bitrate_kbps = 40000;
        st.replay_active = true;
        st.working_encoders = Some(vec!["libx264".into()]);
        st.ffmpeg_found = Some(false);
        for a in check_my_setup(&s, &st) {
            if let Fix::Settings {
                field: Some(field), ..
            } = a.fix
            {
                assert!(names.contains(field), "{}: invented field {field}", a.id);
            }
        }
    }

    #[test]
    fn every_rule_has_a_quip_and_a_tab() {
        for id in RULE_IDS {
            assert!(crate::quips::line(id, 0).is_some(), "no quip for rule {id}");
        }
        let (s, st) = healthy();
        assert!(check_my_setup(&s, &st).is_empty());
    }
}
