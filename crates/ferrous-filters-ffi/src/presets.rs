//! Filter-chain presets: named chains kept in one file, `filter-presets.json`, in the config
//! folder. It is a separate file from the settings presets (`settings-presets.json`), so neither
//! feature can damage the other.
//!
//! Rules that matter to users:
//! - A preset is a whole chain for one media kind (`"video"` or `"audio"`); names are unique across
//!   the store, ignoring case.
//! - A store that is corrupt, too large, or from another schema version is reported and left exactly
//!   as it is. Nothing is overwritten or deleted to "repair" it.
//! - Writes go to `filter-presets.json.tmp` and are renamed over the store (`write_atomic`).
//! - At most 200 presets, each chain at most 256 KiB, the store at most 16 MiB.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::chain::{parse_chain, typed_check, Fail};
use crate::error::*;
use crate::table::{Media, Table};
use crate::validate::validate_chain;

pub(crate) const PRESETS_SCHEMA: &str = "ferrous.filter-presets/1";
pub(crate) const STORE_FILE: &str = "filter-presets.json";
pub(crate) const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const MAX_PRESET_BYTES: usize = 256 * 1024;
pub(crate) const MAX_IMPORT_BYTES: u64 = 1024 * 1024;
pub(crate) const MAX_PRESETS: usize = 200;
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// One process-wide lock: two threads never interleave a read-modify-write of the store.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Clone, Debug)]
struct Preset {
    name: String,
    media: Media,
    created_unix_secs: u64,
    filters: Vec<Value>,
}

pub(crate) fn store_path(dir: &Path) -> PathBuf {
    dir.join(STORE_FILE)
}

pub(crate) fn validate_name(name: &str) -> Result<String, Fail> {
    let n = name.trim();
    let bad = |m: &str| Err((FERROUS_FILTERS_E_INVALID, format!("preset name {m}")));
    if n.is_empty() {
        return bad("is empty");
    }
    if n.chars().count() > MAX_NAME_CHARS {
        return bad(&format!("is longer than {MAX_NAME_CHARS} characters"));
    }
    if n.chars().any(char::is_control) {
        return bad("contains control characters");
    }
    if n.contains('/') || n.contains('\\') {
        return bad("contains a path separator");
    }
    if n.contains("..") {
        return bad("contains '..'");
    }
    if n.contains(':') {
        return bad("contains ':'");
    }
    // Windows device names, so a name can never be mistaken for a file one day.
    let stem = n.split('.').next().unwrap_or(n).to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()))
    {
        return bad("is a reserved device name");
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

/// Checks a chain for storage: structurally valid (incomplete filters are fine in a preset) and
/// small enough.
fn prepare(table: &Table, media: Media, chain: Vec<Value>) -> Result<Vec<Value>, Fail> {
    let value = Value::Array(chain);
    let size = value.to_string().len();
    if size > MAX_PRESET_BYTES {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("a preset's chain is larger than {MAX_PRESET_BYTES} bytes"),
        ));
    }
    let report = validate_chain(table, media, &value);
    if let Some(e) = report.errors.iter().find(|e| !e.is_incomplete()) {
        return Err((
            FERROUS_FILTERS_E_INVALID,
            format!("the chain is not valid at '{}': {}", e.path, e.message),
        ));
    }
    typed_check(media, &value).map_err(|e| (FERROUS_FILTERS_E_INVALID, format!("{e:#}")))?;
    match value {
        Value::Array(a) => Ok(a),
        _ => unreachable!("built from a Vec"),
    }
}

