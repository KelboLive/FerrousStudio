//! The OBS plugin source types, scanned once and cached.
//!
//! A scan starts a host (libobs plus every plugin module), so it is slow and must never run on a UI
//! thread or at launch. The cache makes that cost explicit and bounded:
//!
//! * [`source_types`] returns the cached result; the first call (or the first after
//!   [`refresh_source_types`]) **blocks the caller** for the scan. There is no background thread:
//!   the caller chooses which thread pays.
//! * A second caller that arrives while a scan is running does not wait and does not start another
//!   host: it gets a [`HostState::Starting`] snapshot carrying the previous types, if any.
//! * Only [`HostState::Ready`] and [`HostState::Error`] are cached. A missing host or OBS install is
//!   a couple of `stat`s, so it is recomputed every call and a fixed install is seen at once. An error
//!   is cached for [`ERROR_TTL`] so a broken install does not cost a 30 s host start per call.
//!
//! **Unverified here:** none of this was compiled or run (the authoring sandbox has no cargo).

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::{host_path, obs_dir, Host, TypeInfo};

/// Most types one snapshot carries. A machine with more is truncated and says so.
pub const MAX_SOURCE_TYPES: usize = 512;

/// How long a failed scan is remembered before the next call tries again.
pub const ERROR_TTL: Duration = Duration::from_secs(30);

/// The host as the shell sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostState {
    /// No host binary or no OBS install: nothing was started.
    NotFound,
    /// A scan is running (see [`TypesCache::get`]).
    Starting,
    Ready,
    /// A host was started and failed or went silent; see [`Reason`].
    Error,
}

impl HostState {
    pub fn as_str(self) -> &'static str {
        match self {
            HostState::NotFound => "not_found",
            HostState::Starting => "starting",
            HostState::Ready => "ready",
            HostState::Error => "error",
        }
    }
}

/// Why the state is not `ready`. Stable strings: the shell switches on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    HostMissing,
    ObsMissing,
    /// libobs outside 30-32 (the host's own check).
    UnsupportedObs,
    /// The host would not start (a bad install, a plugin that kills libobs, a missing DLL).
    StartFailed,
    /// The host did not answer within its start or request timeout.
    Timeout,
    /// The host started but `List` failed (an old or broken host answers with an error).
    ListFailed,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::HostMissing => "host_missing",
            Reason::ObsMissing => "obs_missing",
            Reason::UnsupportedObs => "unsupported_obs",
            Reason::StartFailed => "start_failed",
            Reason::Timeout => "timeout",
            Reason::ListFailed => "list_failed",
        }
    }
}

/// One plugin source type, as the picker shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceType {
    pub id: String,
    pub name: String,
    pub video: bool,
    pub audio: bool,
    /// libobs's `OBS_SOURCE_*` output flags; 0 from a host that predates the field.
    pub output_flags: u32,
    /// Another type in this list has the same display name; show the id beside it.
    pub duplicate_name: bool,
}

/// The result of one scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scan {
    pub state: HostState,
    pub reason: Option<Reason>,
    pub message: Option<String>,
    /// libobs's version string, when a host answered `Ready`.
    pub version: Option<String>,
    pub types: Vec<SourceType>,
    pub truncated: bool,
}

impl Scan {
    pub fn not_found(reason: Reason, message: impl Into<String>) -> Scan {
        Scan {
            state: HostState::NotFound,
            reason: Some(reason),
            message: Some(message.into()),
            version: None,
            types: Vec::new(),
            truncated: false,
        }
    }

    pub fn error(reason: Reason, message: impl Into<String>) -> Scan {
        Scan {
            state: HostState::Error,
            reason: Some(reason),
            message: Some(message.into()),
            version: None,
            types: Vec::new(),
            truncated: false,
        }
    }

    pub fn ready(version: Option<String>, inputs: Vec<TypeInfo>) -> Scan {
        let (types, truncated) = normalise(inputs);
        Scan {
            state: HostState::Ready,
            reason: None,
            message: None,
            version,
            types,
            truncated,
        }
    }

