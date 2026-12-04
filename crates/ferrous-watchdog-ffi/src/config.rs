//! The `ferrous.watchdog/1` configuration and its documented limits.
//!
//! The document is the same one the Qt Stats/Performance dock edits and the one the tests feed the
//! ABI, so every threshold has one name and one range. Unknown keys are errors: a typo must not
//! silently keep a threshold the user believes they changed.

use serde::Serialize;

/// The config document's schema tag.
pub(crate) const SCHEMA: &str = "ferrous.watchdog/1";

/// A config document over this size is refused.
pub(crate) const MAX_CONFIG_BYTES: usize = 64 * 1024;
/// A sample over this size is refused.
pub(crate) const MAX_SAMPLE_BYTES: usize = 16 * 1024;
/// Most validation issues reported for one document (the rest are counted by `truncated`).
pub(crate) const MAX_ISSUES: usize = 64;

/// Bounds for a bad/good ratio (fps, bitrate). A ratio of 1.0 means "at the target".
pub(crate) const RATIO_MIN: f64 = 0.05;
pub(crate) const RATIO_MAX: f64 = 1.0;
/// Bounds for the render-overrun ratio (`render_ms / frame_budget_ms`). 1.0 is exactly on budget.
pub(crate) const OVERRUN_MIN: f64 = 0.1;
pub(crate) const OVERRUN_MAX: f64 = 100.0;
/// Bounds for the consecutive-sample counters. The shell pushes one sample per second, so these are
/// also seconds; push at most one sample per second to keep them that way.
pub(crate) const SECONDS_MIN: u32 = 1;
pub(crate) const BAD_SECONDS_MAX: u32 = 60;
pub(crate) const GOOD_SECONDS_MAX: u32 = 600;
/// Bounds for a per-minute rate and a stall allowance.
pub(crate) const COUNTER_MAX: u32 = 1_000_000;

/// A level rule: a ratio below `min_ratio` is bad, and the incident needs `bad_seconds` consecutive
/// bad samples to start and `good_seconds` good ones to resolve.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RatioRule {
    pub min_ratio: f64,
    pub bad_seconds: u32,
    pub good_seconds: u32,
}

/// The reconnect rule needs the same hysteresis but no ratio.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hysteresis {
    pub bad_seconds: u32,
    pub good_seconds: u32,
}

/// Encoder drops are a rate, not a level.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DropsRule {
    pub per_minute: u32,
}

/// A GPU stall is a delta per sample; `max` is how many are tolerated.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StallsRule {
    pub max: u32,
}

/// The compositor-overrun rule: `render_ms / frame_budget_ms` above `ratio` is bad.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverrunRule {
    pub ratio: f64,
    pub bad_seconds: u32,
    pub good_seconds: u32,
}

/// A validated configuration with every default filled in.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Config {
    pub schema: String,
    pub fps: RatioRule,
    pub bitrate: RatioRule,
    pub reconnect: Hysteresis,
    pub encoder_drops: DropsRule,
    pub gpu_stalls: StallsRule,
    pub render_overrun: OverrunRule,
    pub advice: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            fps: RatioRule {
                min_ratio: 0.9,
                bad_seconds: 3,
                good_seconds: 5,
            },
            bitrate: RatioRule {
                min_ratio: 0.6,
                bad_seconds: 3,
                good_seconds: 5,
            },
            reconnect: Hysteresis {
                bad_seconds: 1,
                good_seconds: 5,
            },
            encoder_drops: DropsRule { per_minute: 5 },
            gpu_stalls: StallsRule { max: 0 },
            render_overrun: OverrunRule {
                ratio: 1.0,
                bad_seconds: 2,
                good_seconds: 5,
            },
            advice: true,
        }
    }
}

/// The `ferrous.watchdog/1` default document, pretty printed so the shell can seed an editor.
pub(crate) fn default_json() -> String {
    serde_json::to_string_pretty(&Config::default()).unwrap_or_default()
}

/// The fields the top-level object may hold.
pub(crate) const ROOT_KEYS: [&str; 8] = [
    "schema",
    "fps",
    "bitrate",
    "reconnect",
    "encoder_drops",
    "gpu_stalls",
    "render_overrun",
    "advice",
];