fn parse_envelope(table: &Table, text: &str, what: &str) -> Result<Vec<Preset>, Fail> {
    let corrupt = |m: String| Err((FERROUS_FILTERS_E_CORRUPT, m));
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => return corrupt(format!("{what} is not valid JSON: {e}")),
    };
    let Some(obj) = v.as_object() else {
        return corrupt(format!("{what} is not a JSON object"));
    };
    match obj.get("schema").and_then(Value::as_str) {
        Some(PRESETS_SCHEMA) => {}
        Some(other) if other.starts_with("ferrous.filter-presets/") => {
            return Err((
                FERROUS_FILTERS_E_VERSION,
                format!("{what} uses {other}; this build reads {PRESETS_SCHEMA}"),
            ))
        }
        _ => return corrupt(format!("{what} has no {PRESETS_SCHEMA} marker")),
    }
    let Some(list) = obj.get("presets").and_then(Value::as_array) else {
        return corrupt(format!("{what} has no presets list"));
    };
    if list.len() > MAX_PRESETS {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("{what} has more than {MAX_PRESETS} presets"),
        ));
    }
    let mut out: Vec<Preset> = Vec::new();
    for item in list {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return corrupt(format!("{what}: a preset has no name"));
        };
        let name = validate_name(name)
            .map_err(|(_, m)| (FERROUS_FILTERS_E_CORRUPT, format!("{what}: {m}")))?;
        if out.iter().any(|p| same_name(&p.name, &name)) {
            return corrupt(format!("{what}: '{name}' appears twice"));
        }
        let Some(media) = item
            .get("kind")
            .and_then(Value::as_str)
            .and_then(Media::parse)
        else {
            return corrupt(format!("{what}: '{name}' has no kind (video or audio)"));
        };
        let Some(filters) = item.get("filters").and_then(Value::as_array) else {
            return corrupt(format!("{what}: '{name}' has no filters list"));
        };
        let filters = prepare(table, media, filters.clone())
            .map_err(|(_, m)| (FERROUS_FILTERS_E_CORRUPT, format!("{what}: '{name}': {m}")))?;
        out.push(Preset {
            name,
            media,
            created_unix_secs: item
                .get("created_unix_secs")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            filters,
        });
    }
    Ok(out)
}

fn envelope(presets: &[Preset]) -> Value {
    json!({
        "schema": PRESETS_SCHEMA,
        "presets": presets.iter().map(|p| json!({
            "name": p.name,
            "kind": p.media.name(),
            "created_unix_secs": p.created_unix_secs,
            "filters": p.filters,
        })).collect::<Vec<_>>(),
    })
}

fn read_limited(path: &Path, limit: u64, what: &str) -> Result<Option<String>, Fail> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > limit => Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("{what} is {} bytes; the limit is {limit}", m.len()),
        )),
        Ok(m) if !m.is_file() => Err((FERROUS_FILTERS_E_INVALID, format!("{what} is not a file"))),
        Ok(_) => {
            let bytes = std::fs::read(path)
                .map_err(|e| (FERROUS_FILTERS_E_IO, format!("cannot read {what}: {e}")))?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| (FERROUS_FILTERS_E_CORRUPT, format!("{what} is not UTF-8")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err((FERROUS_FILTERS_E_IO, format!("cannot read {what}: {e}"))),
    }
}

fn read_store(table: &Table, dir: &Path) -> Result<Vec<Preset>, Fail> {
    match read_limited(&store_path(dir), MAX_STORE_BYTES, "the filter presets file")? {
        None => Ok(Vec::new()),
        Some(text) => parse_envelope(table, &text, "the filter presets file"),
    }
}

fn write_store(dir: &Path, presets: &[Preset]) -> Result<(), Fail> {
    let text = serde_json::to_string_pretty(&envelope(presets))
        .map_err(|e| (FERROUS_FILTERS_E_IO, e.to_string()))?;
    if text.len() as u64 > MAX_STORE_BYTES {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            "the filter presets file would exceed its size limit".into(),
        ));
    }
    std::fs::create_dir_all(dir).map_err(|e| {
        (
            FERROUS_FILTERS_E_IO,
            format!("cannot create the config folder: {e}"),
        )
    })?;
    ferrous_core::paths::write_atomic(&store_path(dir), text, None).map_err(|e| {
        (
            FERROUS_FILTERS_E_IO,
            format!("cannot write the filter presets file: {e}"),
        )
    })
}

// ------------------------------------------------------------------------------- operations

/// `{"schema","path","presets":[{name,kind,count,created_unix_secs,bytes}]}`.
pub(crate) fn list(table: &Table, dir: &Path) -> Result<Value, Fail> {
    let _g = lock();
    let presets = read_store(table, dir)?;
    Ok(json!({
        "schema": PRESETS_SCHEMA,
        "path": store_path(dir).to_string_lossy(),
        "presets": presets.iter().map(|p| json!({
            "name": p.name,
            "kind": p.media.name(),
            "count": p.filters.len(),
            "created_unix_secs": p.created_unix_secs,
            "bytes": Value::Array(p.filters.clone()).to_string().len(),
        })).collect::<Vec<_>>(),
    }))
}

