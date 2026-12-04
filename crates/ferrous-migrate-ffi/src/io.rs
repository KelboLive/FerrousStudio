//! Reading legacy files: bounded, UTF-8 only, never writing, and the standard locations.
//!
//! Nothing in this crate calls `ferrous_core::paths::config_dir()` or `library::Library::open`:
//! both create folders and rename legacy files (`settings.json` into `profiles/Default.json`),
//! which a read-only migrator must never do. [`config_dir`] resolves the same folder without
//! touching the disk.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

use crate::error::*;

/// Largest legacy file read, in bytes.
pub(crate) const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Most entries listed per folder.
const MAX_LISTED: usize = 256;

/// `%APPDATA%\Ferrous Studio` (or `FERROUS_CONFIG_DIR`), exactly as `ferrous_core::paths::config_dir`
/// resolves it, without creating it or migrating older folders into it.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FERROUS_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(ferrous_core::paths::APP_DIR)
}

/// Why a file could not be read.
#[derive(Debug)]
pub enum ReadFail {
    Missing,
    Failed(FerrousMigrateCode, String),
}

impl ReadFail {
    pub fn code(&self) -> FerrousMigrateCode {
        match self {
            Self::Missing => FERROUS_MIGRATE_E_NOT_FOUND,
            Self::Failed(c, _) => *c,
        }
    }
    pub fn message(&self, path: &Path) -> String {
        match self {
            Self::Missing => format!("{} does not exist", path.display()),
            Self::Failed(_, m) => format!("{}: {m}", path.display()),
        }
    }
}

/// A legacy file's text and identity.
pub struct Loaded {
    pub text: String,
    pub bytes: u64,
    pub fingerprint: String,
}

/// FNV-1a 64 over the bytes, as 16 hex digits. Identifies a legacy file's content so the shell can
/// record what it migrated; not a security hash.
pub fn fingerprint(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Reads a regular file of at most [`MAX_FILE_BYTES`] as UTF-8 (a leading BOM is dropped).
pub fn read_bounded(path: &Path) -> Result<Loaded, ReadFail> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadFail::Missing),
        Err(e) => return Err(ReadFail::Failed(FERROUS_MIGRATE_E_IO, e.to_string())),
    };
    if !meta.is_file() {
        return Err(ReadFail::Failed(
            FERROUS_MIGRATE_E_INVALID,
            "not a regular file".into(),
        ));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(ReadFail::Failed(
            FERROUS_MIGRATE_E_TOO_LARGE,
            format!(
                "file is {} bytes; the limit is {MAX_FILE_BYTES}",
                meta.len()
            ),
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|e| ReadFail::Failed(FERROUS_MIGRATE_E_IO, e.to_string()))?;
    // The size above can be stale (a file that grows): bound the read itself.
    let mut buf = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| ReadFail::Failed(FERROUS_MIGRATE_E_IO, e.to_string()))?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        return Err(ReadFail::Failed(
            FERROUS_MIGRATE_E_TOO_LARGE,
            format!("file is over the {MAX_FILE_BYTES}-byte limit"),
        ));
    }
    let fp = fingerprint(&buf);
    let bytes = buf.len() as u64;
    let body = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
    let text = std::str::from_utf8(body)
        .map_err(|_| ReadFail::Failed(FERROUS_MIGRATE_E_CORRUPT, "file is not valid UTF-8".into()))?
        .to_string();
    Ok(Loaded {
        text,
        bytes,
        fingerprint: fp,
    })
}

/// Where the standard legacy files are, for one config folder.
pub struct Locations {
    pub root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    /// `profile`, `collection`, or `preprofile` (the single-file layout before profiles existed).
    pub role: &'static str,
    pub active: bool,
}

impl Locations {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// `active.json`, read the way `Library::active` reads it (a bad or missing file is the
    /// defaults, "Default"/"Default").
    pub fn active(&self) -> (ferrous_core::library::Active, &'static str) {
        match read_bounded(&self.root.join("active.json")) {
            Err(ReadFail::Missing) => (Default::default(), "missing"),
            Err(_) => (Default::default(), "invalid"),
            Ok(l) => match serde_json::from_str(&l.text) {
                Ok(a) => (a, "ok"),
                Err(_) => (Default::default(), "invalid"),
            },
        }
    }

    pub fn profile_path(&self, name: &str) -> PathBuf {
        self.root
            .join("profiles")
            .join(format!("{}.json", ferrous_core::library::sanitize(name)))
    }

    pub fn collection_path(&self, name: &str) -> PathBuf {
        self.root
            .join("collections")
            .join(format!("{}.json", ferrous_core::library::sanitize(name)))
    }

    fn list(&self, dir: &str, role: &'static str, active: &str) -> Vec<Entry> {
        let mut v: Vec<Entry> = std::fs::read_dir(self.root.join(dir))
            .map(|d| {
                d.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        if p.extension()? != "json" || !p.is_file() {
                            return None;
                        }
                        let name = p.file_stem()?.to_string_lossy().into_owned();
                        let is_active = ferrous_core::library::sanitize(active) == name;
                        Some(Entry {
                            name,
                            path: p,
                            role,
                            active: is_active,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|e| (e.name.to_lowercase(), e.name.clone()));
        v.truncate(MAX_LISTED);
        v
    }

    pub fn profiles(&self) -> Vec<Entry> {
        let (a, _) = self.active();
        let mut v = self.list("profiles", "profile", &a.profile);
        let pre = self.root.join("settings.json");
        if pre.is_file() {
            v.push(Entry {
                name: "settings".into(),
                path: pre,
                role: "preprofile",
                active: false,
            });
        }
        v
    }

    pub fn collections(&self) -> Vec<Entry> {
        let (a, _) = self.active();
        let mut v = self.list("collections", "collection", &a.collection);
        let pre = self.root.join("scenes.json");
        if pre.is_file() {
            v.push(Entry {
                name: "scenes".into(),
                path: pre,
                role: "preprofile",
                active: false,
            });
        }
        v
    }

    /// The settings file the egui shell would load now: the active profile's, else the
    /// pre-profile `settings.json` (which `Library::open` would have moved to `Default`).
    pub fn active_settings_path(&self) -> PathBuf {
        let (a, _) = self.active();
        let p = self.profile_path(&a.profile);
        if p.is_file() {
            return p;
        }
        let pre = self.root.join("settings.json");
        if pre.is_file() {
            return pre;
        }
        p
    }

    pub fn active_collection_path(&self) -> PathBuf {
        let (a, _) = self.active();
        let p = self.collection_path(&a.collection);
        if p.is_file() {
            return p;
        }
        let pre = self.root.join("scenes.json");
        if pre.is_file() {
            return pre;
        }
        p
    }
}

/// Seconds since the epoch to `YYYY-MM-DDTHH:MM:SSZ` (UTC), without a date crate.
pub fn rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// `{ path, size, modified, modified_ms }` for a file, nulls when unknown.
pub fn file_facts(path: &Path) -> Value {
    let meta = std::fs::metadata(path).ok();
    let ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    json!({
        "path": path.to_string_lossy(),
        "size": meta.as_ref().map(|m| m.len()),
        "modified": ms.map(|m| rfc3339(m / 1000)),
        "modified_ms": ms,
    })
}