    /// What a caller sees while another caller's scan is running: the previous types, if any.
    fn starting(previous: Option<&Scan>) -> Scan {
        Scan {
            state: HostState::Starting,
            reason: None,
            message: None,
            version: previous.and_then(|p| p.version.clone()),
            types: previous.map(|p| p.types.clone()).unwrap_or_default(),
            truncated: previous.is_some_and(|p| p.truncated),
        }
    }
}

/// A scan and when it was taken.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub scan: Scan,
    pub at: Instant,
}

/// Turns the host's list into the picker's: drops empty and repeated ids, puts video types first,
/// sorts by display name (case-insensitive) then id, marks types that share a name and applies
/// [`MAX_SOURCE_TYPES`]. Pure, so the shape is testable without a host.
pub fn normalise(inputs: Vec<TypeInfo>) -> (Vec<SourceType>, bool) {
    let mut seen = std::collections::HashSet::new();
    let mut types: Vec<SourceType> = inputs
        .into_iter()
        .filter(|t| !t.id.trim().is_empty() && seen.insert(t.id.clone()))
        .map(|t| SourceType {
            name: if t.name.trim().is_empty() {
                t.id.clone()
            } else {
                t.name
            },
            id: t.id,
            video: t.video,
            audio: t.audio,
            output_flags: t.output_flags,
            duplicate_name: false,
        })
        .collect();
    types.sort_by(|a, b| {
        b.video
            .cmp(&a.video)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    let names: Vec<String> = types.iter().map(|t| t.name.to_lowercase()).collect();
    for (i, t) in types.iter_mut().enumerate() {
        t.duplicate_name = names.iter().filter(|n| **n == names[i]).count() > 1;
    }
    let truncated = types.len() > MAX_SOURCE_TYPES;
    types.truncate(MAX_SOURCE_TYPES);
    (types, truncated)
}

/// Maps a failed `Host::spawn`/`list` to the reason the shell switches on.
pub fn classify(error: &str, listing: bool) -> Reason {
    let lower = error.to_lowercase();
    if lower.contains("isn't supported") {
        Reason::UnsupportedObs
    } else if lower.contains("didn't answer") {
        Reason::Timeout
    } else if listing {
        Reason::ListFailed
    } else {
        Reason::StartFailed
    }
}

/// Starts a host, asks it for its source types and stops it. **Blocks** up to the host's 30 s start
/// timeout plus a 10 s request. Starts nothing when the host binary or OBS is missing.
pub fn scan() -> Scan {
    let exe = host_path();
    if !exe.exists() {
        return Scan::not_found(
            Reason::HostMissing,
            format!("ferrous-obs-host is missing ({})", exe.display()),
        );
    }
    if obs_dir().is_none() {
        return Scan::not_found(
            Reason::ObsMissing,
            "OBS Studio isn't installed (or set FERROUS_OBS_DIR)",
        );
    }
    let host = match Host::spawn(None) {
        Ok(host) => host,
        Err(e) => {
            let message = format!("{e:#}");
            return Scan::error(classify(&message, false), message);
        }
    };
    match host.list() {
        Ok((inputs, _filters)) => Scan::ready(Some(host.version()), inputs),
        Err(e) => {
            let message = format!("{e:#}");
            Scan::error(classify(&message, true), message)
        }
    }
}

#[derive(Default)]
struct Slot {
    last: Option<Snapshot>,
    scanning: bool,
    /// Bumped by `invalidate`; a scan that started under an older one is returned but not cached.
    epoch: u64,
}

/// The cache. One per process in practice ([`source_types`]); a value so tests can have their own.
#[derive(Default)]
pub struct TypesCache {
    slot: Mutex<Slot>,
}

/// Clears `scanning` however the scan ends (a panic included), so one failure cannot wedge the cache
/// in `Starting` forever.
struct Scanning<'a>(&'a TypesCache);

impl Drop for Scanning<'_> {
    fn drop(&mut self) {
        self.0.slot.lock().scanning = false;
    }
}

