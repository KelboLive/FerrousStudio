//! The `ferrous.automation/1` document: its types, the documented limits and the default.
//!
//! One rule is a trigger (a time, an output edge, a scene change, a startup or a watchdog
//! incident), an action the shell performs, and a cooldown. The shell owns the clock and the
//! execution; this crate only decides *which* rules fire for one event.

use serde::Serialize;

/// The config document's schema tag.
pub(crate) const SCHEMA: &str = "ferrous.automation/1";
/// The state document's schema tag. The shell persists the `state` object `evaluate` returns.
pub(crate) const STATE_SCHEMA: &str = "ferrous.automation-state/1";

/// A config document over this size is refused.
pub(crate) const MAX_CONFIG_BYTES: usize = 256 * 1024;
/// An event over this size is refused.
pub(crate) const MAX_EVENT_BYTES: usize = 16 * 1024;
/// A state document over this size is refused.
pub(crate) const MAX_STATE_BYTES: usize = 1024 * 1024;
/// Most rules one document may hold. Later rules are ignored (with a warning) by `evaluate`.
pub(crate) const MAX_RULES: usize = 256;
/// Most validation issues reported for one document; the rest are counted by `truncated`.
pub(crate) const MAX_ISSUES: usize = 64;
/// Most warnings one evaluation returns.
pub(crate) const MAX_WARNINGS: usize = 64;

/// `every.minutes` bounds: one minute to one year.
pub(crate) const MIN_EVERY_MINUTES: u32 = 1;
pub(crate) const MAX_EVERY_MINUTES: u32 = 525_600;
/// `cooldown_secs` bounds: no cooldown to 30 days.
pub(crate) const MAX_COOLDOWN_SECS: u32 = 2_592_000;

/// Field lengths, counted in Unicode scalar values.
pub(crate) const MAX_ID_CHARS: usize = 128;
pub(crate) const MAX_NAME_CHARS: usize = 256;
/// Scene names, source ids, soundboard pads.
pub(crate) const MAX_STRING_CHARS: usize = 512;
/// A notification's text may be a sentence.
pub(crate) const MAX_TEXT_CHARS: usize = 1024;

/// An output the shell can start and stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Output {
    Recording,
    Streaming,
    Replay,
    Vcam,
}

impl Output {
    pub(crate) const ALL: [Output; 4] =
        [Self::Recording, Self::Streaming, Self::Replay, Self::Vcam];

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "recording" => Some(Self::Recording),
            "streaming" => Some(Self::Streaming),
            "replay" => Some(Self::Replay),
            "vcam" => Some(Self::Vcam),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Streaming => "streaming",
            Self::Replay => "replay",
            Self::Vcam => "vcam",
        }
    }
}

/// The incident ids `ferrous_watchdog_push_json` reports (`watchdog_kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WatchdogKind {
    LowFps,
    LowBitrate,
    Reconnecting,
    EncoderDrops,
    GpuStalls,
    RenderOverrun,
}

impl WatchdogKind {
    pub(crate) const ALL: [WatchdogKind; 6] = [
        Self::LowFps,
        Self::LowBitrate,
        Self::Reconnecting,
        Self::EncoderDrops,
        Self::GpuStalls,
        Self::RenderOverrun,
    ];

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "low_fps" => Some(Self::LowFps),
            "low_bitrate" => Some(Self::LowBitrate),
            "reconnecting" => Some(Self::Reconnecting),
            "encoder_drops" => Some(Self::EncoderDrops),
            "gpu_stalls" => Some(Self::GpuStalls),
            "render_overrun" => Some(Self::RenderOverrun),
            _ => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::LowFps => "low_fps",
            Self::LowBitrate => "low_bitrate",
            Self::Reconnecting => "reconnecting",
            Self::EncoderDrops => "encoder_drops",
            Self::GpuStalls => "gpu_stalls",
            Self::RenderOverrun => "render_overrun",
        }
    }
}

/// Which transition of an output `on_output` watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputEdge {
    Start,
    Stop,
}

impl OutputEdge {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "start" => Some(Self::Start),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }
}

/// When a rule fires.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Trigger {
    /// Every `minutes`, on tick events. The first tick starts the timer.
    Every { minutes: u32 },
    /// Once per local day, on tick events at or after `at_minutes` (local wall clock).
    Daily { at_minutes: u32 },
    /// A real transition of one output, not its level.
    OnOutput { output: Output, edge: OutputEdge },
    /// A change to a different program scene.
    OnScene { scene: String },
    /// The startup event itself. The shell sends it once per launch.
    OnStartup,
    /// The first event naming a watchdog incident kind, then a change to another kind.
    OnWatchdog { kind: WatchdogKind },
}

/// What the shell does when a rule fires. The evaluator never performs any of these.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Action {
    SwitchScene { scene: String },
    SetOutput { output: Output, active: bool },
    PlaySound { pad: String },
    SetSourceVisible { source_id: String, visible: bool },
    Notify { text: String },
    None,
}

/// One validated rule.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rule {
    pub id: String,
    /// Empty = show the id instead.
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    pub action: Action,
    pub cooldown_secs: u32,
}

impl Rule {
    /// The name the shell should show: the rule's own name, else its id.
    pub(crate) fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// The fields the top-level object may hold.
pub(crate) const ROOT_KEYS: [&str; 2] = ["schema", "rules"];
/// The fields one rule may hold.
pub(crate) const RULE_KEYS: [&str; 6] = [
    "id",
    "name",
    "enabled",
    "trigger",
    "action",
    "cooldown_secs",
];
/// The trigger type names, for messages.
pub(crate) const TRIGGER_TYPES: [&str; 6] = [
    "every",
    "daily",
    "on_output",
    "on_scene",
    "on_startup",
    "on_watchdog",
];
/// The action type names, for messages.
pub(crate) const ACTION_TYPES: [&str; 6] = [
    "switch_scene",
    "set_output",
    "play_sound",
    "set_source_visible",
    "notify",
    "none",
];

/// The `ferrous.automation/1` default document: no rules. An empty list is valid.
#[derive(Serialize)]
struct DefaultDocument {
    schema: &'static str,
    rules: Vec<serde_json::Value>,
}

pub(crate) fn default_json() -> String {
    let doc = DefaultDocument {
        schema: SCHEMA,
        rules: Vec::new(),
    };
    serde_json::to_string_pretty(&doc).unwrap_or_default()
}
