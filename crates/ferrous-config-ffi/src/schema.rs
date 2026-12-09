//! The Settings window described as data: 8 tabs, each with groups, each with fields.
//!
//! Every field names a dotted path into [`ferrous_core::Settings`]. The tests walk
//! `serde_json::to_value(Settings::default())` and require that every leaf path appears exactly
//! once, either here or in [`INTERNAL`] (settings that have no control in the Settings window),
//! and that no entry here names a path the default JSON does not have. Defaults are never typed
//! in this file: they are read from `Settings::default()` so they cannot drift.
//!
//! Ranges, units and labels follow `app/src/settings_ui.rs` (the shipping egui window). Where the
//! Qt window may want more, the field is in [`INTERNAL`] with the reason, not silently absent.

use std::sync::OnceLock;

use ferrous_core::{
    AudioCodec, Canvas, CpuMode, HotkeyAction, RateControl, RecordingFormat, RendererMode,
    Settings, STREAM_SERVICES,
};
use serde::Serialize;
use serde_json::{json, Map, Value};

pub(crate) const SCHEMA_ID: &str = "ferrous.config.schema/1";

/// Mixer tracks a stream, recording or link can carry (`ferrous_audio::MAX_TRACKS`).
pub(crate) const TRACK_COUNT: u32 = 6;
/// Frame rates the Video tab offers.
pub(crate) const ALLOWED_FPS: [u32; 8] = [24, 25, 30, 48, 50, 60, 120, 144];
/// Longest accepted text value, in characters.
pub(crate) const MAX_TEXT: usize = 2048;
/// Longest accepted path value, in characters.
pub(crate) const MAX_PATH: usize = 1024;
/// Most items accepted in a list field.
pub(crate) const MAX_LIST: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Text,
    Path,
    Enum,
    Multiselect,
    Color,
    /// An optional `[width, height]` pair (`null` = off). Additive to the documented kinds.
    Size,
    /// A list of records; the record's fields are in `item`. Additive.
    List,
    /// A structured value validated by the typed model (tagged unions). Additive.
    Object,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bool => "bool",
            Kind::Int => "int",
            Kind::Float => "float",
            Kind::Text => "text",
            Kind::Path => "path",
            Kind::Enum => "enum",
            Kind::Multiselect => "multiselect",
            Kind::Color => "color",
            Kind::Size => "size",
            Kind::List => "list",
            Kind::Object => "object",
        }
    }
}

/// When a change takes effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Affects {
    /// Applied at once, also while streaming or recording.
    Live,
    /// Apply restarts the render thread or audio (refused while live) or needs a new launch.
    Restart,
    /// Read when the next stream or recording starts.
    NextSession,
    /// Interface only.
    Cosmetic,
}

impl Affects {
    pub fn as_str(self) -> &'static str {
        match self {
            Affects::Live => "live",
            Affects::Restart => "restart",
            Affects::NextSession => "next-session",
            Affects::Cosmetic => "cosmetic",
        }
    }
}

/// Shown only while `path` holds one of `values`.
#[derive(Clone, Debug)]
pub struct Cond {
    pub path: String,
    pub values: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub path: String,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    pub min: Option<Value>,
    pub max: Option<Value>,
    pub step: Option<f64>,
    pub unit: Option<&'static str>,
    pub default: Value,
    /// (name, value) pairs for enums and multiselects.
    pub options: Vec<(String, Value)>,
    /// Enums whose options only the shell knows (devices, probed encoders, scenes).
    pub options_source: Option<&'static str>,
    pub keywords: &'static str,
    pub advanced: bool,
    pub affects: Affects,
    pub secret: bool,
    /// `null` is a valid value (an optional setting).
    pub optional: bool,
    pub visible_when: Vec<Cond>,
    /// The record fields of a [`Kind::List`].
    pub item: Vec<Field>,
}

impl Field {
    fn new(path: impl Into<String>, label: &'static str, kind: Kind) -> Self {
        Self {
            path: path.into(),
            label,
            help: "",
            kind,
            min: None,
            max: None,
            step: None,
            unit: None,
            default: Value::Null,
            options: Vec::new(),
            options_source: None,
            keywords: "",
            advanced: false,
            affects: Affects::NextSession,
            secret: false,
            optional: false,
            visible_when: Vec::new(),
            item: Vec::new(),
        }
    }
    fn help(mut self, h: &'static str) -> Self {
        self.help = h;
        self
    }
    fn range(mut self, min: impl Into<Value>, max: impl Into<Value>) -> Self {
        self.min = Some(min.into());
        self.max = Some(max.into());
        self
    }
    fn step(mut self, s: f64) -> Self {
        self.step = Some(s);
        self
    }
    fn unit(mut self, u: &'static str) -> Self {
        self.unit = Some(u);
        self
    }
    fn kw(mut self, k: &'static str) -> Self {
        self.keywords = k;
        self
    }
    fn adv(mut self) -> Self {
        self.advanced = true;
        self
    }
    fn affects(mut self, a: Affects) -> Self {
        self.affects = a;
        self
    }
    fn secret(mut self) -> Self {
        self.secret = true;
        self
    }
    fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    fn options(mut self, o: Vec<(String, Value)>) -> Self {
        self.options = o;
        self
    }
    fn source(mut self, s: &'static str) -> Self {
        self.options_source = Some(s);
        self
    }
    fn when(mut self, path: impl Into<String>, values: Vec<Value>) -> Self {
        self.visible_when.push(Cond {
            path: path.into(),
            values,
        });
        self
    }
    fn items(mut self, item: Vec<Field>) -> Self {
        self.item = item;
        self
    }
}

pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub fields: Vec<Field>,
}

pub struct Tab {
    pub id: &'static str,
    pub label: &'static str,
    pub groups: Vec<Group>,
}

/// Settings paths with no control in the Settings window, and why. Together with the schema this
/// covers every leaf of `Settings::default()` exactly once.
pub const INTERNAL: &[(&str, &str)] = &[
    (
        "schema_version",
        "Settings schema marker (`ferrous_core::settings::SCHEMA_VERSION`): written and migrated by \
         the core, not a setting. A newer one is refused by the validator, an older one is migrated \
         on the next load.",
    ),
    ("audio.desktop_volume", "Mixer fader, not a Settings control"),
    ("audio.mic_volume", "Mixer fader, not a Settings control"),
    ("audio.desktop_name", "Renamed from the mixer strip"),
    ("audio.mic_name", "Renamed from the mixer strip"),
    ("audio.desktop_muted", "Mixer mute button"),
    ("audio.mic_muted", "Mixer mute button"),
    ("audio.desktop_filters", "Edited in the channel's filter window"),
    ("audio.mic_filters", "Edited in the channel's filter window"),
    ("audio.desktop_tracks", "Mixer track buttons"),
    ("audio.mic_tracks", "Mixer track buttons"),
    ("audio.desktop_monitor", "Mixer monitor control"),
    ("audio.mic_monitor", "Mixer monitor control"),
    (
        "audio.desktop_delay_ms",
        "The egui search index lists 'Audio delay' under Audio, but the window has no control; edited from the mixer channel",
    ),
    (
        "audio.mic_delay_ms",
        "The egui search index lists 'Audio delay' under Audio, but the window has no control; edited from the mixer channel",
    ),
    ("audio.extra_inputs", "Managed by the GoXLR setup and the mixer"),
    ("record.output_size", "Set by Recording presets, no Settings control"),
    ("recording_presets", "Managed by the Recording presets window"),
    ("soundboard.pads", "Edited in the Soundboard dock"),
    ("soundboard.duck_db", "Edited in the Soundboard dock"),
    ("soundboard.duck_channels", "Edited in the Soundboard dock"),
    ("soundboard.starters_added", "One-time migration flag"),
    ("ui.docks", "Dock layout state, owned by the dock host"),
    ("ui.hidden_stats", "Stats dock preference"),
    ("ui.recent_sources", "Add Source history"),
    ("ui.perf_current_scene_only", "Performance dock toggle"),
    ("ui.setup_done", "First-run flag"),
    ("ui.layout", "Serialized dock layout, owned by the dock host"),
    ("ui.saved_layouts", "Named layouts, owned by the dock host"),
    ("ui.lock_layout", "View menu toggle"),
    ("ui.mixer_vertical", "Mixer dock toggle"),
    ("ui.custom_docks", "Custom Browser Docks editor"),
    ("ui.preview_enabled", "Preview dock menu, not the Settings window"),
    ("ui.preview_max_fps", "Preview dock menu, not the Settings window"),
    ("ui.vertical_preview_detail", "Preview dock menu, not the Settings window"),
    ("ui.preview_slow_when_inactive", "Preview dock menu, not the Settings window"),
    ("ui.layout_rev", "Layout migration counter"),
    ("ui.motion", "No control in the egui Settings window; the Qt window may expose it"),
    ("ui.simple_mode", "Simple/Advanced toggle in the shell"),
    ("ui.advanced_layout", "Parked layout while Simple mode is on"),
    ("ui.tour_done", "First-run flag"),
    ("ui.onboarding_done", "First-run flag: the onboarding sheet was finished or skipped"),
    ("ui.mixer_collapsed_groups", "Mixer group collapse state"),
];

fn opt<T: Serialize>(name: &str, v: T) -> (String, Value) {
    (
        name.to_string(),
        serde_json::to_value(v).expect("enum serialises"),
    )
}

fn ints(items: &[(&str, i64)]) -> Vec<(String, Value)> {
    items
        .iter()
        .map(|(n, v)| ((*n).to_string(), json!(v)))
        .collect()
}

