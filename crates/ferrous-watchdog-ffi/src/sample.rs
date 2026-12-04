//! One stats sample, as the shell builds it from `ferrous_engine_stats_json` and the output
//! snapshot. Strict: an unknown key or a wrong type is refused, so a watchdog reading a field the
//! shell renamed fails loudly instead of silently ignoring it.
//!
//! `now_ms` is the shell's clock. This crate never reads a clock itself, so a replayed series gives
//! exactly the same incidents.

use serde_json::{Map, Value};

use crate::config::MAX_SAMPLE_BYTES;

/// What the output is doing, from `ferrous_outputs_get_json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputState {
    Idle,
    Starting,
    Running,
    Stopping,
}

impl OutputState {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "idle" => Some(Self::Idle),
            "starting" => Some(Self::Starting),
            "running" => Some(Self::Running),
            "stopping" => Some(Self::Stopping),
            _ => None,
        }
    }

    /// Only a running output is evaluated; idle/stopping resolve everything, starting is a warm-up.
    pub(crate) fn is_running(self) -> bool {
        self == Self::Running
    }

    pub(crate) fn is_off(self) -> bool {
        matches!(self, Self::Idle | Self::Stopping)
    }
}

/// A validated sample. A field that is absent (or JSON `null`) is not evaluated: it neither
/// advances nor resets a bad/good streak.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sample {
    pub now_ms: u64,
    pub output: OutputState,
    pub fps: Option<f64>,
    pub target_fps: Option<f64>,
    pub bitrate_kbps: Option<f64>,
    pub configured_kbps: Option<f64>,
    pub reconnecting: Option<bool>,
    pub encoder_drops: Option<u64>,
    pub gpu_stalls: Option<u64>,
    pub render_ms: Option<f64>,
    pub frame_budget_ms: Option<f64>,
}

const KNOWN: [&str; 11] = [
    "now_ms",
    "output",
    "fps",
    "target_fps",
    "bitrate_kbps",
    "configured_kbps",
    "reconnecting",
    "encoder_drops",
    "gpu_stalls",
    "render_ms",
    "frame_budget_ms",
];

fn number(m: &Map<String, Value>, key: &str) -> Result<Option<f64>, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() && n >= 0.0 => Ok(Some(n)),
            _ => Err(format!("{key} must be a non-negative finite number")),
        },
    }
}

fn count(m: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match m.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a non-negative whole number")),
    }
}

/// Parses one sample. Errors name the field; the caller turns them into `E_MALFORMED`.
pub(crate) fn parse(text: &str) -> Result<Sample, String> {
    if text.len() > MAX_SAMPLE_BYTES {
        return Err(format!("sample is larger than {MAX_SAMPLE_BYTES} bytes"));
    }
    let doc: Value = serde_json::from_str(text).map_err(|e| {
        format!(
            "sample is not valid JSON (line {}, column {})",
            e.line(),
            e.column()
        )
    })?;
    let Some(m) = doc.as_object() else {
        return Err("sample must be a JSON object".into());
    };
    for key in m.keys() {
        if !KNOWN.contains(&key.as_str()) {
            return Err(format!("unknown sample field \"{key}\""));
        }
    }
    let now_ms = m
        .get("now_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| "now_ms is required and must be a non-negative whole number".to_string())?;
    let output = m
        .get("output")
        .and_then(Value::as_str)
        .and_then(OutputState::parse)
        .ok_or_else(|| {
            "output is required and must be idle, starting, running or stopping".to_string()
        })?;
    let reconnecting = match m.get("reconnecting") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("reconnecting must be true or false".into()),
    };
    Ok(Sample {
        now_ms,
        output,
        fps: number(m, "fps")?,
        target_fps: number(m, "target_fps")?,
        bitrate_kbps: number(m, "bitrate_kbps")?,
        configured_kbps: number(m, "configured_kbps")?,
        reconnecting,
        encoder_drops: count(m, "encoder_drops")?,
        gpu_stalls: count(m, "gpu_stalls")?,
        render_ms: number(m, "render_ms")?,
        frame_budget_ms: number(m, "frame_budget_ms")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_sample() {
        let s = parse(r#"{"now_ms":10,"output":"running"}"#).unwrap();
        assert_eq!(s.now_ms, 10);
        assert!(s.fps.is_none());
    }

    #[test]
    fn full_sample() {
        let s = parse(
            r#"{"now_ms":1,"output":"running","fps":59.5,"target_fps":60,"bitrate_kbps":5900,
                "configured_kbps":6000,"reconnecting":false,"encoder_drops":3,"gpu_stalls":0,
                "render_ms":12.5,"frame_budget_ms":16.667}"#,
        )
        .unwrap();
        assert_eq!(s.fps, Some(59.5));
        assert_eq!(s.encoder_drops, Some(3));
        assert_eq!(s.render_ms, Some(12.5));
    }

    #[test]
    fn bad_fields_are_named() {
        for (doc, field) in [
            (r#"{"now_ms":1}"#, "output"),
            (r#"{"output":"running"}"#, "now_ms"),
            (r#"{"now_ms":-1,"output":"running"}"#, "now_ms"),
            (r#"{"now_ms":1,"output":"paused"}"#, "output"),
            (r#"{"now_ms":1,"output":"running","fps":"60"}"#, "fps"),
            (r#"{"now_ms":1,"output":"running","fps":-1}"#, "fps"),
            (
                r#"{"now_ms":1,"output":"running","encoder_drops":-2}"#,
                "encoder_drops",
            ),
            (
                r#"{"now_ms":1,"output":"running","reconnecting":1}"#,
                "reconnecting",
            ),
            (r#"{"now_ms":1,"output":"running","bogus":1}"#, "bogus"),
        ] {
            let e = parse(doc).unwrap_err();
            assert!(e.contains(field), "{doc}: {e}");
        }
    }
}
