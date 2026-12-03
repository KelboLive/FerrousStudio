//! Settings presets: named snapshots of a whole `Settings` object, kept in one file beside the
//! live settings (`settings-presets.json` in the config folder).
//!
//! Rules that matter to users:
//! - The live settings file is never written here; loading a preset only returns JSON.
//! - Secrets (stream keys, passwords, PINs) are cleared before a preset is stored or exported;
//!   the shell keeps the current secrets when it applies a preset.
//! - A store that is corrupt, too large, or from another schema version is reported and left
//!   exactly as it is. Nothing is ever overwritten or deleted to "repair" it.
//! - Writes go to `settings-presets.json.tmp` and are renamed over the store.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::error::*;
use crate::redact::clear_secrets;
use crate::validate::validate_text;

pub(crate) const PRESETS_SCHEMA: &str = "ferrous.presets/1";
pub(crate) const STORE_FILE: &str = "settings-presets.json";
pub(crate) const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_PRESET_BYTES: usize = 256 * 1024;
pub(crate) const MAX_IMPORT_BYTES: u64 = 1024 * 1024;
pub(crate) const MAX_PRESETS: usize = 200;
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// One process-wide lock: two threads (or two Settings windows) never interleave a
/// read-modify-write of the store.
static LOCK: Mutex<()> = Mutex::new(());

pub type Fail = (FerrousConfigCode, String);

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Clone, Debug)]
struct Preset {
    name: String,
    created_unix_secs: u64,
    settings: Value,
}

pub fn store_path(dir: &Path) -> PathBuf {
    dir.join(STORE_FILE)
}

pub fn validate_name(name: &str) -> Result<String, Fail> {
    let n = name.trim();
    let bad = |m: &str| Err((FERROUS_CONFIG_E_INVALID, format!("preset name {m}")));
    if n.is_empty() {
        return bad("is empty");
    }
    if n.chars().count() > MAX_NAME_CHARS {
        return bad(&format!("is longer than {MAX_NAME_CHARS} characters"));
    }
    if n.chars().any(|c| c.is_control()) {
        return bad("contains control characters");
    }
    if n.contains('/') || n.contains('\\') {
        return bad("contains a path separator");
    }
    if n.contains("..") {
        return bad("contains '..'");
    }
    if n.contains(':') || n.contains('\0') {
        return bad("contains ':'");
    }
    Ok(n.to_string())
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_envelope(text: &str, what: &str) -> Result<Vec<Preset>, Fail> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        (
            FERROUS_CONFIG_E_CORRUPT,
            format!("{what} is not valid JSON: {e}"),
        )
    })?;
    let obj = v.as_object().ok_or((
        FERROUS_CONFIG_E_CORRUPT,
        format!("{what} is not a JSON object"),
    ))?;
    match obj.get("schema").and_then(Value::as_str) {
        Some(PRESETS_SCHEMA) => {}
        Some(other) if other.starts_with("ferrous.presets/") => {
            return Err((
                FERROUS_CONFIG_E_VERSION,
                format!("{what} uses {other}; this build reads {PRESETS_SCHEMA}"),
            ))
        }
        _ => {
            return Err((
                FERROUS_CONFIG_E_CORRUPT,
                format!("{what} has no {PRESETS_SCHEMA} marker"),
            ))
        }
    }
    let list = obj.get("presets").and_then(Value::as_array).ok_or((
        FERROUS_CONFIG_E_CORRUPT,
        format!("{what} has no presets list"),
    ))?;
    if list.len() > MAX_PRESETS {
        return Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            format!("{what} has more than {MAX_PRESETS} presets"),
        ));
    }
    let mut out: Vec<Preset> = Vec::new();
    for item in list {
        let name = item.get("name").and_then(Value::as_str).ok_or((
            FERROUS_CONFIG_E_CORRUPT,
            format!("{what}: a preset has no name"),
        ))?;
        let name = validate_name(name)
            .map_err(|(_, m)| (FERROUS_CONFIG_E_CORRUPT, format!("{what}: {m}")))?;
        if out.iter().any(|p| same_name(&p.name, &name)) {
            return Err((
                FERROUS_CONFIG_E_CORRUPT,
                format!("{what}: '{name}' appears twice"),
            ));
        }
        let settings = item
            .get("settings")
            .filter(|s| s.is_object())
            .cloned()
            .ok_or((
                FERROUS_CONFIG_E_CORRUPT,
                format!("{what}: '{name}' has no settings object"),
            ))?;
        out.push(Preset {
            name,
            created_unix_secs: item
                .get("created_unix_secs")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            settings,
        });
    }
    Ok(out)
}