fn track_options() -> Vec<(String, Value)> {
    (0..TRACK_COUNT)
        .map(|t| (format!("Track {}", t + 1), json!(t)))
        .collect()
}

fn rate_control_options() -> Vec<(String, Value)> {
    RateControl::ALL.iter().map(|r| opt(r.label(), r)).collect()
}

fn encoder_fields(prefix: &str, affects: Affects, hide_when_same: bool) -> Vec<Field> {
    let p = |name: &str| format!("{prefix}.{name}");
    let rc = p("rate_control");
    let mut out = vec![
        Field::new(p("encoder"), "Encoder", Kind::Enum)
            .help("The FFmpeg encoder. The list depends on what this PC passed the encoder test for.")
            .source("probe.encoders")
            .kw("nvenc x264 hevc av1 amf qsv hardware software"),
        Field::new(rc.clone(), "Rate control", Kind::Enum)
            .options(rate_control_options())
            .kw("cbr vbr crf cqp quality bitrate"),
        Field::new(p("bitrate_kbps"), "Bitrate", Kind::Int)
            .range(500, 150_000)
            .step(50.0)
            .unit("kbps")
            .when(
                rc.clone(),
                vec![json!("Cbr"), json!("Vbr")],
            )
            .kw("upload quality cbr"),
        Field::new(p("quality"), "Quality", Kind::Int)
            .help("Lower is better quality and bigger files; 18 to 23 is typical for H.264.")
            .range(0, 63)
            .when(rc, vec![json!("Quality"), json!("Cqp")])
            .kw("crf cq qp quality"),
        Field::new(p("preset"), "Preset", Kind::Enum)
            .help("Encoder-specific speed/quality preset. Empty uses the encoder's default.")
            .source("probe.encoder_presets")
            .adv(),
        Field::new(p("effort"), "Encoding effort", Kind::Enum)
            .options(
                ferrous_core::EncoderEffort::ALL
                    .iter()
                    .map(|e| opt(e.label(), e))
                    .collect(),
            )
            .help("NVENC only. Balanced turns off look-ahead, multipass and B-frames: about two points less 3D at 1080p60, same bitrate.")
            .adv()
            .kw("nvenc lookahead multipass b-frames gpu"),
        Field::new(p("keyframe_interval_secs"), "Keyframe interval", Kind::Int)
            .range(1, 10)
            .unit("s")
            .adv(),
        Field::new(p("b_frames"), "B-frames", Kind::Int).range(0, 4).adv(),
        Field::new(p("custom_args"), "Custom FFmpeg options", Kind::Text)
            .help("Extra raw FFmpeg arguments appended after the generated ones, e.g. -tune zerolatency.")
            .adv()
            .kw("ffmpeg arguments flags"),
    ];
    for f in &mut out {
        f.affects = affects;
        if hide_when_same {
            f.visible_when.push(Cond {
                path: "record.same_as_stream".into(),
                values: vec![json!(false)],
            });
        }
    }
    out
}

fn service_options() -> Vec<(String, Value)> {
    STREAM_SERVICES
        .iter()
        .map(|(name, _)| ((*name).to_string(), json!(name)))
        .collect()
}

fn canvas_options() -> Vec<(String, Value)> {
    vec![
        opt("Main canvas", Canvas::Main),
        opt("Vertical canvas", Canvas::Vertical),
    ]
}

fn action_options() -> Vec<(String, Value)> {
    HotkeyAction::all()
        .into_iter()
        .map(|a| {
            let tag = serde_json::to_value(&a)
                .ok()
                .and_then(|v| v.get("action").cloned())
                .unwrap_or(Value::Null);
            (a.label().to_string(), tag)
        })
        .collect()
}

fn destination_item() -> Vec<Field> {
    let mut f = vec![
        Field::new("enabled", "Enabled", Kind::Bool),
        Field::new("name", "Name", Kind::Text),
        Field::new("server", "Server", Kind::Text)
            .help("rtmp://, rtmps://, srt:// or a WHIP URL. Empty with ask-each-time on."),
        Field::new("key", "Stream key", Kind::Text).secret(),
        Field::new(
            "ask_each_time",
            "Ask for server and key each time I go live",
            Kind::Bool,
        )
        .help("TikTok issues a new server and key per session."),
        Field::new("canvas", "Canvas", Kind::Enum).options(canvas_options()),
        Field::new("output_width", "Output width", Kind::Int)
            .range(0, 7680)
            .unit("px")
            .help("0 = the canvas size."),
        Field::new("output_height", "Output height", Kind::Int)
            .range(0, 7680)
            .unit("px")
            .help("0 = the canvas size."),
    ];
    f.extend(encoder_fields("encoder", Affects::NextSession, false));
    f.push(
        Field::new("audio_bitrate_kbps", "Audio bitrate", Kind::Int)
            .range(64, 320)
            .unit("kbps"),
    );
    f.push(Field::new("audio_track", "Audio track", Kind::Enum).options(track_options()));
    f
}

