//! The request: strict JSON, every field optional, bounds validated. Error text names fields and
//! never repeats values, because `settings_json` and `notes` can hold a stream key.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

/// Config documents over this size are refused (the settings document may be inline).
pub(crate) const MAX_CONFIG_BYTES: usize = 5 * 1024 * 1024;
/// A settings document over this size is refused.
pub(crate) const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const DEFAULT_LOG_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const MIN_LOG_BYTES: u64 = 1024;
/// Largest `max_log_bytes` (per log).
pub(crate) const MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_NOTES_BYTES: usize = 16 * 1024;
pub(crate) const MAX_APP_STATE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_EXTRA_LOGS: usize = 4;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    output_dir: Option<String>,
    settings_path: Option<String>,
    settings_json: Option<Value>,
    log_path: Option<String>,
    extra_log_paths: Option<Vec<String>>,
    gpu: Option<String>,
    notes: Option<String>,
    versions: Option<BTreeMap<String, String>>,
    engine_running: Option<bool>,
    app_state: Option<Value>,
    env_allow: Option<Vec<String>>,
    max_log_bytes: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) enum SettingsSource {
    None,
    Path(PathBuf),
    /// Already-parsed settings (from an inline object or JSON text).
    Inline(Value),
}

#[derive(Debug, Clone)]
pub(crate) struct Config {
    pub output_dir: Option<PathBuf>,
    pub settings: SettingsSource,
    pub log_path: Option<PathBuf>,
    pub extra_logs: Vec<PathBuf>,
    pub gpu: Option<String>,
    pub notes: Option<String>,
    pub versions: BTreeMap<String, String>,
    pub engine_running: Option<bool>,
    pub app_state: Option<Value>,
    pub env_allow: Vec<String>,
    pub max_log_bytes: u64,
}

fn path_field(name: &str, v: Option<String>) -> Result<Option<PathBuf>, String> {
    match v {
        None => Ok(None),
        Some(s) if s.trim().is_empty() => Err(format!("{name} must not be empty")),
        Some(s) if s.contains('\0') || s.chars().count() > 4096 => {
            Err(format!("{name} is too long or has a NUL character"))
        }
        Some(s) => Ok(Some(PathBuf::from(s.trim()))),
    }
}

fn plain_text(name: &str, s: &str, max_chars: usize) -> Result<(), String> {
    if s.chars().count() > max_chars {
        return Err(format!("{name} is longer than {max_chars} characters"));
    }
    if s.chars().any(char::is_control) {
        return Err(format!("{name} has control characters"));
    }
    Ok(())
}