impl TypesCache {
    pub fn new() -> TypesCache {
        TypesCache::default()
    }

    /// Drops the cached result. The next [`TypesCache::get`] scans again (and blocks its caller).
    pub fn invalidate(&self) {
        let mut slot = self.slot.lock();
        slot.last = None;
        slot.epoch += 1;
    }

    /// The cached snapshot, or the result of `scan` when there is none (or it expired).
    ///
    /// `now` is the clock for expiry, a parameter so tests do not sleep.
    pub fn get(&self, now: Instant, scan: impl FnOnce() -> Scan) -> Snapshot {
        let epoch;
        {
            let mut slot = self.slot.lock();
            if slot.scanning {
                return Snapshot {
                    scan: Scan::starting(slot.last.as_ref().map(|s| &s.scan)),
                    at: now,
                };
            }
            if let Some(last) = &slot.last {
                let fresh = match last.scan.state {
                    HostState::Error => now.saturating_duration_since(last.at) < ERROR_TTL,
                    _ => true,
                };
                if fresh {
                    return last.clone();
                }
            }
            slot.scanning = true;
            epoch = slot.epoch;
        }
        let guard = Scanning(self);
        let result = scan();
        let snapshot = Snapshot {
            scan: result,
            at: now,
        };
        {
            let mut slot = self.slot.lock();
            let cacheable = matches!(snapshot.scan.state, HostState::Ready | HostState::Error);
            if cacheable && slot.epoch == epoch {
                slot.last = Some(snapshot.clone());
            }
        }
        drop(guard);
        snapshot
    }
}

static CACHE: LazyLock<TypesCache> = LazyLock::new(TypesCache::new);

/// The process-wide cached scan. **Blocks** when there is nothing cached; call from a worker.
pub fn source_types() -> Snapshot {
    CACHE.get(Instant::now(), scan)
}

/// Forgets the cached scan; the next [`source_types`] re-scans. Cheap and non-blocking.
pub fn refresh_source_types() {
    CACHE.invalidate();
}

#[cfg(test)]
mod tests {
    //! Unverified here: written without a compiler. They use no host and no clock sleeps.
    use super::*;
    use std::cell::Cell;

    fn ty(id: &str, name: &str, video: bool) -> TypeInfo {
        TypeInfo {
            id: id.into(),
            name: name.into(),
            video,
            audio: !video,
            output_flags: if video { 1 } else { 2 },
        }
    }

    #[test]
    fn an_empty_list_is_ready_with_no_types() {
        let scan = Scan::ready(Some("30.2.3".into()), Vec::new());
        assert_eq!(scan.state, HostState::Ready);
        assert!(scan.types.is_empty());
        assert!(!scan.truncated);
        assert_eq!(scan.version.as_deref(), Some("30.2.3"));
    }

