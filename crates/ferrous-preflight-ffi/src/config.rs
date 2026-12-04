//! The run configuration: strict JSON, every field optional, ranges validated.

use std::path::PathBuf;

use serde::Deserialize;

/// Config documents over this size are refused.
pub(crate) const MAX_CONFIG_BYTES: usize = 64 * 1024;

pub(crate) const CHECK_IDS: [&str; 5] = ["ffmpeg", "encoders", "ingest", "disk", "obs_host"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVideo {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEncoder {
    bitrate_kbps: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    ffmpeg_path: Option<String>,
    record_folder: Option<String>,
    server: Option<String>,
    video: Option<RawVideo>,
    encoder: Option<RawEncoder>,
    checks: Option<Vec<String>>,
}

/// A validated configuration with defaults filled in.
#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub ffmpeg_path: String,
    pub record_folder: Option<PathBuf>,
    /// Raw ingest URL. It may carry a stream key: it is parsed, never echoed or logged.
    pub server: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// Which checks to run, in canonical order.
    pub checks: Vec<&'static str>,
}

impl Config {
    pub(crate) fn wants(&self, id: &str) -> bool {
        self.checks.contains(&id)
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ffmpeg_path: String::new(),
            record_folder: None,
            server: String::new(),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 6000,
            checks: CHECK_IDS.to_vec(),
        }
    }
}

fn range(name: &str, v: Option<u32>, lo: u32, hi: u32, default: u32) -> Result<u32, String> {
    match v {
        None => Ok(default),
        Some(n) if (lo..=hi).contains(&n) => Ok(n),
        Some(_) => Err(format!("{name} must be from {lo} to {hi}")),
    }
}

fn no_control(name: &str, s: &str, max_chars: usize) -> Result<(), String> {
    if s.chars().count() > max_chars {
        return Err(format!("{name} is longer than {max_chars} characters"));
    }
    if s.chars().any(|c| c == '\0') {
        return Err(format!("{name} contains a NUL character"));
    }
    Ok(())
}

/// Parses and validates a config document. Error text never contains the document (the `server`
/// field may hold a stream key): serde's own messages are replaced by field names.
pub(crate) fn parse(text: &str) -> Result<Config, String> {
    if text.len() > MAX_CONFIG_BYTES {
        return Err(format!("config is larger than {MAX_CONFIG_BYTES} bytes"));
    }
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| {
        format!(
            "config is not valid JSON (line {}, column {})",
            e.line(),
            e.column()
        )
    })?;
    if !value.is_object() {
        return Err("config must be a JSON object".into());
    }
    let raw: Raw = serde_json::from_value(value).map_err(|e| {
        // serde reports unknown fields and wrong types by name; it never repeats a value.
        let m = e.to_string();
        if m.contains("unknown field") {
            format!("config has an unknown key: {m}")
        } else {
            "a config field has the wrong type (strings for paths and server, whole numbers for sizes)"
                .to_string()
        }
    })?;

    let d = Config::default();
    let ffmpeg_path = raw.ffmpeg_path.unwrap_or_default();
    no_control("ffmpeg_path", &ffmpeg_path, 4096)?;
    let folder = raw.record_folder.unwrap_or_default();
    no_control("record_folder", &folder, 4096)?;
    let server = raw.server.unwrap_or_default().trim().to_string();
    no_control("server", &server, 2048)?;
    let (v, e) = (raw.video, raw.encoder);
    let width = range(
        "video.width",
        v.as_ref().and_then(|v| v.width),
        16,
        16384,
        d.width,
    )?;
    let height = range(
        "video.height",
        v.as_ref().and_then(|v| v.height),
        16,
        16384,
        d.height,
    )?;
    let fps = range("video.fps", v.as_ref().and_then(|v| v.fps), 1, 240, d.fps)?;
    let bitrate_kbps = range(
        "encoder.bitrate_kbps",
        e.as_ref().and_then(|e| e.bitrate_kbps),
        100,
        1_000_000,
        d.bitrate_kbps,
    )?;
    let checks = match raw.checks {
        None => CHECK_IDS.to_vec(),
        Some(list) => {
            if list.is_empty() {
                return Err("checks must name at least one check".into());
            }
            let mut picked = Vec::new();
            for id in &list {
                match CHECK_IDS.iter().find(|c| **c == id) {
                    Some(c) => picked.push(*c),
                    None => {
                        return Err(format!(
                            "unknown check id (expected one of {})",
                            CHECK_IDS.join(", ")
                        ))
                    }
                }
            }
            // canonical order, no duplicates
            CHECK_IDS
                .iter()
                .copied()
                .filter(|c| picked.contains(c))
                .collect()
        }
    };
    Ok(Config {
        ffmpeg_path,
        record_folder: (!folder.trim().is_empty()).then(|| PathBuf::from(folder.trim())),
        server,
        width,
        height,
        fps,
        bitrate_kbps,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_ranges() {
        let c = parse("{}").unwrap();
        assert_eq!(
            (c.width, c.height, c.fps, c.bitrate_kbps),
            (1920, 1080, 60, 6000)
        );
        assert_eq!(c.checks, CHECK_IDS);
        assert!(c.record_folder.is_none() && c.server.is_empty());
        for bad in [
            r#"{"video":{"fps":0}}"#,
            r#"{"video":{"fps":241}}"#,
            r#"{"video":{"width":8}}"#,
            r#"{"video":{"height":20000}}"#,
            r#"{"encoder":{"bitrate_kbps":50}}"#,
            r#"{"encoder":{"bitrate_kbps":2000000}}"#,
            r#"{"video":{"fps":-1}}"#,
            r#"{"video":{"fps":"60"}}"#,
            r#"{"video":{"extra":1}}"#,
            r#"{"nope":1}"#,
            r#"{"ffmpeg_path":5}"#,
            r#"{"checks":[]}"#,
            r#"{"checks":["disk","nope"]}"#,
            "[1]",
            "null",
            "{",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn subset_is_canonical_and_deduplicated() {
        let c = parse(r#"{"checks":["disk","ffmpeg","disk"]}"#).unwrap();
        assert_eq!(c.checks, ["ffmpeg", "disk"]);
    }

    #[test]
    fn errors_never_repeat_the_server_value() {
        let secret = "rtmp://live.example/app/live_SECRETKEY_123";
        for doc in [
            format!(r#"{{"server":"{secret}","video":{{"fps":0}}}}"#),
            format!(r#"{{"server":"{secret}","bogus":1}}"#),
            format!(r#"{{"server":["{secret}"]}}"#),
            format!(r#"{{"server":"{secret}""#),
        ] {
            let e = parse(&doc).unwrap_err();
            assert!(
                !e.contains("SECRETKEY") && !e.contains("live.example"),
                "{e}"
            );
        }
    }
}
