//! The filter table: every kind, its parameters, ranges, units and defaults, written by hand and
//! checked against `ferrous_core::filters` by the tests (both directions). It is the single source
//! for the schema, the validator, the chain operations and the one-line summaries.
//!
//! Ranges and labels are the ones the egui filter editor shows (`app/src/filters_ui.rs`).

use std::sync::OnceLock;

use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    Video,
    Audio,
}

impl Media {
    pub fn parse(s: &str) -> Option<Media> {
        match s {
            "video" => Some(Media::Video),
            "audio" => Some(Media::Audio),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Media::Video => "video",
            Media::Audio => "audio",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PKind {
    Bool,
    Int,
    Float,
    Text,
    Path,
    Color,
    /// A fixed list of choices. No `ferrous-core` filter has one today; the validator and the
    /// schema support it so a future one needs only a table entry.
    #[allow(dead_code)]
    Enum,
    Rgb,
}

impl PKind {
    pub fn name(self) -> &'static str {
        match self {
            PKind::Bool => "bool",
            PKind::Int => "int",
            PKind::Float => "float",
            PKind::Text => "text",
            PKind::Path => "path",
            PKind::Color => "color",
            PKind::Enum => "enum",
            PKind::Rgb => "rgb",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Param {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: PKind,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: Option<&'static str>,
    pub default: Value,
    pub options: Vec<(&'static str, Value)>,
    pub advanced: bool,
    /// The key must be present for serde to accept the filter (no `#[serde(default)]`).
    pub required: bool,
    /// An empty string is "not chosen yet": reported as `empty`, tolerated by chain operations.
    pub non_empty: bool,
    pub max_len: Option<usize>,
}

impl Param {
    fn new(id: &'static str, label: &'static str, kind: PKind, default: Value) -> Param {
        Param {
            id,
            label,
            help: "",
            kind,
            min: None,
            max: None,
            step: None,
            unit: None,
            default,
            options: Vec::new(),
            advanced: false,
            required: true,
            non_empty: false,
            max_len: None,
        }
    }
    fn help(mut self, h: &'static str) -> Param {
        self.help = h;
        self
    }
    fn unit(mut self, u: &'static str) -> Param {
        self.unit = Some(u);
        self
    }
    fn advanced(mut self) -> Param {
        self.advanced = true;
        self
    }
    fn optional(mut self) -> Param {
        self.required = false;
        self
    }
    fn non_empty(mut self) -> Param {
        self.non_empty = true;
        self
    }
    fn max_len(mut self, n: usize) -> Param {
        self.max_len = Some(n);
        self
    }
}

fn int(id: &'static str, label: &'static str, min: u32, max: u32, default: u32) -> Param {
    let mut p = Param::new(id, label, PKind::Int, json!(default));
    p.min = Some(f64::from(min));
    p.max = Some(f64::from(max));
    p.step = Some(1.0);
    p
}

fn float(
    id: &'static str,
    label: &'static str,
    min: f64,
    max: f64,
    step: f64,
    default: f64,
) -> Param {
    let mut p = Param::new(id, label, PKind::Float, json!(default));
    p.min = Some(min);
    p.max = Some(max);
    p.step = Some(step);
    p
}

fn text(id: &'static str, label: &'static str, max_len: usize) -> Param {
    Param::new(id, label, PKind::Text, json!("")).max_len(max_len)
}

fn path(id: &'static str, label: &'static str) -> Param {
    Param::new(id, label, PKind::Path, json!("")).max_len(MAX_PATH_CHARS)
}

pub(crate) const MAX_PATH_CHARS: usize = 4096;
pub(crate) const MAX_ID_CHARS: usize = 256;
pub(crate) const MAX_SETTINGS_CHARS: usize = 64 * 1024;
pub(crate) const MAX_STATE_CHARS: usize = 240 * 1024;

/// How `describe` writes a row's one-line summary.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Summary {
    /// These params, in order, always shown.
    Fixed(&'static [&'static str]),
    /// Params that differ from their default (at most 3); "no changes" when none do.
    Changed,
}

#[derive(Clone, Debug)]
pub(crate) enum Status {
    Implemented,
    /// Exists in `ferrous-core` but nothing renders it. Never offered by the panel.
    Planned(&'static str),
}

#[derive(Clone, Debug)]
pub(crate) struct Kind {
    pub media: Media,
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
    pub help: &'static str,
    pub summary: Summary,
    pub params: Vec<Param>,
    pub status: Status,
}

impl Kind {
    pub fn param(&self, id: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.id == id)
    }
    pub fn implemented(&self) -> bool {
        matches!(self.status, Status::Implemented)
    }
}

/// The `enabled` switch every filter has (`Filter<T>::enabled`).
pub(crate) fn enabled_param() -> Param {
    Param::new("enabled", "Enabled", PKind::Bool, json!(true))
        .help("Turns the filter on or off without removing it.")
}

/// Kinds that are in `ferrous-core` but not rendered today: `(media, id, reason)`. Empty: the
/// renderer (`ferrous-render::filters`) and the audio chain (`ferrous-audio::filters`) both handle
/// every variant. A kind listed here leaves `kinds` and appears in `planned`, and the validator and
/// the chain operations refuse it.
pub(crate) const PLANNED: &[(Media, &str, &str)] = &[];

fn video_kinds() -> Vec<Kind> {
    let v = Media::Video;
    vec![
        Kind {
            media: v,
            id: "chroma_key",
            label: "Chroma Key",
            category: "Keying",
            help: "Removes a key color, usually a green or blue screen. Similarity, smoothness and spill use OBS's 1 to 1000 scale.",
            summary: Summary::Fixed(&["similarity"]),
            params: vec![
                Param::new("key_rgb", "Key color", PKind::Rgb, json!([0, 255, 0]))
                    .help("The color to remove. Green and blue are the usual choices."),
                int("similarity", "Similarity", 1, 1000, 400)
                    .help("How close to the key color a pixel must be to disappear."),
                int("smoothness", "Smoothness", 1, 1000, 80)
                    .help("Softens the edge between removed and kept pixels."),
                int("spill", "Spill reduction", 1, 1000, 100)
                    .help("Removes the key color's reflection on the subject."),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: v,
            id: "color_correction",
            label: "Color Correction",
            category: "Color",
            help: "Gamma, contrast, brightness, saturation, hue and opacity. All zero (opacity 1) changes nothing.",
            summary: Summary::Changed,
            params: vec![
                float("gamma", "Gamma", -3.0, 3.0, 0.01, 0.0),
                float("contrast", "Contrast", -4.0, 4.0, 0.01, 0.0),
                float("brightness", "Brightness", -1.0, 1.0, 0.01, 0.0),
                float("saturation", "Saturation", -1.0, 5.0, 0.01, 0.0),
                float("hue_shift", "Hue shift", -180.0, 180.0, 1.0, 0.0).unit("°"),
                float("opacity", "Opacity", 0.0, 1.0, 0.01, 1.0),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: v,
            id: "scroll",
            label: "Scroll",
            category: "Motion",
            help: "Scrolls the source, wrapping around, in pixels per second.",
            summary: Summary::Fixed(&["speed_x", "speed_y"]),
            params: vec![
                float("speed_x", "Horizontal", -500.0, 500.0, 1.0, 50.0).unit("px/s"),
                float("speed_y", "Vertical", -500.0, 500.0, 1.0, 0.0).unit("px/s"),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: v,
            id: "lut",
            label: "Apply LUT",
            category: "Color",
            help: "Applies a .cube 3D color lookup table. Choose the file before saving: an empty path is incomplete.",
            summary: Summary::Fixed(&["path", "amount"]),
            params: vec![
                path("path", "LUT file")
                    .non_empty()
                    .help("A .cube file. It is not read here; the engine loads it."),
                float("amount", "Amount", 0.0, 1.0, 0.01, 1.0),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: v,
            id: "background_removal",
            label: "Background Removal",
            category: "Keying",
            help: "Keeps the person and removes what is behind them, with no green screen. Runs a small model on a background thread. One per chain.",
            summary: Summary::Fixed(&["threshold"]),
            params: vec![
                float("threshold", "Threshold", 0.1, 0.9, 0.01, 0.5)
                    .optional()
                    .help("How sure the model must be that a pixel is you. Raise it to cut more of the background, lower it if parts of you disappear."),
                float("softness", "Edge softness", 0.0, 0.4, 0.01, 0.12)
                    .optional()
                    .help("Feathers the cut-out edge."),
                float("smoothing", "Smoothing", 0.0, 0.9, 0.01, 0.5)
                    .optional()
                    .advanced()
                    .help("Steadies the edge over time. Higher is calmer but lags fast movement."),
                {
                    let mut p = int("max_fps", "Model rate", 5, 60, 20)
                        .optional()
                        .advanced()
                        .help("How often the model runs per second. The mask follows between runs, so 15 to 20 looks smooth and keeps CPU use low.");
                    p.unit = Some("/s");
                    p
                },
            ],
            status: Status::Implemented,
        },
        Kind {
            media: v,
            id: "plugin",
            label: "Plugin Filter",
            category: "Plugin",
            help: "A video filter from a plugin DLL. The plugin id comes from the plugin list; settings is a JSON object. A chain with a plugin filter runs on the CPU path.",
            summary: Summary::Fixed(&["plugin"]),
            params: plugin_params(),
            status: Status::Implemented,
        },
    ]
}

fn plugin_params() -> Vec<Param> {
    vec![
        text("plugin", "Plugin", MAX_ID_CHARS)
            .non_empty()
            .help("The plugin's id, as listed by the plugin host."),
        text("settings", "Settings", MAX_SETTINGS_CHARS)
            .optional()
            .advanced()
            .help("The plugin's settings as a JSON object. Empty means defaults."),
    ]
}

fn audio_kinds() -> Vec<Kind> {
    let a = Media::Audio;
    vec![
        Kind {
            media: a,
            id: "gain",
            label: "Gain",
            category: "Level",
            help: "Makes the source louder or quieter.",
            summary: Summary::Fixed(&["db"]),
            params: vec![float("db", "Gain", -30.0, 30.0, 0.1, 0.0).unit("dB")],
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "noise_suppression",
            label: "Noise Suppression",
            category: "Cleanup",
            help: "RNNoise: removes fans, hum and keyboard noise. It has no settings.",
            summary: Summary::Fixed(&[]),
            params: vec![],
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "noise_gate",
            label: "Noise Gate",
            category: "Cleanup",
            help: "Mutes the source when it is quieter than the close threshold and opens again above the open threshold.",
            summary: Summary::Fixed(&["close_db", "open_db"]),
            params: vec![
                float("open_db", "Open threshold", -96.0, 0.0, 0.5, -26.0).unit("dB"),
                float("close_db", "Close threshold", -96.0, 0.0, 0.5, -32.0)
                    .unit("dB")
                    .help("Should not be above the open threshold."),
                float("attack_ms", "Attack", 0.0, 1000.0, 1.0, 25.0).unit("ms").advanced(),
                float("hold_ms", "Hold", 0.0, 5000.0, 1.0, 200.0).unit("ms").advanced(),
                float("release_ms", "Release", 0.0, 5000.0, 1.0, 150.0).unit("ms").advanced(),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "compressor",
            label: "Compressor",
            category: "Dynamics",
            help: "Reduces the difference between loud and quiet parts.",
            summary: Summary::Fixed(&["ratio", "threshold_db"]),
            params: vec![
                float("ratio", "Ratio", 1.0, 32.0, 0.5, 10.0).unit(":1"),
                float("threshold_db", "Threshold", -60.0, 0.0, 0.5, -18.0).unit("dB"),
                float("attack_ms", "Attack", 1.0, 500.0, 1.0, 6.0).unit("ms").advanced(),
                float("release_ms", "Release", 1.0, 1000.0, 1.0, 60.0).unit("ms").advanced(),
                float("makeup_db", "Output gain", 0.0, 32.0, 0.5, 0.0).unit("dB"),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "limiter",
            label: "Limiter",
            category: "Dynamics",
            help: "Keeps the signal from going above the threshold.",
            summary: Summary::Fixed(&["threshold_db"]),
            params: vec![
                float("threshold_db", "Threshold", -60.0, 0.0, 0.5, -6.0).unit("dB"),
                float("release_ms", "Release", 1.0, 1000.0, 1.0, 60.0).unit("ms").advanced(),
            ],
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "plugin",
            label: "Plugin Filter",
            category: "Plugin",
            help: "An audio filter from a plugin DLL. The plugin id comes from the plugin list; settings is a JSON object.",
            summary: Summary::Fixed(&["plugin"]),
            params: plugin_params(),
            status: Status::Implemented,
        },
        Kind {
            media: a,
            id: "vst3",
            label: "VST3 Plugin",
            category: "Plugin",
            help: "A VST3 effect. Pick it from the VST3 scan list: the path and class id identify it, and the saved state is the plugin's own (opaque) settings.",
            summary: Summary::Fixed(&["name"]),
            params: vec![
                path("path", "Bundle path").non_empty().advanced(),
                text("cid", "Class id", 64)
                    .non_empty()
                    .advanced()
                    .help("32 hex digits."),
                text("name", "Name", MAX_ID_CHARS),
                text("state", "Saved state", MAX_STATE_CHARS)
                    .optional()
                    .advanced()
                    .help("The plugin's saved state, base64. Opaque: do not edit."),
            ],
            status: Status::Implemented,
        },
    ]
}

/// All kinds, video first, in menu order.
#[derive(Clone, Debug)]
pub(crate) struct Table {
    pub kinds: Vec<Kind>,
}

impl Table {
    /// The table with `planned` entries marked. Unknown `(media, id)` pairs are ignored.
    pub fn build(planned: &[(Media, &'static str, &'static str)]) -> Table {
        let mut kinds = video_kinds();
        kinds.extend(audio_kinds());
        for k in &mut kinds {
            if let Some((_, _, why)) = planned
                .iter()
                .find(|(m, id, _)| *m == k.media && *id == k.id)
            {
                k.status = Status::Planned(why);
            }
        }
        Table { kinds }
    }

    pub fn get() -> &'static Table {
        static T: OnceLock<Table> = OnceLock::new();
        T.get_or_init(|| Table::build(PLANNED))
    }

    pub fn find(&self, media: Media, id: &str) -> Option<&Kind> {
        self.kinds.iter().find(|k| k.media == media && k.id == id)
    }
}