    #[test]
    fn video_types_sort_first_then_by_name_ignoring_case() {
        let (types, _) = normalise(vec![
            ty("z_audio", "Audio Input", false),
            ty("b", "browser_source", true),
            ty("a", "Color Source", true),
        ]);
        let ids: Vec<&str> = types.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["b", "a", "z_audio"]);
    }

    #[test]
    fn two_types_with_one_name_are_both_kept_and_marked() {
        let (types, _) = normalise(vec![
            ty("browser_source", "Browser", true),
            ty("browser_source_v2", "browser", true),
            ty("color", "Color", true),
        ]);
        assert_eq!(types.len(), 3);
        assert!(types[0].duplicate_name && types[1].duplicate_name);
        assert!(!types[2].duplicate_name);
    }

    #[test]
    fn a_repeated_or_empty_id_is_dropped() {
        let (types, _) = normalise(vec![
            ty("a", "First", true),
            ty("a", "Second", true),
            ty("", "No id", true),
            ty("  ", "Blank id", true),
        ]);
        assert_eq!(types.len(), 1);
        assert_eq!(types[0].name, "First");
    }

    #[test]
    fn a_blank_name_falls_back_to_the_id() {
        let (types, _) = normalise(vec![ty("some_id", "  ", true)]);
        assert_eq!(types[0].name, "some_id");
    }

    #[test]
    fn the_list_is_capped_and_says_so() {
        let many: Vec<TypeInfo> = (0..MAX_SOURCE_TYPES + 5)
            .map(|i| ty(&format!("t{i:04}"), &format!("Type {i:04}"), true))
            .collect();
        let (types, truncated) = normalise(many);
        assert_eq!(types.len(), MAX_SOURCE_TYPES);
        assert!(truncated);
    }

    #[test]
    fn errors_are_classified_by_their_text() {
        assert_eq!(
            classify(
                "OBS plugin host: libobs 29.1 isn't supported (OBS 30 to 32 are)",
                false
            ),
            Reason::UnsupportedObs
        );
        assert_eq!(
            classify("the OBS plugin host didn't answer", false),
            Reason::Timeout
        );
        assert_eq!(
            classify("bad command: unknown variant", true),
            Reason::ListFailed
        );
        assert_eq!(classify("loading obs.dll", false), Reason::StartFailed);
    }

    #[test]
    fn a_ready_scan_is_cached_and_not_repeated() {
        let cache = TypesCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        let scan = || {
            calls.set(calls.get() + 1);
            Scan::ready(None, vec![ty("a", "A", true)])
        };
        assert_eq!(cache.get(now, scan).scan.state, HostState::Ready);
        assert_eq!(cache.get(now, scan).scan.types.len(), 1);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn refresh_forces_one_new_scan() {
        let cache = TypesCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        let scan = || {
            calls.set(calls.get() + 1);
            Scan::ready(None, Vec::new())
        };
        cache.get(now, scan);
        cache.invalidate();
        cache.get(now, scan);
        cache.get(now, scan);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_failed_scan_is_remembered_for_the_ttl_then_retried() {
        let cache = TypesCache::new();
        let calls = Cell::new(0);
        let t0 = Instant::now();
        let fail = || {
            calls.set(calls.get() + 1);
            Scan::error(Reason::StartFailed, "boom")
        };
        cache.get(t0, fail);
        cache.get(t0 + Duration::from_secs(29), fail);
        assert_eq!(calls.get(), 1);
        cache.get(t0 + ERROR_TTL + Duration::from_secs(1), fail);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_missing_host_is_never_cached() {
        let cache = TypesCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        let missing = || {
            calls.set(calls.get() + 1);
            Scan::not_found(Reason::HostMissing, "gone")
        };
        cache.get(now, missing);
        cache.get(now, missing);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_caller_during_a_scan_gets_starting_and_the_old_types() {
        let cache = TypesCache::new();
        let now = Instant::now();
        cache.get(now, || {
            Scan::ready(Some("30.0".into()), vec![ty("a", "A", true)])
        });
        cache.invalidate();
        // Re-scan; from inside it a second caller must not start another host.
        let inner = cache.get(now, || {
            let during = cache.get(now, || panic!("a second scan must not start"));
            assert_eq!(during.scan.state, HostState::Starting);
            Scan::ready(None, Vec::new())
        });
        assert_eq!(inner.scan.state, HostState::Ready);
    }

    #[test]
    fn a_panicking_scan_does_not_wedge_the_cache() {
        let cache = TypesCache::new();
        let now = Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.get(now, || panic!("scan failed"));
        }));
        assert!(result.is_err());
        let after = cache.get(now, || Scan::ready(None, Vec::new()));
        assert_eq!(after.scan.state, HostState::Ready);
    }

    #[test]
    fn a_scan_invalidated_while_running_is_not_cached() {
        let cache = TypesCache::new();
        let calls = Cell::new(0);
        let now = Instant::now();
        cache.get(now, || {
            cache.invalidate();
            calls.set(calls.get() + 1);
            Scan::ready(None, Vec::new())
        });
        cache.get(now, || {
            calls.set(calls.get() + 1);
            Scan::ready(None, Vec::new())
        });
        assert_eq!(calls.get(), 2);
    }
}
