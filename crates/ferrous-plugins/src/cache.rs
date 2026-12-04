//! The plugin scan cache: what each library file held, keyed by path and file stamp.
//!
//! A warm start reads this file (bounded, best effort) and publishes the cached entries without
//! loading the DLLs: a source that uses one loads it on first use. A cache entry is only ever
//! written after a library actually loaded and its descriptors were read, so a failed load can
//! never be remembered as a success; failures are not cached at all and are retried next launch.
//!
//! Files are matched by size and write time, so replacing or rebuilding a DLL invalidates its
//! entry; a parse problem of any kind (old version, a hand-edited file, one bad entry) is ignored
//! per entry rather than failing the scan.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::Kind;

/// Bumped when the shape changes. A different version is ignored, never migrated.
const VERSION: u32 = 1;

/// The cache is an optimisation, never a source of truth: more entries than this, or a file
/// bigger than this, is not read (and the file is rewritten from what fits).
pub(crate) const MAX_ENTRIES: usize = 128;
pub(crate) const MAX_BYTES: u64 = 256 * 1024;

/// Where the cache lives in the user's settings folder.
pub(crate) fn default_path() -> PathBuf {
    ferrous_core::paths::config_dir().join("plugins.cache.json")
}

/// A library file's identity: a different size or write time means a different build, and the
/// cached descriptors are thrown away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub size: u64,
    pub mtime_ns: u64,
}

impl Stamp {
    /// `None` when the path is not a readable file (a directory, a dangling link, a race with the
    /// user replacing it).
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let md = std::fs::metadata(path).ok()?;
        if !md.is_file() {
            return None;
        }
        let mtime_ns = md
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos() as u64;
        Some(Self {
            size: md.len(),
            mtime_ns,
        })
    }
}

/// One plugin a library registered, as it was read from the library itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedPlugin {
    pub id: String,
    pub name: String,
    pub kind: Kind,
}

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    stamp: Stamp,
    plugins: Vec<CachedPlugin>,
}

/// The scan cache held in memory. `Default` is empty, which is what a cold start has.
#[derive(Default)]
pub(crate) struct Cache {
    entries: Vec<Entry>,
}

impl Cache {
    /// Reads the cache. Anything unreadable, oversized or of another version yields an empty
    /// cache: a launch must never fail or slow down because of this file.
    pub(crate) fn load(path: &Path) -> Self {
        let Ok(md) = std::fs::metadata(path) else {
            return Self::default();
        };
        if !md.is_file() || md.len() > MAX_BYTES {
            return Self::default();
        }
        let Ok(bytes) = std::fs::read(path) else {
            return Self::default();
        };
        let Ok(raw) = serde_json::from_slice::<RawFile>(&bytes) else {
            return Self::default();
        };
        if raw.version != VERSION {
            return Self::default();
        }
        // Per entry, not per file: one bad line (an edited file, a plugin kind this build no
        // longer knows) drops that entry and keeps the rest.
        let mut cache = Self::default();
        for value in raw.entries {
            let Ok(e) = serde_json::from_value::<RawEntry>(value) else {
                continue;
            };
            if e.path.is_empty() || e.plugins.is_empty() {
                continue;
            }
            cache.entries.push(Entry {
                path: PathBuf::from(e.path),
                stamp: Stamp {
                    size: e.size,
                    mtime_ns: e.mtime_ns,
                },
                plugins: e
                    .plugins
                    .into_iter()
                    .map(|p| CachedPlugin {
                        id: p.id,
                        name: p.name,
                        kind: p.kind,
                    })
                    .collect(),
            });
        }
        cache.entries.truncate(MAX_ENTRIES);
        cache
    }

    /// The plugins of `path`, if it is still the exact file that was read before.
    pub(crate) fn get(&self, path: &Path, stamp: Stamp) -> Option<&[CachedPlugin]> {
        self.entries
            .iter()
            .find(|e| e.path == path && e.stamp == stamp)
            .map(|e| e.plugins.as_slice())
    }

    /// Records what a library registered. Only call this after it actually loaded.
    pub(crate) fn put(&mut self, path: &Path, stamp: Stamp, plugins: Vec<CachedPlugin>) {
        self.forget(path);
        if plugins.is_empty() {
            return; // a library that registers nothing is not worth remembering
        }
        self.entries.push(Entry {
            path: path.to_path_buf(),
            stamp,
            plugins,
        });
    }

    pub(crate) fn forget(&mut self, path: &Path) {
        self.entries.retain(|e| e.path != path);
    }

    /// Drops entries for files that are gone or were not part of this scan, so the cache follows
    /// the folders instead of accumulating stale paths.
    pub(crate) fn retain_under(&mut self, dirs: &[PathBuf]) {
        self.entries
            .retain(|e| !dirs.iter().any(|d| e.path.starts_with(d)) || e.path.is_file());
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Writes the cache within its bounds. Best effort: a read-only folder just means no cache.
    pub(crate) fn save(&self, path: &Path) {
        if self.entries.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        // Newest files first, so the entry bound keeps what was touched last.
        let mut entries: Vec<&Entry> = self.entries.iter().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.stamp.mtime_ns));
        entries.truncate(MAX_ENTRIES);
        loop {
            let file = RawFile {
                version: VERSION,
                entries: entries
                    .iter()
                    .filter_map(|e| serde_json::to_value(e.raw()).ok())
                    .collect(),
            };
            let Ok(bytes) = serde_json::to_vec(&file) else {
                return;
            };
            if bytes.len() as u64 <= MAX_BYTES {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = ferrous_core::paths::write_atomic(path, &bytes, None);
                return;
            }
            if entries.is_empty() {
                return;
            }
            // Bigger than the cap even after the entry bound: keep the newer half and try again.
            let keep = entries.len() / 2;
            entries.truncate(keep);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RawFile {
    version: u32,
    /// Kept as raw values so one bad entry drops only itself, not the whole cache.
    entries: Vec<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
struct RawEntry {
    path: String,
    size: u64,
    mtime_ns: u64,
    #[serde(default)]
    plugins: Vec<RawPlugin>,
}

#[derive(Serialize, Deserialize)]
struct RawPlugin {
    id: String,
    name: String,
    kind: Kind,
}

impl Entry {
    fn raw(&self) -> RawEntry {
        RawEntry {
            path: self.path.to_string_lossy().into_owned(),
            size: self.stamp.size,
            mtime_ns: self.stamp.mtime_ns,
            plugins: self
                .plugins
                .iter()
                .map(|p| RawPlugin {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    kind: p.kind,
                })
                .collect(),
        }
    }
}
