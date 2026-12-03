//! The operations behind the ABI, in plain Rust (no raw pointers) so tests can call them directly.

use std::io::Read;
use std::path::Path;

use ferrous_core::import_obs;
use ferrous_core::{SceneCollection, Settings};
use serde_json::{json, Value};

use crate::error::*;
use crate::report;

/// Largest scene collection (file or text) that is imported.
pub(crate) const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;
/// Largest profile file (`basic.ini`, `service.json`, `streamEncoder.json`) that is read.
pub(crate) const MAX_PROFILE_FILE_BYTES: u64 = 1024 * 1024;
/// Largest settings document accepted as the base for a profile.
pub(crate) const MAX_SETTINGS_BYTES: usize = 4 * 1024 * 1024;

pub(crate) type Fail = (FerrousObsimportCode, String);

fn err<T>(code: FerrousObsimportCode, msg: impl Into<String>) -> Result<T, Fail> {
    Err((code, msg.into()))
}

fn io_fail(path: &Path, e: &std::io::Error) -> Fail {
    let code = if e.kind() == std::io::ErrorKind::NotFound {
        FERROUS_OBSIMPORT_E_NOT_FOUND
    } else {
        FERROUS_OBSIMPORT_E_IO
    };
    (code, format!("cannot read {}: {e}", path.display()))
}

/// Reads a UTF-8 text file of at most `limit` bytes.
pub(crate) fn read_text(path: &Path, limit: u64) -> Result<String, Fail> {
    let meta = std::fs::metadata(path).map_err(|e| io_fail(path, &e))?;
    if !meta.is_file() {
        return err(
            FERROUS_OBSIMPORT_E_INVALID,
            format!("{} is not a file", path.display()),
        );
    }
    if meta.len() > limit {
        return err(
            FERROUS_OBSIMPORT_E_TOO_LARGE,
            format!(
                "{} is {} bytes; the limit is {limit}",
                path.display(),
                meta.len()
            ),
        );
    }
    let f = std::fs::File::open(path).map_err(|e| io_fail(path, &e))?;
    // The file may grow between the check and the read: never read past the bound.
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_fail(path, &e))?;
    if bytes.len() as u64 > limit {
        return err(
            FERROUS_OBSIMPORT_E_TOO_LARGE,
            format!("{} is over the {limit} byte limit", path.display()),
        );
    }
    String::from_utf8(bytes).map_err(|_| {
        (
            FERROUS_OBSIMPORT_E_FORMAT,
            format!("{} is not UTF-8 text", path.display()),
        )
    })
}

/// What `ferrous_engine_set_collection` requires (mirrors `ferrous-ffi`'s `validate_collection`).
pub(crate) fn validate_collection(c: &SceneCollection) -> Result<(), String> {
    if c.scenes.is_empty() {
        return Err("a collection must contain at least one scene".into());
    }
    let mut seen = std::collections::HashSet::new();
    for (i, scene) in c.scenes.iter().enumerate() {
        for item in &scene.items {
            if item.id == 0 {
                return Err(format!(
                    "scene {i} contains a source with the reserved id 0"
                ));
            }
            if !seen.insert(item.id) {
                return Err(format!("duplicate source id {} (scene {i})", item.id));
            }
        }
    }
    Ok(())
}

pub(crate) fn import_text(text: &str) -> Result<Value, Fail> {
    if text.len() as u64 > MAX_IMPORT_BYTES {
        return err(
            FERROUS_OBSIMPORT_E_TOO_LARGE,
            format!("the scene collection is over the {MAX_IMPORT_BYTES} byte limit"),
        );
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return err(FERROUS_OBSIMPORT_E_INVALID, "the scene collection is empty");
    }
    let root: Value = serde_json::from_str(text).map_err(|e| {
        (
            FERROUS_OBSIMPORT_E_FORMAT,
            format!("not an OBS scene collection: the file is not valid JSON ({e})"),
        )
    })?;
    if !root.is_object() {
        return err(
            FERROUS_OBSIMPORT_E_FORMAT,
            "not an OBS scene collection: expected a JSON object at the top level",
        );
    }
    let (collection, rep) = import_obs::import_json(text)
        .map_err(|e| (FERROUS_OBSIMPORT_E_FORMAT, format!("{e:#}")))?;
    validate_collection(&collection).map_err(|m| (FERROUS_OBSIMPORT_E_FORMAT, m))?;
    let report = report::build(&root, &collection, &rep);
    let collection = serde_json::to_value(&collection).map_err(|e| {
        (
            FERROUS_OBSIMPORT_E_IO,
            format!("cannot serialise the collection: {e}"),
        )
    })?;
    Ok(json!({ "schema": report::SCHEMA, "collection": collection, "report": report }))
}

pub(crate) fn import_path(path: &Path) -> Result<Value, Fail> {
    let text = read_text(path, MAX_IMPORT_BYTES)?;
    import_text(&text)
}

