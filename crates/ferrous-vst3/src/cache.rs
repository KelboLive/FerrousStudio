//! The VST3 scan cache: what each bundle's binary held, keyed by path and file stamp.
//!
//! A scan that finds an unchanged bundle publishes this file's classes instead of loading the
//! binary; the module is loaded only when a plugin is actually instantiated. An entry is written
//! only after a module loaded and its factory was read, so a failed load can never be remembered
//! as a success: failures are not cached at all and are retried next scan.
//!
//! Bundles are matched by the size and write time of their loadable binary (not the bundle
//! directory, whose timestamp does not change when a file inside it is replaced), so reinstalling
//! or rebuilding a plugin invalidates its entry. A parse problem of any kind (old version, a
//! hand-edited file, one bad entry or class) is ignored per entry rather than failing the scan.
//!
//! The cache is an optimisation, never a source of truth: it is bounded in entries and bytes,
//! written atomically, and a missing or unwritable file just means the next scan is cold.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::{hex_tuid, module_binary, ClassInfo};

/// Bumped when the shape changes. A different version is ignored, never migrated.
const VERSION: u32 = 1;

/// The cache is an optimisation, never a source of truth: more entries than this, or a file
/// bigger than this, is not read (and the file is rewritten from what fits).
pub const MAX_ENTRIES: usize = 512;
pub const MAX_BYTES: u64 = 512 * 1024;

/// Where the cache lives: `FERROUS_VST3_CACHE` if set (tests, portable copies, a helper process),
/// else `vst3-plugins.cache.json` in the user's settings folder (`FERROUS_CONFIG_DIR` is honoured
/// by [`ferrous_core::paths::config_dir`]).
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("FERROUS_VST3_CACHE") {
        return PathBuf::from(path);
    }
    ferrous_core::paths::config_dir().join("vst3-plugins.cache.json")
}

/// A bundle's identity: a different size or write time means a different build, and the cached
/// classes are thrown away.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ns: u64,
}

impl Stamp {
    /// `None` when the path is not a readable file (a directory, a dangling link, a race with the
    /// user replacing it).
    pub fn of_file(path: &Path) -> Option<Self> {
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

    /// The stamp of the bundle's loadable binary for this platform, or `None` when the bundle has
    /// none (a wrong-platform payload, a broken install).
    pub fn of_bundle(bundle: &Path) -> Option<Self> {
        Self::of_file(&module_binary(bundle)?)
    }
}

#[derive(Clone, Debug)]
struct Entry {
    /// The bundle path the scan was given (`ClassInfo::path`).
    bundle: PathBuf,
    /// The loadable file the stamp belongs to; only used to notice a bundle that no longer has
    /// one when pruning.
    binary: PathBuf,
    stamp: Stamp,
    classes: Vec<ClassInfo>,
}

/// The scan cache held in memory. `Default` is empty, which is what a cold scan has.
#[derive(Default)]
pub struct Cache {
    entries: Vec<Entry>,
    /// `true` once this scan changed something, so a fully warm scan does not rewrite the file.
    dirty: bool,
}

impl Cache {
    /// Reads the cache. Anything unreadable, oversized or of another version yields an empty
    /// cache: a scan must never fail or slow down because of this file.
    pub fn load(path: &Path) -> Self {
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
        // Per entry, not per file: one bad line (an edited file, a class id this build cannot
        // read) drops that entry and keeps the rest.
        let mut cache = Self::default();
        for value in raw.entries {
            let Ok(entry) = serde_json::from_value::<RawEntry>(value) else {
                continue;
            };
            if entry.bundle.is_empty() || entry.size == 0 {
                continue;
            }
            let bundle = PathBuf::from(entry.bundle);
            let classes: Vec<ClassInfo> = entry
                .classes
                .into_iter()
                .filter_map(|c| sanitize(c, &bundle))
                .collect();
            if classes.is_empty() {
                continue;
            }
            let binary = if entry.binary.is_empty() {
                module_binary(&bundle).unwrap_or_default()
            } else {
                PathBuf::from(entry.binary)
            };
            cache.entries.push(Entry {
                bundle,
                binary,
                stamp: Stamp {
                    size: entry.size,
                    mtime_ns: entry.mtime_ns,
                },
                classes,
            });
            if cache.entries.len() == MAX_ENTRIES {
                break;
            }
        }
        cache
    }