fn link_item() -> Vec<Field> {
    vec![
        Field::new("enabled", "Enabled", Kind::Bool),
        Field::new("name", "Name", Kind::Text),
        Field::new("target", "Send", Kind::Object).help(
            "{\"kind\":\"program\"} | {\"kind\":\"scene\",\"name\":..} | {\"kind\":\"source\",\"name\":..}",
        ),
        Field::new("codec", "Codec", Kind::Object).help(
            "{\"codec\":\"jpeg\",\"quality\":30-100,\"full_chroma\":bool} | {\"codec\":\"lossless\"} | {\"codec\":\"hardware\",\"encoder\":..,\"bitrate_kbps\":1000-200000,\"preset\":1-7}",
        ),
        Field::new("width", "Width", Kind::Int)
            .range(0, 7680)
            .unit("px")
            .help("0 = same as canvas."),
        Field::new("height", "Height", Kind::Int)
            .range(0, 4320)
            .unit("px")
            .help("0 = same as canvas."),
        Field::new("fps", "Frame rate", Kind::Int)
            .range(0, 240)
            .help("0 = same as canvas."),
        Field::new("port", "Port", Kind::Int)
            .range(0, 65535)
            .help("0 = automatic (47778 or the next free port)."),
        Field::new("pin", "Pairing PIN", Kind::Text)
            .secret()
            .help("Empty = open link: anyone on the network can watch."),
        Field::new("audio", "Send audio", Kind::Bool),
        Field::new("audio_track", "Audio track", Kind::Enum).options(track_options()),
    ]
}

fn hotkey_item() -> Vec<Field> {
    vec![
        Field::new("keys", "Keys", Kind::Text).help("For example Ctrl+Shift+R or F9."),
        Field::new("action", "Action", Kind::Enum).options(action_options()),
        Field::new("scene", "Scene", Kind::Enum)
            .source("scenes")
            .when(
                "action",
                vec![json!("switch_scene"), json!("toggle_source_visibility")],
            ),
        Field::new("source", "Source", Kind::Enum)
            .source("scene_sources")
            .when("action", vec![json!("toggle_source_visibility")]),
        Field::new("channel", "Mixer channel", Kind::Enum)
            .source("mixer.channels")
            .when("action", vec![json!("toggle_mute")]),
    ]
}