pub(crate) fn save(
    table: &Table,
    dir: &Path,
    name: &str,
    media: Media,
    chain_json: &str,
) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let filters = prepare(table, media, parse_chain(chain_json)?)?;
    let _g = lock();
    let mut presets = read_store(table, dir)?;
    if presets.iter().any(|p| same_name(&p.name, &name)) {
        return Err((
            FERROUS_FILTERS_E_EXISTS,
            format!("a preset named '{name}' already exists (names ignore case)"),
        ));
    }
    if presets.len() >= MAX_PRESETS {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("at most {MAX_PRESETS} presets"),
        ));
    }
    presets.push(Preset {
        name,
        media,
        created_unix_secs: now(),
        filters,
    });
    write_store(dir, &presets)
}

/// `{"name","kind","filters":[...]}`.
pub(crate) fn load(table: &Table, dir: &Path, name: &str) -> Result<Value, Fail> {
    let name = validate_name(name)?;
    let _g = lock();
    let presets = read_store(table, dir)?;
    let p = presets.iter().find(|p| same_name(&p.name, &name)).ok_or((
        FERROUS_FILTERS_E_NOT_FOUND,
        format!("no preset named '{name}'"),
    ))?;
    Ok(json!({"name": p.name, "kind": p.media.name(), "filters": p.filters}))
}

pub(crate) fn delete(table: &Table, dir: &Path, name: &str) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let _g = lock();
    let mut presets = read_store(table, dir)?;
    let before = presets.len();
    presets.retain(|p| !same_name(&p.name, &name));
    if presets.len() == before {
        return Err((
            FERROUS_FILTERS_E_NOT_FOUND,
            format!("no preset named '{name}'"),
        ));
    }
    write_store(dir, &presets)
}

/// Imports every preset in an exported file. All or nothing: one clash or bad entry imports none.
/// Returns the imported names.
pub(crate) fn import(table: &Table, dir: &Path, file: &Path) -> Result<Vec<String>, Fail> {
    let text = read_limited(file, MAX_IMPORT_BYTES, "the import file")?.ok_or((
        FERROUS_FILTERS_E_NOT_FOUND,
        format!("{} does not exist", file.display()),
    ))?;
    // A bad import file is the caller's input, not a damaged store.
    let incoming = parse_envelope(table, &text, "the import file").map_err(|(c, m)| {
        (
            if c == FERROUS_FILTERS_E_CORRUPT {
                FERROUS_FILTERS_E_INVALID
            } else {
                c
            },
            m,
        )
    })?;
    if incoming.is_empty() {
        return Err((
            FERROUS_FILTERS_E_INVALID,
            "the import file has no presets".into(),
        ));
    }
    let _g = lock();
    let mut presets = read_store(table, dir)?;
    for p in &incoming {
        if presets.iter().any(|q| same_name(&q.name, &p.name)) {
            return Err((
                FERROUS_FILTERS_E_EXISTS,
                format!(
                    "a preset named '{}' already exists; nothing was imported",
                    p.name
                ),
            ));
        }
    }
    if presets.len() + incoming.len() > MAX_PRESETS {
        return Err((
            FERROUS_FILTERS_E_TOO_LARGE,
            format!("at most {MAX_PRESETS} presets"),
        ));
    }
    let names = incoming.iter().map(|p| p.name.clone()).collect();
    presets.extend(incoming.into_iter().map(|p| Preset {
        created_unix_secs: if p.created_unix_secs == 0 {
            now()
        } else {
            p.created_unix_secs
        },
        ..p
    }));
    write_store(dir, &presets)?;
    Ok(names)
}

/// Writes one preset as a standalone file other installs can import.
pub(crate) fn export(table: &Table, dir: &Path, file: &Path, name: &str) -> Result<(), Fail> {
    let name = validate_name(name)?;
    let p = {
        let _g = lock();
        read_store(table, dir)?
            .into_iter()
            .find(|p| same_name(&p.name, &name))
            .ok_or((
                FERROUS_FILTERS_E_NOT_FOUND,
                format!("no preset named '{name}'"),
            ))?
    };
    if file.as_os_str().is_empty() {
        return Err((FERROUS_FILTERS_E_INVALID, "export path is empty".into()));
    }
    if file == store_path(dir) {
        return Err((
            FERROUS_FILTERS_E_INVALID,
            "cannot export over the presets store".into(),
        ));
    }
    let text = serde_json::to_string_pretty(&envelope(&[p]))
        .map_err(|e| (FERROUS_FILTERS_E_IO, e.to_string()))?;
    ferrous_core::paths::write_atomic(file, text, None).map_err(|e| {
        (
            FERROUS_FILTERS_E_IO,
            format!("cannot write {}: {e}", file.display()),
        )
    })
}