    /// The classes of `bundle`, if it is still the exact binary that was read before.
    pub fn get(&self, bundle: &Path, stamp: Stamp) -> Option<&[ClassInfo]> {
        self.entries
            .iter()
            .find(|e| e.bundle == bundle && e.stamp == stamp)
            .map(|e| e.classes.as_slice())
    }

    /// Records what a bundle's factory returned. Only call this after the module actually loaded.
    pub fn put(&mut self, bundle: &Path, stamp: Stamp, mut classes: Vec<ClassInfo>) {
        // A hint already learned for the same build survives a re-read: instantiating a plugin is
        // what teaches it, and a forced rescan does not instantiate anything.
        if let Some(old) = self
            .entries
            .iter()
            .find(|e| e.bundle == bundle && e.stamp == stamp)
        {
            for class in &mut classes {
                if let Some(known) = old
                    .classes
                    .iter()
                    .find(|c| c.cid.eq_ignore_ascii_case(&class.cid))
                {
                    class.has_editor = known.has_editor;
                }
            }
        }
        self.forget(bundle);
        if classes.is_empty() {
            return; // a bundle that registers no effect is not worth remembering
        }
        self.entries.push(Entry {
            bundle: bundle.to_path_buf(),
            binary: module_binary(bundle).unwrap_or_default(),
            stamp,
            classes,
        });
        self.dirty = true;
    }

    /// Drops `bundle`'s entry, whatever its stamp. `true` if there was one.
    pub fn forget(&mut self, bundle: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.bundle != bundle);
        let removed = self.entries.len() != before;
        self.dirty |= removed;
        removed
    }