fn build_tabs() -> Vec<Tab> {
    use Affects::*;
    let theme_opts = vec![
        ("Graphite".to_string(), json!("graphite")),
        ("Studio Glass".to_string(), json!("glass")),
        ("Broadcast".to_string(), json!("broadcast")),
    ];

    let general = Tab {
        id: "general",
        label: "General",
        groups: vec![
            Group {
                id: "appearance",
                label: "Appearance",
                fields: vec![
                    Field::new("ui.theme", "Interface style", Kind::Enum)
                        .help("Previews as you click and is kept when you press OK.")
                        .options(theme_opts)
                        .affects(Cosmetic)
                        .kw("theme colours appearance look dark light skin graphite glass broadcast"),
                    Field::new("ui.glass", "Panel style", Kind::Enum)
                        .help("Solid is opaque; Frosted and Full let the backdrop glow through.")
                        .options(ints(&[("Solid", 0), ("Frosted", 1), ("Full", 2)]))
                        .when("ui.theme", vec![json!("glass")])
                        .affects(Cosmetic)
                        .kw("glass blur translucent transparency frosted"),
                    Field::new("ui.max_fps", "Window frame rate", Kind::Enum)
                        .help("The most times a second the window redraws. It does not change the video frame rate. Lower uses less GPU.")
                        .options(ints(&[
                            ("30 fps", 30),
                            ("60 fps", 60),
                            ("120 fps", 120),
                            ("144 fps", 144),
                            ("240 fps", 240),
                            ("Unlimited", 0),
                        ]))
                        .unit("fps")
                        .affects(Cosmetic)
                        .kw("fps cap limit redraw refresh 60 120 144 240 gpu"),
                ],
            },
            Group {
                id: "accessibility",
                label: "Accessibility",
                fields: vec![
                    Field::new("ui.ui_scale", "Interface size", Kind::Float)
                        .help("Makes text, buttons and everything else bigger or smaller.")
                        .range(0.8, 2.0)
                        .step(0.05)
                        .affects(Cosmetic)
                        .kw("accessibility bigger smaller text scale ctrl zoom"),
                    Field::new("ui.high_contrast", "High-contrast colours", Kind::Bool)
                        .help("Black background, white text and strong outlines.")
                        .affects(Cosmetic)
                        .kw("accessibility contrast low vision black white"),
                    Field::new(
                        "ui.meter_patterns",
                        "Colour-blind-friendly level meters",
                        Kind::Bool,
                    )
                    .help("Meters get a hatched pattern in the loud zones and a safer palette.")
                    .affects(Cosmetic)
                    .kw("accessibility colorblind red green hatch"),
                ],
            },
            Group {
                id: "helpers",
                label: "Helpers",
                fields: vec![
                    Field::new(
                        "ui.preflight",
                        "Check for problems before recording or streaming",
                        Kind::Bool,
                    )
                    .help("Looks for a missing stream key, a muted microphone, a full disk and similar.")
                    .affects(Live)
                    .kw("preflight warning helper muted problems"),
                    Field::new("ui.check_updates", "Check for updates at startup", Kind::Bool)
                        .help("Asks GitHub for the latest release shortly after launch.")
                        .affects(Restart)
                        .kw("upgrade newer version release github network startup"),
                    // The helper (Eric) toggles. `show Eric` is the inverse of `ui.eric_dismissed`
                    // in the window (the stored flag is "dismissed"), the same shape as OBS's
                    // "don't show again" flags.
                    Field::new("ui.eric_dismissed", "Show Eric", Kind::Bool)
                        .help("Draw the helper in the corner of the window. Off hides him and his tips.")
                        .affects(Cosmetic)
                        .kw("eric helper character mascot hide show dismissed"),
                    Field::new("ui.eric_animated", "Animate Eric", Kind::Bool)
                        .help("Idle sway, blinking and twitches. Off freezes him in a still pose.")
                        .affects(Cosmetic)
                        .kw("eric helper animation motion idle sway blink"),
                    Field::new("ui.eric_quips", "Eric's quips", Kind::Bool)
                        .help("A one-line remark above the plain explanation. Off leaves the plain text only.")
                        .affects(Cosmetic)
                        .kw("eric helper quips remarks hints words"),
                ],
            },
        ],
    };

    let stream = Tab {
        id: "stream",
        label: "Stream",
        groups: vec![
            Group {
                id: "destination",
                label: "Destination",
                fields: vec![
                    Field::new("stream.service", "Service", Kind::Enum)
                        .help("Picking a service fills in its server.")
                        .options(service_options())
                        .kw("twitch youtube tiktok facebook rtmp"),
                    Field::new("stream.server", "Server", Kind::Text)
                        .help("rtmp://, rtmps://, srt:// or a WHIP URL.")
                        .kw("url rtmp srt whip server"),
                    Field::new("stream.key", "Stream key", Kind::Text)
                        .secret()
                        .kw("password secret key"),
                ],
            },
            Group {
                id: "encoder",
                label: "Streaming encoder",
                fields: encoder_fields("stream.encoder", NextSession, false),
            },
            Group {
                id: "audio",
                label: "Audio",
                fields: vec![
                    Field::new("stream.audio_bitrate_kbps", "Audio bitrate", Kind::Int)
                        .range(64, 320)
                        .unit("kbps"),
                    Field::new("stream.audio_track", "Audio track", Kind::Enum)
                        .help("Which mixer track is streamed.")
                        .options(track_options()),
                ],
            },
            Group {
                id: "multistream",
                label: "Multistream destinations",
                fields: vec![Field::new("destinations", "Destinations", Kind::List)
                    .help("Each destination starts with Start Streaming and has its own canvas, encoder and bitrate.")
                    .items(destination_item())
                    .kw("multistream destinations extra second simulcast restream")],
            },
        ],
    };

    let recording = Tab {
        id: "recording",
        label: "Recording",
        groups: vec![
            Group {
                id: "file",
                label: "File",
                fields: vec![
                    Field::new("record.folder", "Folder", Kind::Path)
                        .kw("save location path videos directory"),
                    Field::new("record.filename_format", "File name", Kind::Text)
                        .help("A strftime format, e.g. %Y-%m-%d %H-%M-%S.")
                        .kw("naming date time"),
                    Field::new("record.format", "Format", Kind::Enum)
                        .options(
                            RecordingFormat::ALL
                                .iter()
                                .map(|f| opt(f.label(), f))
                                .collect(),
                        )
                        .kw("mkv mp4 mov container"),
                    Field::new("record.join_recovered_segments", "Join recovered segments", Kind::Bool)
                        .help(
                            "After a GPU/encoder failure the recording continues in a new segment. Join them into one (joined) file when recording stops; the segments are kept.",
                        )
                        .kw("recover join concat segment"),
                    Field::new("record.vertical_too", "Also record vertical 9:16", Kind::Bool)
                        .help(
                            "Writes a second file off the vertical canvas alongside the main recording. Needs the vertical canvas in Video.",
                        )
                        .kw("vertical tiktok shorts reels portrait second file"),
                ],
            },
            Group {
                id: "audio",
                label: "Audio",
                fields: vec![
                    Field::new("record.audio_codec", "Audio codec", Kind::Enum).options(
                        AudioCodec::ALL.iter().map(|c| opt(c.label(), c)).collect(),
                    ),
                    Field::new("record.audio_bitrate_kbps", "Audio bitrate", Kind::Int)
                        .help("Used by AAC and Opus.")
                        .range(64, 512)
                        .unit("kbps"),
                    Field::new("record.audio_tracks", "Audio tracks", Kind::Multiselect)
                        .help("Tracks written to the file (MKV, MOV and MP4 support several). At least one.")
                        .options(
                            (0..TRACK_COUNT)
                                .map(|t| (format!("Track {}", t + 1), json!(1u32 << t)))
                                .collect(),
                        )
                        .kw("multitrack separate mic desktop"),
                ],
            },
            Group {
                id: "encoder",
                label: "Recording encoder",
                fields: {
                    let mut v = vec![Field::new(
                        "record.same_as_stream",
                        "Use the streaming encoder settings",
                        Kind::Bool,
                    )
                    .kw("recording encoder same stream")];
                    v.extend(encoder_fields("record.encoder", NextSession, true));
                    v
                },
            },
            Group {
                id: "replay",
                label: "Replay buffer",
                fields: vec![
                    Field::new("replay.seconds", "Keep the last", Kind::Int)
                        .range(5, 600)
                        .unit("s")
                        .kw("replay buffer instant clip save last seconds"),
                    Field::new("replay.format", "Replay format", Kind::Enum).options(
                        RecordingFormat::ALL
                            .iter()
                            .map(|f| opt(f.label(), f))
                            .collect(),
                    ),
                    Field::new(
                        "replay.vertical_too",
                        "Also save a vertical (9:16) clip",
                        Kind::Bool,
                    )
                    .help("Needs the vertical canvas in Video."),
                ],
            },
        ],
    };

    let video = Tab {
        id: "video",
        label: "Video",
        groups: vec![
            Group {
                id: "canvas",
                label: "Canvas and output",
                fields: vec![
                    Field::new("output", "Output", Kind::Enum)
                        .help(
                            "Which canvas the stream and recording use: the horizontal one, the \
                             vertical one (TikTok, Shorts, Reels), or both (a second encoder \
                             session). The vertical modes need the vertical canvas turned on.",
                        )
                        .options(vec![
                            ("Landscape".to_string(), json!("landscape")),
                            ("Vertical".to_string(), json!("vertical")),
                            ("Both".to_string(), json!("both")),
                        ])
                        .kw("output mode landscape horizontal wide 16:9 vertical portrait 9:16 tiktok shorts reels both canvas primary"),
                    Field::new("video.base_width", "Base (canvas) width", Kind::Int)
                        .range(16, 7680)
                        .step(2.0)
                        .unit("px")
                        .affects(Live)
                        .kw("canvas size 1080p 1440p 4k scale resolution"),
                    Field::new("video.base_height", "Base (canvas) height", Kind::Int)
                        .range(16, 4320)
                        .step(2.0)
                        .unit("px")
                        .affects(Live)
                        .kw("canvas size 1080p 1440p 4k scale resolution"),
                    Field::new("video.output_width", "Output (scaled) width", Kind::Int)
                        .range(16, 7680)
                        .step(2.0)
                        .unit("px")
                        .affects(NextSession)
                        .kw("output scale resolution"),
                    Field::new("video.output_height", "Output (scaled) height", Kind::Int)
                        .range(16, 4320)
                        .step(2.0)
                        .unit("px")
                        .affects(NextSession)
                        .kw("output scale resolution"),
                    Field::new("video.fps", "Frame rate", Kind::Enum)
                        .options(
                            ALLOWED_FPS
                                .iter()
                                .map(|f| (format!("{f} fps"), json!(f)))
                                .collect(),
                        )
                        .unit("fps")
                        .affects(Live)
                        .kw("fps 30 60 120 144"),
                    Field::new("video.vertical", "Vertical canvas", Kind::Size)
                        .help("A second canvas for TikTok, Shorts and Reels. Off when null.")
                        .range(json!([240, 426]), json!([2160, 3840]))
                        .unit("px")
                        .optional()
                        .affects(Live)
                        .kw("tiktok shorts reels 9:16 portrait vertical"),
                    Field::new("video.renderer", "Compositor", Kind::Enum)
                        .options(vec![
                            opt("GPU (fall back to CPU)", RendererMode::Auto),
                            opt("CPU only", RendererMode::Cpu),
                        ])
                        .affects(Restart)
                        .kw("compositor gpu cpu graphics renderer"),
                ],
            },
            Group {
                id: "advanced",
                label: "Advanced rendering",
                fields: vec![
                    Field::new("cpu_mode", "CPU placement (X3D)", Kind::Enum)
                        .help("Auto keeps Ferrous off the 3D V-Cache CCD while a fullscreen game is focused. Always splits whenever the CPU has that layout; Off leaves affinity alone.")
                        .options(vec![
                            opt("Auto (while a game is focused)", CpuMode::Auto),
                            opt("Always", CpuMode::Always),
                            opt("Off", CpuMode::Off),
                        ])
                        .adv()
                        .affects(Live)
                        .kw("affinity x3d ryzen frequency ccd cpu pin game scheduler"),
                    Field::new("video.gpu_priority", "GPU priority", Kind::Bool)
                        .help("Schedule Ferrous Studio's GPU work ahead of other programs. Works best as administrator.")
                        .adv()
                        .affects(Restart)
                        .kw("lag latency game priority"),
                    Field::new("video.zero_copy_encoding", "Zero-copy encoding", Kind::Bool)
                        .help("Encode on the GPU without copying frames (NVIDIA).")
                        .adv()
                        .kw("nvenc gpu encoder zero copy in-process ffmpeg pipe"),
                    Field::new("video.gpu_link_frames", "Link pictures on the GPU", Kind::Bool)
                        .help("Keep Ferrous Link pictures on the GPU (experimental). Applies to the next picture; no restart or reconnect is needed.")
                        .adv()
                        .affects(Live)
                        .kw("link gpu experimental"),
                    Field::new("video.gpu_preview", "GPU preview", Kind::Bool)
                        .help("Show the preview straight from the GPU (experimental). Takes effect on restart.")
                        .adv()
                        .affects(Restart)
                        .kw("preview gpu shared device window copy readback experimental"),
                ],
            },
        ],
    };

    let audio = Tab {
        id: "audio",
        label: "Audio",
        groups: vec![Group {
            id: "devices",
            label: "Devices",
            fields: vec![
                Field::new("audio.desktop_enabled", "Desktop audio", Kind::Bool)
                    .affects(Restart)
                    .kw("input output speaker wasapi desktop"),
                Field::new("audio.desktop_device", "Desktop audio device", Kind::Enum)
                    .help("Captured with WASAPI loopback from this output device. Default follows Windows.")
                    .source("audio.output_devices")
                    .optional()
                    .affects(Restart)
                    .kw("input output speaker wasapi desktop"),
                Field::new("audio.mic_enabled", "Microphone", Kind::Bool)
                    .affects(Restart)
                    .kw("mic microphone input"),
                Field::new("audio.mic_device", "Microphone device", Kind::Enum)
                    .source("audio.input_devices")
                    .optional()
                    .affects(Restart)
                    .kw("mic microphone input wasapi"),
                Field::new("audio.monitor_device", "Monitoring device", Kind::Enum)
                    .source("audio.output_devices")
                    .optional()
                    .affects(Restart)
                    .kw("monitor headphones output"),
            ],
        }],
    };

    let hotkeys = Tab {
        id: "hotkeys",
        label: "Hotkeys",
        groups: vec![Group {
            id: "hotkeys",
            label: "Global hotkeys",
            fields: vec![Field::new("hotkeys", "Hotkeys", Kind::List)
                .help("Global hotkeys work even while a game has focus.")
                .items(hotkey_item())
                .affects(Live)
                .kw("hotkeys shortcut keyboard keys bind")],
        }],
    };

    let link = Tab {
        id: "link",
        label: "Ferrous Link",
        groups: vec![Group {
            id: "outputs",
            label: "Link outputs",
            fields: vec![Field::new("links", "Ferrous Link outputs", Kind::List)
                .help("Send this PC's video and audio to another Ferrous Studio on your network.")
                .items(link_item())
                .affects(Live)
                .kw("link send receive network lan second pc teleport")],
        }],
    };

    let advanced = Tab {
        id: "advanced",
        label: "Advanced",
        groups: vec![
            Group {
                id: "ffmpeg",
                label: "FFmpeg",
                fields: vec![Field::new("ffmpeg_path", "FFmpeg path", Kind::Path)
                    .help("Empty = next to Ferrous Studio.exe, then PATH.")
                    .kw("ffmpeg.exe encoder binary location")],
            },
            Group {
                id: "remote",
                label: "Remote control (obs-websocket compatible)",
                fields: vec![
                    Field::new("remote.enabled", "Enable remote control server", Kind::Bool)
                        .affects(Live)
                        .kw("remote obs-websocket stream deck touch portal streamer.bot"),
                    Field::new("remote.port", "Port", Kind::Int)
                        .range(1024, 65535)
                        .affects(Live),
                    Field::new("remote.password", "Password", Kind::Text)
                        .secret()
                        .affects(Live)
                        .kw("password secret remote"),
                    Field::new(
                        "remote.allow_network",
                        "Let other PCs on my network connect",
                        Kind::Bool,
                    )
                    .help("Needs a password.")
                    .affects(Live),
                ],
            },
        ],
    };

    vec![
        general, stream, recording, video, audio, hotkeys, link, advanced,
    ]
}

