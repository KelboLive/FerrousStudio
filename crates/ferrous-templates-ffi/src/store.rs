//! The template store: one `<name>.ftemplate.json` per template in its own folder
//! (`<settings folder>\templates`, or `FERROUS_TEMPLATES_DIR`), separate from settings and filter
//! presets. Names are checked, writes are atomic and bounded, and two names that differ only by case
//! are the same name.

use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::*;
use crate::model::template_to_string;
use crate::template::{validate, SCHEMA};

type Fail = (FerrousTemplatesCode, String);

pub(crate) const MAX_TEMPLATE_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_STORE_ENTRIES: usize = 1000;
pub(crate) const NAME_MAX: usize = 64;
const EXT: &str = ".ftemplate.json";

thread_local! {
    /// Tests point the store at a temporary folder without touching the process environment.
    static OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_dir_for_thread(dir: Option<PathBuf>) {
    OVERRIDE.with(|o| *o.borrow_mut() = dir);
}

/// The folder, without creating it: the thread override, `FERROUS_TEMPLATES_DIR`, or `templates`
/// under the settings folder (`FERROUS_CONFIG_DIR`, else `%APPDATA%\Ferrous Studio`).
pub(crate) fn store_dir() -> PathBuf {
    if let Some(d) = OVERRIDE.with(|o| o.borrow().clone()) {
        return d;
    }
    if let Some(d) = std::env::var_os("FERROUS_TEMPLATES_DIR") {
        return PathBuf::from(d);
    }
    let root = match std::env::var_os("FERROUS_CONFIG_DIR") {
        Some(d) => PathBuf::from(d),
        None => dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(ferrous_core::paths::APP_DIR),
    };
    root.join("templates")
}

fn unsafe_name(why: &str) -> Fail {
    (
        FERROUS_TEMPLATES_E_UNSAFE_NAME,
        format!("template name {why}"),
    )
}

/// Store names: 1 to 64 characters, no control characters or `<>:"/\|?*`, no leading or trailing
/// space or dot, not a Windows device name. They are file names, so none of these can climb out of
/// the folder.
pub(crate) fn check_name(name: &str) -> Result<(), Fail> {
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return Err(unsafe_name("must be 1 to 64 characters"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err(unsafe_name(
            "has a character that is not allowed in a file name",
        ));
    }
    if name.starts_with([' ', '.']) || name.ends_with([' ', '.']) {
        return Err(unsafe_name("cannot start or end with a space or a dot"));
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(unsafe_name("is a reserved device name"));
    }
    Ok(())
}

/// A store name made from a template's display name.
pub(crate) fn name_from_display(display: &str) -> String {
    let cleaned: String = display
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(NAME_MAX)
        .collect();
    let cleaned = cleaned.trim_matches([' ', '.']).to_string();
    if cleaned.is_empty() || check_name(&cleaned).is_err() {
        format!("Template {}", cleaned.len())
    } else {
        cleaned
    }
}

pub(crate) fn read_bounded(path: &Path) -> Result<String, Fail> {
    let meta = std::fs::metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            (
                FERROUS_TEMPLATES_E_NOT_FOUND,
                format!("{} does not exist", path.display()),
            )
        } else {
            (FERROUS_TEMPLATES_E_IO, format!("{}: {e}", path.display()))
        }
    })?;
    if !meta.is_file() {
        return Err((
            FERROUS_TEMPLATES_E_INVALID,
            format!("{} is not a file", path.display()),
        ));
    }
    if meta.len() > MAX_TEMPLATE_BYTES as u64 {
        return Err((
            FERROUS_TEMPLATES_E_TOO_LARGE,
            format!("{} is over the 8 MiB limit", path.display()),
        ));
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_TEMPLATE_BYTES as u64 + 1).read_to_end(&mut buf))
        .map_err(|e| (FERROUS_TEMPLATES_E_IO, format!("{}: {e}", path.display())))?;
    if buf.len() > MAX_TEMPLATE_BYTES {
        return Err((
            FERROUS_TEMPLATES_E_TOO_LARGE,
            format!("{} is over the 8 MiB limit", path.display()),
        ));
    }
    let body = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
    String::from_utf8(body.to_vec()).map_err(|_| {
        (
            FERROUS_TEMPLATES_E_CORRUPT,
            format!("{} is not valid UTF-8", path.display()),
        )
    })
}

/// Text to a validated template value.
pub(crate) fn parse_template(text: &str) -> Result<Value, Fail> {
    if text.len() > MAX_TEMPLATE_BYTES {
        return Err((
            FERROUS_TEMPLATES_E_TOO_LARGE,
            "the template is over 8 MiB".into(),
        ));
    }
    let v: Value = serde_json::from_str(text).map_err(|e| {
        (
            FERROUS_TEMPLATES_E_MALFORMED,
            format!("the template is not valid JSON: {e}"),
        )
    })?;
    if v.get("schema").and_then(Value::as_str) != Some(SCHEMA) {
        return Err((
            FERROUS_TEMPLATES_E_SCHEMA,
            format!("the template's schema is not \"{SCHEMA}\""),
        ));
    }
    let report = validate(&v);
    if let Some(first) = report.errors.first() {
        return Err((
            FERROUS_TEMPLATES_E_VALIDATION,
            format!("{}: {} ({})", first.path, first.message, first.code),
        ));
    }
    Ok(v)
}

fn file_for(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{EXT}"))
}