fn envelope(presets: &[Preset]) -> Value {
    json!({
        "schema": PRESETS_SCHEMA,
        "presets": presets.iter().map(|p| json!({
            "name": p.name,
            "created_unix_secs": p.created_unix_secs,
            "settings": p.settings,
        })).collect::<Vec<_>>(),
    })
}

fn read_limited(path: &Path, limit: u64, what: &str) -> Result<Option<String>, Fail> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > limit => Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            format!("{what} is {} bytes; the limit is {limit}", m.len()),
        )),
        Ok(m) if !m.is_file() => Err((FERROUS_CONFIG_E_INVALID, format!("{what} is not a file"))),
        Ok(_) => {
            let bytes = std::fs::read(path)
                .map_err(|e| (FERROUS_CONFIG_E_IO, format!("cannot read {what}: {e}")))?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| (FERROUS_CONFIG_E_CORRUPT, format!("{what} is not UTF-8")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err((FERROUS_CONFIG_E_IO, format!("cannot read {what}: {e}"))),
    }
}

fn read_store(dir: &Path) -> Result<Vec<Preset>, Fail> {
    match read_limited(&store_path(dir), MAX_STORE_BYTES, "the presets file")? {
        None => Ok(Vec::new()),
        Some(text) => parse_envelope(&text, "the presets file"),
    }
}

fn write_store(dir: &Path, presets: &[Preset]) -> Result<(), Fail> {
    let text = serde_json::to_string_pretty(&envelope(presets))
        .map_err(|e| (FERROUS_CONFIG_E_IO, e.to_string()))?;
    if text.len() as u64 > MAX_STORE_BYTES {
        return Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            "the presets file would exceed its size limit".into(),
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| {
        (
            FERROUS_CONFIG_E_IO,
            format!("cannot create the config folder: {e}"),
        )
    })?;
    ferrous_core::paths::write_atomic(&store_path(dir), text, None).map_err(|e| {
        (
            FERROUS_CONFIG_E_IO,
            format!("cannot write the presets file: {e}"),
        )
    })
}

/// Parses and checks one settings document for storage. Secrets are cleared.
fn prepare(settings_json: &str) -> Result<Value, Fail> {
    if settings_json.len() > MAX_PRESET_BYTES {
        return Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            format!("preset settings are larger than {MAX_PRESET_BYTES} bytes"),
        ));
    }
    let report = validate_text(settings_json);
    if let Some(first) = report.errors.first() {
        return Err((
            FERROUS_CONFIG_E_INVALID,
            format!(
                "settings are not valid at '{}': {}",
                first.path, first.message
            ),
        ));
    }
    let mut v: Value = serde_json::from_str(settings_json)
        .map_err(|e| (FERROUS_CONFIG_E_INVALID, e.to_string()))?;
    if let Some(m) = v.as_object_mut() {
        m.remove("$context");
    }
    clear_secrets(&mut v);
    Ok(v)
}

// ------------------------------------------------------------------------------- operations

pub fn list(dir: &Path) -> Result<Value, Fail> {
    let _g = lock();
    let presets = read_store(dir)?;
    Ok(json!({
        "schema": PRESETS_SCHEMA,
        "path": store_path(dir).to_string_lossy(),
        "presets": presets.iter().map(|p| json!({
            "name": p.name,
            "created_unix_secs": p.created_unix_secs,
            "bytes": serde_json::to_vec(&p.settings).map(|b| b.len()).unwrap_or(0),
        })).collect::<Vec<_>>(),
    }))
}

pub fn save(dir: &Path, name: &str, settings_json: &str) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let settings = prepare(settings_json)?;
    let _g = lock();
    let mut presets = read_store(dir)?;
    if presets.iter().any(|p| same_name(&p.name, &name)) {
        return Err((
            FERROUS_CONFIG_E_EXISTS,
            format!("a preset named '{name}' already exists (names ignore case)"),
        ));
    }
    if presets.len() >= MAX_PRESETS {
        return Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            format!("at most {MAX_PRESETS} presets"),
        ));
    }
    presets.push(Preset {
        name,
        created_unix_secs: now(),
        settings,
    });
    write_store(dir, &presets)
}