/// The value at a dotted path, if any.
pub fn lookup<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(root, |v, k| v.get(k))
}

fn fill_defaults(fields: &mut [Field], root: &Value) {
    for f in fields {
        f.default = lookup(root, &f.path).cloned().unwrap_or(Value::Null);
        if !f.item.is_empty() {
            let item_default = match f.path.as_str() {
                "destinations" => serde_json::to_value(ferrous_core::StreamDestination::default()),
                "links" => serde_json::to_value(ferrous_core::LinkOutputSettings::default()),
                "hotkeys" => serde_json::to_value(ferrous_core::Hotkey {
                    keys: String::new(),
                    action: HotkeyAction::ToggleRecording,
                }),
                _ => Ok(Value::Null),
            }
            .unwrap_or(Value::Null);
            fill_defaults(&mut f.item, &item_default);
            // Hotkey payload fields are only present on some actions.
            for i in &mut f.item {
                if i.default.is_null() && !i.optional {
                    i.default = Value::String(String::new());
                }
            }
        }
    }
}

pub struct Schema {
    pub tabs: Vec<Tab>,
}

pub fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let root = serde_json::to_value(Settings::default()).expect("settings serialise");
        let mut tabs = build_tabs();
        for t in &mut tabs {
            for g in &mut t.groups {
                fill_defaults(&mut g.fields, &root);
            }
        }
        Schema { tabs }
    })
}