fn install_json(i: &import_obs::ObsInstall) -> Value {
    let entry = |(name, path): &(String, std::path::PathBuf)| json!({ "name": name, "path": path.to_string_lossy() });
    json!({
        "root": i.root.to_string_lossy(),
        "profiles": i.profiles.iter().map(entry).collect::<Vec<_>>(),
        "scenes": i.collections.iter().map(entry).collect::<Vec<_>>(),
    })
}

fn found(install: Option<import_obs::ObsInstall>) -> Value {
    match install {
        Some(i) => json!({ "found": true, "install": install_json(&i) }),
        None => json!({ "found": false, "install": Value::Null }),
    }
}

/// OBS's data folder as the platform reports it. No OBS is a normal answer, not an error.
pub(crate) fn detect() -> Value {
    found(import_obs::detect())
}

/// An explicit OBS data folder (the one that holds `basic`). A missing folder is `found: false`.
pub(crate) fn scan(root: &Path) -> Value {
    found(import_obs::scan(root))
}

/// Applies an OBS profile folder onto `settings` and returns the result document.
pub(crate) fn apply_profile(dir: &Path, mut settings: Settings) -> Result<Value, Fail> {
    let meta = std::fs::metadata(dir).map_err(|e| io_fail(dir, &e))?;
    if !meta.is_dir() {
        return err(
            FERROUS_OBSIMPORT_E_INVALID,
            format!("{} is not a folder", dir.display()),
        );
    }
    let ini = dir.join("basic.ini");
    if !ini.is_file() {
        return err(
            FERROUS_OBSIMPORT_E_FORMAT,
            format!(
                "{} is not an OBS profile folder (basic.ini is missing)",
                dir.display()
            ),
        );
    }
    // The importer reads these whole; bound them first.
    for name in ["basic.ini", "service.json", "streamEncoder.json"] {
        if let Ok(m) = std::fs::metadata(dir.join(name)) {
            if m.len() > MAX_PROFILE_FILE_BYTES {
                return err(
                    FERROUS_OBSIMPORT_E_TOO_LARGE,
                    format!(
                        "{name} is {} bytes; the limit is {MAX_PROFILE_FILE_BYTES}",
                        m.len()
                    ),
                );
            }
        }
    }
    let server_before = settings.stream.server.clone();
    let notes = import_obs::apply_profile(dir, &mut settings).map_err(|e| {
        (
            FERROUS_OBSIMPORT_E_IO,
            format!("cannot read the profile: {e:#}"),
        )
    })?;

    let mut applied: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for n in notes {
        // The importer's closing caveat about the encoder and the stream key is a warning.
        if n.starts_with("Encoder choice") {
            warnings.push(n);
        } else {
            applied.push(n);
        }
    }
    // The server value itself is never echoed: a custom OBS server field may hold more than a host.
    if settings.stream.server != server_before {
        applied.push("Streaming server".into());
    }
    let has = |p: &str| applied.iter().any(|a| a.starts_with(p));
    for (prefix, what, left) in [
        (
            "Canvas size",
            "canvas and output size",
            "the canvas and output size",
        ),
        ("Frame rate", "a frame rate", "the frame rate"),
        (
            "Stream video bitrate",
            "a video bitrate",
            "the stream video bitrate",
        ),
        ("Audio bitrate", "an audio bitrate", "the audio bitrate"),
        (
            "Recordings folder",
            "a recording folder",
            "the recording folder",
        ),
        (
            "Streaming service",
            "a streaming service",
            "the streaming service",
        ),
        (
            "Streaming server",
            "a streaming server",
            "the streaming server",
        ),
    ] {
        if !has(prefix) {
            warnings.push(format!(
                "The OBS profile has no {what}; {left} is left unchanged."
            ));
        }
    }
    let settings = serde_json::to_value(&settings).map_err(|e| {
        (
            FERROUS_OBSIMPORT_E_IO,
            format!("cannot serialise the settings: {e}"),
        )
    })?;
    Ok(json!({ "settings": settings, "applied": applied, "warnings": warnings }))
}

/// `base_json` is a whole settings document (or `None` for the defaults).
pub(crate) fn apply_profile_onto(dir: &Path, base_json: Option<&str>) -> Result<Value, Fail> {
    let base = match base_json {
        None => Settings::default(),
        Some(t) => {
            if t.len() > MAX_SETTINGS_BYTES {
                return err(
                    FERROUS_OBSIMPORT_E_TOO_LARGE,
                    "the settings document is over 4 MiB",
                );
            }
            let v: Value = serde_json::from_str(t).map_err(|e| {
                (
                    FERROUS_OBSIMPORT_E_INVALID,
                    format!("settings are not valid JSON: {e}"),
                )
            })?;
            if !v.is_object() {
                return err(
                    FERROUS_OBSIMPORT_E_INVALID,
                    "settings must be a JSON object",
                );
            }
            serde_json::from_value::<Settings>(v).map_err(|e| {
                (
                    FERROUS_OBSIMPORT_E_INVALID,
                    format!("settings do not match the Settings model: {e}"),
                )
            })?
        }
    };
    apply_profile(dir, base)
}