    /// Drops entries whose bundle under `dirs` is gone (uninstalled, or its payload removed) so
    /// the cache follows the folders instead of accumulating stale paths. Bundles outside `dirs`
    /// were not scanned and are left alone. Returns how many entries were dropped.
    pub fn retain_under(&mut self, dirs: &[PathBuf]) -> usize {
        let before = self.entries.len();
        self.entries.retain(|e| {
            if !dirs.iter().any(|dir| e.bundle.starts_with(dir)) {
                return true;
            }
            let bundle_present = e.bundle.is_dir() || e.bundle.is_file();
            let binary_present = !e.binary.as_os_str().is_empty() && e.binary.is_file();
            bundle_present && binary_present
        });
        let pruned = before - self.entries.len();
        self.dirty |= pruned > 0;
        pruned
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether this scan changed anything: an unchanged cache is not rewritten.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Writes the cache within its bounds. Best effort: a read-only folder just means no cache.
    pub fn save(&self, path: &Path) {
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

/// Remembers whether instantiating `cid` from `bundle` found an editor, so a later scan can show
/// it without loading. Best effort: nothing is written when the cache has no entry for the
/// bundle, when the binary changed since the scan, or when the value is already known.
pub fn record_editor(bundle: &Path, cid: &str, has_editor: bool) {
    record_editor_at(&default_path(), bundle, cid, has_editor);
}

/// [`record_editor`] against an explicit cache file. `true` when the file was rewritten.
pub fn record_editor_at(path: &Path, bundle: &Path, cid: &str, has_editor: bool) -> bool {
    let Some(stamp) = Stamp::of_bundle(bundle) else {
        return false;
    };
    let mut cache = Cache::load(path);
    let Some(entry) = cache
        .entries
        .iter_mut()
        .find(|e| e.bundle == bundle && e.stamp == stamp)
    else {
        return false;
    };
    let mut changed = false;
    for class in &mut entry.classes {
        if class.cid.eq_ignore_ascii_case(cid) && class.has_editor != Some(has_editor) {
            class.has_editor = Some(has_editor);
            changed = true;
        }
    }
    if !changed {
        return false;
    }
    cache.save(path);
    true
}

/// A class read from a file is only published when it has the shape a factory produces: a 32-hex
/// class id and a name, pointing at the bundle it was read from.
fn sanitize(mut class: ClassInfo, bundle: &Path) -> Option<ClassInfo> {
    if class.name.trim().is_empty() || hex_tuid(&class.cid).is_none() {
        return None;
    }
    class.cid = class.cid.to_ascii_uppercase();
    class.path = bundle.to_path_buf();
    Some(class)
}

#[derive(Serialize, Deserialize)]
struct RawFile {
    version: u32,
    /// Kept as raw values so one bad entry drops only itself, not the whole cache.
    entries: Vec<serde_json::Value>,
}

#[derive(Serialize, Deserialize)]
struct RawEntry {
    bundle: String,
    #[serde(default)]
    binary: String,
    size: u64,
    mtime_ns: u64,
    #[serde(default)]
    classes: Vec<ClassInfo>,
}

impl Entry {
    fn raw(&self) -> RawEntry {
        RawEntry {
            bundle: self.bundle.to_string_lossy().into_owned(),
            binary: self.binary.to_string_lossy().into_owned(),
            size: self.stamp.size,
            mtime_ns: self.stamp.mtime_ns,
            classes: self.classes.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(cid: u8, name: &str) -> ClassInfo {
        ClassInfo {
            path: PathBuf::from("ignored.vst3"),
            cid: format!("{cid:02X}").repeat(16),
            name: name.into(),
            vendor: "Vendor".into(),
            category: "Fx".into(),
            has_editor: None,
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ferrous-vst3-cache-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("vst3.cache.json")
    }

    #[test]
    fn round_trips_and_misses_on_a_different_stamp() {
        let path = temp("round-trip");
        let mut cache = Cache::default();
        let bundle = path.parent().unwrap().join("EQ.vst3");
        let stamp = Stamp {
            size: 10,
            mtime_ns: 20,
        };
        cache.put(&bundle, stamp, vec![class(1, "EQ")]);
        cache.save(&path);

        let loaded = Cache::load(&path);
        assert_eq!(loaded.len(), 1);
        let hit = loaded.get(&bundle, stamp).unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].name, "EQ");
        assert_eq!(hit[0].path, bundle);
        assert!(loaded
            .get(
                &bundle,
                Stamp {
                    size: 11,
                    mtime_ns: 20
                }
            )
            .is_none());
        assert!(loaded
            .get(
                Path::new("other.vst3"),
                Stamp {
                    size: 10,
                    mtime_ns: 20
                }
            )
            .is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_file_and_wrong_version_are_ignored() {
        let path = temp("corrupt");
        std::fs::write(&path, b"not json").unwrap();
        assert!(Cache::load(&path).is_empty());
        std::fs::write(
            &path,
            br#"{"version":99,"entries":[{"bundle":"x","size":1,"mtime_ns":1}]}"#,
        )
        .unwrap();
        assert!(Cache::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bad_entries_and_classes_drop_only_themselves() {
        let path = temp("bad-entry");
        let good = serde_json::json!({
            "bundle": "C:/plugins/Good.vst3",
            "size": 1,
            "mtime_ns": 2,
            "classes": [
                {"path": "x", "cid": "01010101010101010101010101010101", "name": "Good",
                 "vendor": "V", "category": "Fx"},
                {"path": "x", "cid": "not-a-class-id", "name": "Broken", "vendor": "", "category": ""}
            ]
        });
        let bad = serde_json::json!("this is not an entry");
        let file = serde_json::json!({"version": VERSION, "entries": [bad, good]});
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let cache = Cache::load(&path);
        assert_eq!(cache.len(), 1);
        let hit = cache
            .get(
                Path::new("C:/plugins/Good.vst3"),
                Stamp {
                    size: 1,
                    mtime_ns: 2,
                },
            )
            .unwrap();
        assert_eq!(hit.len(), 1, "the class with a malformed id is dropped");
        assert_eq!(hit[0].name, "Good");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bounds_entries_and_bytes() {
        let path = temp("bounds");
        let mut cache = Cache::default();
        for i in 0..MAX_ENTRIES + 100 {
            let bundle = PathBuf::from(format!("C:/plugins/P{i}.vst3"));
            cache.put(
                &bundle,
                Stamp {
                    size: 1,
                    mtime_ns: i as u64,
                },
                vec![class(1, &format!("Plugin {i}"))],
            );
        }
        assert_eq!(cache.len(), MAX_ENTRIES + 100);
        cache.save(&path);
        assert!(std::fs::metadata(&path).unwrap().len() <= MAX_BYTES);
        let loaded = Cache::load(&path);
        assert!(loaded.len() <= MAX_ENTRIES);
        assert!(
            loaded.len() < MAX_ENTRIES + 100,
            "the entry bound trims what is written"
        );
        // The newest file survives the trim.
        let newest = Path::new("C:/plugins/P611.vst3");
        assert!(loaded
            .get(
                newest,
                Stamp {
                    size: 1,
                    mtime_ns: (MAX_ENTRIES + 99) as u64,
                }
            )
            .is_some());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unchanged_cache_is_not_dirty() {
        let path = temp("clean");
        let stamp = Stamp {
            size: 1,
            mtime_ns: 2,
        };
        let mut cache = Cache::default();
        assert!(!cache.is_dirty(), "an empty cache has nothing to write");
        cache.put(Path::new("C:/plugins/EQ.vst3"), stamp, vec![class(1, "EQ")]);
        assert!(cache.is_dirty());
        cache.save(&path);
        let mut loaded = Cache::load(&path);
        assert!(!loaded.is_dirty(), "a warm read changes nothing");
        assert!(!loaded.forget(Path::new("C:/plugins/Other.vst3")));
        assert!(!loaded.is_dirty());
        assert!(loaded.forget(Path::new("C:/plugins/EQ.vst3")));
        assert!(loaded.is_dirty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn oversized_file_is_not_read() {
        let path = temp("oversized");
        let filler = "x".repeat(MAX_BYTES as usize + 1);
        std::fs::write(&path, filler).unwrap();
        assert!(Cache::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn pruning_drops_only_removed_bundles_under_the_scanned_dirs() {
        let dir = std::env::temp_dir().join(format!("ferrous-vst3-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let present = dir.join("Present.vst3");
        let removed = dir.join("Removed.vst3");
        let payload = present.join("Contents").join("x86_64-win");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("Present.vst3"), b"payload").unwrap();
        std::fs::create_dir_all(&removed).unwrap();
        let elsewhere = std::env::temp_dir().join(format!(
            "ferrous-vst3-prune-elsewhere-{}",
            std::process::id()
        ));
        let stamp = Stamp {
            size: 1,
            mtime_ns: 1,
        };
        let mut cache = Cache::default();
        cache.put(&present, stamp, vec![class(1, "Present")]);
        cache.put(&removed, stamp, vec![class(2, "Removed")]);
        cache.put(&elsewhere, stamp, vec![class(3, "Elsewhere")]);
        std::fs::remove_dir_all(&removed).unwrap();
        // A bundle directory with no payload left counts as removed too.
        let empty = dir.join("Empty.vst3");
        std::fs::create_dir_all(&empty).unwrap();
        cache.put(&empty, stamp, vec![class(4, "Empty")]);

        let pruned = cache.retain_under(std::slice::from_ref(&dir));
        assert_eq!(
            pruned, 2,
            "Removed and Empty are gone, Elsewhere is not scanned"
        );
        assert_eq!(cache.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