impl Schema {
    /// Every top-level field, tab by tab.
    pub fn fields(&self) -> impl Iterator<Item = &Field> {
        self.tabs
            .iter()
            .flat_map(|t| t.groups.iter().flat_map(|g| g.fields.iter()))
    }

    pub fn find(&self, path: &str) -> Option<&Field> {
        self.fields().find(|f| f.path == path)
    }

    pub fn is_internal(path: &str) -> bool {
        INTERNAL.iter().any(|(p, _)| *p == path)
    }
}

fn field_json(f: &Field) -> Value {
    let mut o = Map::new();
    o.insert("path".into(), json!(f.path));
    o.insert("label".into(), json!(f.label));
    o.insert("help".into(), json!(f.help));
    o.insert("kind".into(), json!(f.kind.as_str()));
    if let Some(v) = &f.min {
        o.insert("min".into(), v.clone());
    }
    if let Some(v) = &f.max {
        o.insert("max".into(), v.clone());
    }
    if let Some(v) = f.step {
        o.insert("step".into(), json!(v));
    }
    if let Some(u) = f.unit {
        o.insert("unit".into(), json!(u));
    }
    o.insert("default".into(), f.default.clone());
    if !f.options.is_empty() {
        let opts: Vec<Value> = f
            .options
            .iter()
            .map(|(n, v)| json!({"name": n, "value": v}))
            .collect();
        o.insert("options".into(), Value::Array(opts));
    }
    if let Some(s) = f.options_source {
        o.insert("options_source".into(), json!(s));
    }
    let kws: Vec<&str> = f.keywords.split_whitespace().collect();
    o.insert("keywords".into(), json!(kws));
    o.insert("advanced".into(), json!(f.advanced));
    o.insert("affects".into(), json!(f.affects.as_str()));
    o.insert("secret".into(), json!(f.secret));
    if f.optional {
        o.insert("optional".into(), json!(true));
    }
    if !f.visible_when.is_empty() {
        let conds: Vec<Value> = f
            .visible_when
            .iter()
            .map(|c| json!({"path": c.path, "equals_any": c.values}))
            .collect();
        o.insert("visible_when".into(), Value::Array(conds));
    }
    if !f.item.is_empty() {
        o.insert(
            "item".into(),
            Value::Array(f.item.iter().map(field_json).collect()),
        );
    }
    Value::Object(o)
}