pub(crate) fn valid_env_name(n: &str) -> bool {
    n.len() > "FERROUS_".len()
        && n.len() <= 64
        && n.starts_with("FERROUS_")
        && n.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub(crate) fn parse(text: &str) -> Result<Config, String> {
    if text.len() > MAX_CONFIG_BYTES {
        return Err(format!("config is larger than {MAX_CONFIG_BYTES} bytes"));
    }
    let value: Value = serde_json::from_str(text).map_err(|e| {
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
        let m = e.to_string();
        if m.contains("unknown field") {
            format!("config has an unknown key: {m}")
        } else {
            "a config field has the wrong type (strings for text and paths, a number for max_log_bytes, true or false for engine_running, an object for versions and app_state)".to_string()
        }
    })?;

    let settings = match (raw.settings_path, raw.settings_json) {
        (Some(_), Some(_)) => return Err("give settings_path or settings_json, not both".into()),
        (Some(p), None) => SettingsSource::Path(
            path_field("settings_path", Some(p))?.ok_or("settings_path must not be empty")?,
        ),
        (None, Some(Value::Object(o))) => SettingsSource::Inline(Value::Object(o)),
        (None, Some(Value::String(s))) => {
            if s.len() as u64 > MAX_SETTINGS_BYTES {
                return Err("settings_json is larger than 4 MiB".into());
            }
            match serde_json::from_str::<Value>(&s) {
                Ok(v @ Value::Object(_)) => SettingsSource::Inline(v),
                Ok(_) => return Err("settings_json must hold a JSON object".into()),
                Err(_) => return Err("settings_json is not valid JSON".into()),
            }
        }
        (None, Some(_)) => {
            return Err("settings_json must be a JSON object or a string of JSON".into())
        }
        (None, None) => SettingsSource::None,
    };
    if let SettingsSource::Inline(v) = &settings {
        if v.to_string().len() as u64 > MAX_SETTINGS_BYTES {
            return Err("settings_json is larger than 4 MiB".into());
        }
    }
    let extra = raw.extra_log_paths.unwrap_or_default();
    if extra.len() > MAX_EXTRA_LOGS {
        return Err(format!(
            "extra_log_paths has more than {MAX_EXTRA_LOGS} entries"
        ));
    }
    let mut extra_logs = Vec::new();
    for p in extra {
        extra_logs.extend(path_field("extra_log_paths", Some(p))?);
    }
    if let Some(g) = &raw.gpu {
        plain_text("gpu", g, 256)?;
    }
    if let Some(n) = &raw.notes {
        if n.len() > MAX_NOTES_BYTES {
            return Err(format!("notes is longer than {MAX_NOTES_BYTES} bytes"));
        }
        if n.contains('\0') {
            return Err("notes has a NUL character".into());
        }
    }
    let versions = raw.versions.unwrap_or_default();
    if versions.len() > 32 {
        return Err("versions has more than 32 entries".into());
    }
    for (k, v) in &versions {
        if k.is_empty()
            || k.len() > 64
            || !k
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
        {
            return Err("a versions name must be 1 to 64 letters, digits, _ . or -".into());
        }
        plain_text("a versions value", v, 128)?;
    }
    if let Some(a) = &raw.app_state {
        if !a.is_object() {
            return Err("app_state must be a JSON object".into());
        }
        if a.to_string().len() > MAX_APP_STATE_BYTES {
            return Err("app_state is larger than 256 KiB".into());
        }
    }
    let env_allow = raw.env_allow.unwrap_or_default();
    if env_allow.len() > 16 || !env_allow.iter().all(|n| valid_env_name(n)) {
        return Err(
            "env_allow takes up to 16 names of the form FERROUS_NAME (capitals, digits, _)".into(),
        );
    }
    let max_log_bytes = match raw.max_log_bytes {
        None => DEFAULT_LOG_BYTES,
        Some(n) if (MIN_LOG_BYTES..=MAX_LOG_BYTES).contains(&n) => n,
        Some(_) => {
            return Err(format!(
                "max_log_bytes must be from {MIN_LOG_BYTES} to {MAX_LOG_BYTES}"
            ))
        }
    };
    Ok(Config {
        output_dir: path_field("output_dir", raw.output_dir)?,
        settings,
        log_path: path_field("log_path", raw.log_path)?,
        extra_logs,
        gpu: raw.gpu,
        notes: raw.notes,
        versions,
        engine_running: raw.engine_running,
        app_state: raw.app_state,
        env_allow,
        max_log_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_bounds() {
        let c = parse("{}").unwrap();
        assert_eq!(c.max_log_bytes, 2_097_152);
        assert!(matches!(c.settings, SettingsSource::None));
        for bad in [
            r#"{"max_log_bytes":1023}"#,
            r#"{"max_log_bytes":4194305}"#,
            r#"{"max_log_bytes":-1}"#,
            r#"{"settings_path":"a","settings_json":{}}"#,
            r#"{"settings_json":5}"#,
            r#"{"settings_json":"[1]"}"#,
            r#"{"settings_json":"nope"}"#,
            r#"{"output_dir":""}"#,
            r#"{"log_path":"  "}"#,
            r#"{"gpu":"a\nb"}"#,
            r#"{"versions":{"a b":"1"}}"#,
            r#"{"versions":{"app":"1\u0000"}}"#,
            r#"{"app_state":[1]}"#,
            r#"{"env_allow":["PATH"]}"#,
            r#"{"env_allow":["FERROUS_"]}"#,
            r#"{"env_allow":["ferrous_x"]}"#,
            r#"{"extra_log_paths":["a","b","c","d","e"]}"#,
            r#"{"bogus":1}"#,
            "[1]",
            "{",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(r#"{"settings_json":"{\"a\":1}"}"#).is_ok());
        assert!(parse(r#"{"settings_json":{"a":1},"env_allow":["FERROUS_X1"]}"#).is_ok());
    }

    #[test]
    fn errors_never_repeat_values() {
        let key = "live_SECRETKEY_0123456789";
        for doc in [
            format!(r#"{{"settings_json":{{"stream":{{"key":"{key}"}}}},"max_log_bytes":1}}"#),
            format!(r#"{{"notes":"{key}","bogus":1}}"#),
            format!(r#"{{"notes":["{key}"]}}"#),
            format!(r#"{{"settings_json":"{key}"}}"#),
            format!(r#"{{"notes":"{key}""#),
        ] {
            let e = parse(&doc).unwrap_err();
            assert!(!e.contains("SECRETKEY"), "{e}");
        }
    }
}