/// Existing entries as `(name, path)`, sorted by lower-cased name.
fn entries(dir: &Path) -> Result<Vec<(String, PathBuf)>, Fail> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err((FERROUS_TEMPLATES_E_IO, format!("{}: {e}", dir.display()))),
    };
    let mut out = Vec::new();
    for e in rd.flatten().take(MAX_STORE_ENTRIES * 4) {
        let fname = e.file_name().to_string_lossy().into_owned();
        if fname.len() > EXT.len()
            && fname.to_ascii_lowercase().ends_with(EXT)
            && e.path().is_file()
        {
            out.push((fname[..fname.len() - EXT.len()].to_string(), e.path()));
        }
    }
    out.sort_by_key(|(n, _)| (n.to_lowercase(), n.clone()));
    out.truncate(MAX_STORE_ENTRIES);
    Ok(out)
}

pub(crate) fn list() -> Result<Value, Fail> {
    let dir = store_dir();
    let mut rows = Vec::new();
    for (name, path) in entries(&dir)? {
        let row = (|| -> Result<Value, Fail> {
            check_name(&name)?;
            let t = parse_template(&read_bounded(&path)?)?;
            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Ok(json!({
                "name": name, "ok": true,
                "title": t["name"], "description": t["description"], "author": t["author"],
                "created_at": t["created_at"], "app_version": t["app_version"],
                "source_count": t["source_count"], "filter_count": t["filter_count"],
                "requires": t["requires"], "bytes": bytes,
            }))
        })();
        rows.push(
            row.unwrap_or_else(|(_, why)| json!({ "name": name, "ok": false, "error": why })),
        );
    }
    Ok(json!({
        "schema": "ferrous.templates.list/1",
        "dir": dir.to_string_lossy(),
        "templates": rows,
    }))
}

/// A case-variant of `name` that already exists, if any.
fn case_clash(dir: &Path, name: &str) -> Result<Option<String>, Fail> {
    Ok(entries(dir)?
        .into_iter()
        .map(|(n, _)| n)
        .find(|n| n.to_lowercase() == name.to_lowercase() && n != name))
}

pub(crate) fn save(name: &str, text: &str) -> Result<(), Fail> {
    check_name(name)?;
    let template = parse_template(text)?;
    let dir = store_dir();
    if let Some(other) = case_clash(&dir, name)? {
        return Err((
            FERROUS_TEMPLATES_E_CONFLICT,
            format!(
                "a template named \"{other}\" already exists; names are compared ignoring case"
            ),
        ));
    }
    let existing = entries(&dir)?;
    if existing.len() >= MAX_STORE_ENTRIES && !existing.iter().any(|(n, _)| n == name) {
        return Err((
            FERROUS_TEMPLATES_E_TOO_LARGE,
            format!("the store holds {MAX_STORE_ENTRIES} templates"),
        ));
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| (FERROUS_TEMPLATES_E_IO, format!("{}: {e}", dir.display())))?;
    ferrous_core::paths::write_atomic(&file_for(&dir, name), template_to_string(&template), None)
        .map_err(|e| {
            (
                FERROUS_TEMPLATES_E_IO,
                format!("could not write the template: {e}"),
            )
        })
}

fn locate(name: &str) -> Result<PathBuf, Fail> {
    check_name(name)?;
    let dir = store_dir();
    // The name decides the file; a different-case twin counts as the same template.
    let found = entries(&dir)?
        .into_iter()
        .find(|(n, _)| n.to_lowercase() == name.to_lowercase())
        .map(|(_, p)| p);
    found.ok_or_else(|| {
        (
            FERROUS_TEMPLATES_E_NOT_FOUND,
            format!("no template named \"{name}\""),
        )
    })
}

pub(crate) fn load(name: &str) -> Result<String, Fail> {
    let path = locate(name)?;
    let text = read_bounded(&path)?;
    let t = parse_template(&text).map_err(|(code, why)| {
        let code = if code == FERROUS_TEMPLATES_E_TOO_LARGE {
            code
        } else {
            FERROUS_TEMPLATES_E_CORRUPT
        };
        (
            code,
            format!("the stored template \"{name}\" is unusable: {why}"),
        )
    })?;
    Ok(template_to_string(&t))
}

pub(crate) fn delete(name: &str) -> Result<(), Fail> {
    let path = locate(name)?;
    std::fs::remove_file(&path)
        .map_err(|e| (FERROUS_TEMPLATES_E_IO, format!("could not delete: {e}")))
}

/// Copies a template file into the store under a name made from its display name.
pub(crate) fn import(path: &Path) -> Result<String, Fail> {
    let t = parse_template(&read_bounded(path)?)?;
    let name = name_from_display(t["name"].as_str().unwrap_or(""));
    let dir = store_dir();
    if entries(&dir)?
        .iter()
        .any(|(n, _)| n.to_lowercase() == name.to_lowercase())
    {
        return Err((
            FERROUS_TEMPLATES_E_CONFLICT,
            format!("a template named \"{name}\" already exists; delete or rename it first"),
        ));
    }
    save(&name, &template_to_string(&t))?;
    Ok(name)
}

pub(crate) fn export(path: &Path, name: &str) -> Result<(), Fail> {
    let text = load(name)?;
    if path.is_dir() {
        return Err((
            FERROUS_TEMPLATES_E_INVALID,
            format!("{} is a folder", path.display()),
        ));
    }
    if path
        .parent()
        .is_some_and(|p| !p.as_os_str().is_empty() && !p.is_dir())
    {
        return Err((
            FERROUS_TEMPLATES_E_IO,
            "the destination folder does not exist".into(),
        ));
    }
    ferrous_core::paths::write_atomic(path, text, None).map_err(|e| {
        (
            FERROUS_TEMPLATES_E_IO,
            format!("could not write {}: {e}", path.display()),
        )
    })
}