pub fn load(dir: &Path, name: &str) -> Result<String, Fail> {
    let name = validate_name(name)?;
    let _g = lock();
    let presets = read_store(dir)?;
    let p = presets.iter().find(|p| same_name(&p.name, &name)).ok_or((
        FERROUS_CONFIG_E_NOT_FOUND,
        format!("no preset named '{name}'"),
    ))?;
    serde_json::to_string(&p.settings).map_err(|e| (FERROUS_CONFIG_E_IO, e.to_string()))
}

pub fn delete(dir: &Path, name: &str) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let _g = lock();
    let mut presets = read_store(dir)?;
    let before = presets.len();
    presets.retain(|p| !same_name(&p.name, &name));
    if presets.len() == before {
        return Err((
            FERROUS_CONFIG_E_NOT_FOUND,
            format!("no preset named '{name}'"),
        ));
    }
    write_store(dir, &presets)
}

/// Imports every preset in an exported file. All or nothing: one clash or bad entry imports none.
/// Returns the imported names.
pub fn import(dir: &Path, file: &Path) -> Result<Vec<String>, Fail> {
    let text = read_limited(file, MAX_IMPORT_BYTES, "the import file")?.ok_or((
        FERROUS_CONFIG_E_NOT_FOUND,
        format!("{} does not exist", file.display()),
    ))?;
    let incoming = parse_envelope(&text, "the import file").map_err(|(c, m)| {
        // A bad import file is the caller's input, not a damaged store.
        (
            if c == FERROUS_CONFIG_E_CORRUPT {
                FERROUS_CONFIG_E_INVALID
            } else {
                c
            },
            m,
        )
    })?;
    if incoming.is_empty() {
        return Err((
            FERROUS_CONFIG_E_INVALID,
            "the import file has no presets".into(),
        ));
    }
    let mut cleaned = Vec::new();
    for p in incoming {
        let settings =
            prepare(&p.settings.to_string()).map_err(|(c, m)| (c, format!("'{}': {m}", p.name)))?;
        cleaned.push(Preset {
            settings,
            created_unix_secs: if p.created_unix_secs == 0 {
                now()
            } else {
                p.created_unix_secs
            },
            ..p
        });
    }
    let _g = lock();
    let mut presets = read_store(dir)?;
    for p in &cleaned {
        if presets.iter().any(|q| same_name(&q.name, &p.name)) {
            return Err((
                FERROUS_CONFIG_E_EXISTS,
                format!(
                    "a preset named '{}' already exists; nothing was imported",
                    p.name
                ),
            ));
        }
    }
    if presets.len() + cleaned.len() > MAX_PRESETS {
        return Err((
            FERROUS_CONFIG_E_TOO_LARGE,
            format!("at most {MAX_PRESETS} presets"),
        ));
    }
    let names = cleaned.iter().map(|p| p.name.clone()).collect();
    presets.extend(cleaned);
    write_store(dir, &presets)?;
    Ok(names)
}

/// Writes one preset as a standalone file other installs can import.
pub fn export(dir: &Path, file: &Path, name: &str) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let p = {
        let _g = lock();
        let presets = read_store(dir)?;
        presets
            .into_iter()
            .find(|p| same_name(&p.name, &name))
            .ok_or((
                FERROUS_CONFIG_E_NOT_FOUND,
                format!("no preset named '{name}'"),
            ))?
    };
    if file.as_os_str().is_empty() {
        return Err((FERROUS_CONFIG_E_INVALID, "export path is empty".into()));
    }
    if file == store_path(dir) {
        return Err((
            FERROUS_CONFIG_E_INVALID,
            "cannot export over the presets store".into(),
        ));
    }
    let text = serde_json::to_string_pretty(&envelope(&[p]))
        .map_err(|e| (FERROUS_CONFIG_E_IO, e.to_string()))?;
    ferrous_core::paths::write_atomic(file, text, None).map_err(|e| {
        (
            FERROUS_CONFIG_E_IO,
            format!("cannot write {}: {e}", file.display()),
        )
    })
}