/// The `ferrous.config.schema/1` envelope.
pub fn schema_json() -> Value {
    let s = schema();
    let tabs: Vec<Value> = s
        .tabs
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "label": t.label,
                "groups": t.groups.iter().map(|g| json!({
                    "id": g.id,
                    "label": g.label,
                    "fields": g.fields.iter().map(field_json).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let internal: Vec<Value> = INTERNAL
        .iter()
        .map(|(p, why)| json!({"path": p, "reason": why}))
        .collect();
    json!({
        "schema": SCHEMA_ID,
        "tabs": tabs,
        "internal": internal,
        "limits": {
            "track_count": TRACK_COUNT,
            "max_text": MAX_TEXT,
            "max_path": MAX_PATH,
            "max_list": MAX_LIST,
            "allowed_fps": ALLOWED_FPS,
        },
    })
}

/// The leaf paths of a settings JSON value: scalars, `null`, arrays and empty objects are leaves.
pub fn leaf_paths(v: &Value) -> Vec<String> {
    fn walk(v: &Value, prefix: &str, out: &mut Vec<String>) {
        match v {
            Value::Object(m) if !m.is_empty() => {
                for (k, child) in m {
                    let p = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    walk(child, &p, out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }
    let mut out = Vec::new();
    walk(v, "", &mut out);
    out
}
