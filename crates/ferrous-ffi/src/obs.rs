//! OBS plugin source types for the shell's Add Source picker.
//!
//! | Call | Answers |
//! |---|---|
//! | [`ferrous_obs_source_types_json`] | the host state, libobs version and the plugin source types |
//! | [`ferrous_obs_source_types_refresh`] | forget the cached list; the next `_json` call re-scans |
//!
//! The list comes from a real `ferrous-obs-host` start (libobs plus every plugin module), the only
//! truthful answer to "which types exist": a directory listing would name DLLs that register
//! nothing. That is slow, so:
//!
//! ## Threading
//! `ferrous_obs_source_types_json` **blocks the calling thread** for as long as a scan takes when
//! nothing is cached (up to the host's 30 s start timeout plus a 10 s request, longer than any UI
//! thread may wait). Call it from a worker, never from the GUI thread and never at launch. While one
//! thread is scanning, a call from another thread returns at once with `state: "starting"` and the
//! previous types. No thread is created here.
//!
//! The calls read no engine state; the handle is only validated, so a shell may open the picker
//! before `FERROUS_EV_ENGINE_STARTED`.
//!
//! ## Ownership
//! The `char**` result is Rust-allocated UTF-8; free it with [`crate::ferrous_string_free`]. A null
//! `out` is `FERROUS_E_INVALID` and writes nothing.
//!
//! **Unverified here:** written without a compiler or a run.

use std::ffi::c_char;
use std::path::Path;
use std::time::Instant;

use ferrous_obs::Snapshot;
use serde_json::{json, Value};

use crate::engine::{as_ref, FerrousEngine};
use crate::error::{begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_OK};
use crate::strings::write_string;

/// The JSON for one snapshot. `host_path`/`obs_dir` are passed in (not read here) so the shape is
/// testable without touching the machine.
fn snapshot_json(
    snapshot: &Snapshot,
    host_path: &Path,
    obs_dir: Option<&Path>,
    now: Instant,
) -> Value {
    let scan = &snapshot.scan;
    let types: Vec<Value> = scan
        .types
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "video": t.video,
                "audio": t.audio,
                "output_flags": t.output_flags,
                "duplicate_name": t.duplicate_name,
            })
        })
        .collect();
    json!({
        "state": scan.state.as_str(),
        "reason": scan.reason.map(|r| r.as_str()),
        "message": scan.message,
        "host": { "path": host_path.display().to_string(), "present": host_path.exists() },
        "obs": {
            "dir": obs_dir.map(|d| d.display().to_string()),
            "found": obs_dir.is_some(),
            "version": scan.version,
        },
        "count": types.len(),
        "limit": ferrous_obs::MAX_SOURCE_TYPES,
        "truncated": scan.truncated,
        "types": types,
        "age_ms": now.saturating_duration_since(snapshot.at).as_millis() as u64,
    })
}

/// The OBS plugin source types, as
/// `{"state","reason","message","host":{"path","present"},"obs":{"dir","found","version"},
/// "count","limit":512,"truncated","types":[{"id","name","video","audio","output_flags",
/// "duplicate_name"}],"age_ms"}`.
///
/// `state` is `not_found` (no host binary or no OBS install; `reason` says which: `host_missing`,
/// `obs_missing`), `starting` (another thread is scanning; `types` is the previous list), `ready`, or
/// `error` (`reason`: `unsupported_obs`, `start_failed`, `timeout`, `list_failed`; `message` is the
/// host's text). `types` is sorted video-first by display name; `duplicate_name` marks types that
/// share a name. A `ready` list is cached until [`ferrous_obs_source_types_refresh`]; an `error` is
/// remembered for 30 s; `not_found` is never cached.
///
/// **Blocks** while it scans; call from a worker thread. See the module documentation.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_source_types_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        if let Err(code) = unsafe { as_ref(handle) } {
            return code;
        }
        if out.is_null() {
            set_last_error("null output string pointer");
            return crate::error::FERROUS_E_INVALID;
        }
        let snapshot = ferrous_obs::source_types();
        let host = ferrous_obs::host_path();
        let obs = ferrous_obs::obs_dir();
        let value = snapshot_json(&snapshot, &host, obs.as_deref(), Instant::now());
        match serde_json::to_string(&value) {
            // SAFETY: `out` is non-null and writable per the entry point's contract.
            Ok(text) => unsafe { write_string(out, &text) },
            Err(error) => {
                set_last_error(format!("could not serialise the OBS source types: {error}"));
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Forgets the cached type list. Cheap and non-blocking; the **next**
/// [`ferrous_obs_source_types_json`] call starts a host and re-scans (and blocks its caller).
///
/// # Safety
/// `handle` must be null or live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_source_types_refresh(
    handle: *mut FerrousEngine,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        if let Err(code) = unsafe { as_ref(handle) } {
            return code;
        }
        ferrous_obs::refresh_source_types();
        FERROUS_OK
    })
}

#[cfg(test)]
mod tests {
    //! Unverified here: written without a compiler.
    use super::*;
    use ferrous_obs::{HostState as State, Reason, Scan, TypeInfo};
    use std::path::PathBuf;

    fn snap(scan: Scan) -> Snapshot {
        Snapshot {
            scan,
            at: Instant::now(),
        }
    }

    fn type_info(id: &str, name: &str) -> TypeInfo {
        TypeInfo {
            id: id.into(),
            name: name.into(),
            video: true,
            audio: false,
            output_flags: 1,
        }
    }

    #[test]
    fn a_ready_list_has_the_documented_shape() {
        let scan = Scan::ready(
            Some("30.2.3".into()),
            vec![type_info("color_source_v3", "Color Source")],
        );
        let json = snapshot_json(
            &snap(scan),
            Path::new("host.exe"),
            Some(&PathBuf::from("C:/obs")),
            Instant::now(),
        );
        assert_eq!(json["state"], "ready");
        assert!(json["reason"].is_null() && json["message"].is_null());
        assert_eq!(json["obs"]["version"], "30.2.3");
        assert_eq!(json["obs"]["found"], true);
        assert_eq!(json["count"], 1);
        assert_eq!(json["limit"], 512);
        assert_eq!(json["truncated"], false);
        let t = &json["types"][0];
        assert_eq!(t["id"], "color_source_v3");
        assert_eq!(t["video"], true);
        assert_eq!(t["audio"], false);
        assert_eq!(t["output_flags"], 1);
        assert_eq!(t["duplicate_name"], false);
    }

    #[test]
    fn an_empty_ready_list_is_zero_types_not_an_error() {
        let json = snapshot_json(
            &snap(Scan::ready(Some("31.0.0".into()), Vec::new())),
            Path::new("host.exe"),
            None,
            Instant::now(),
        );
        assert_eq!(json["state"], "ready");
        assert_eq!(json["count"], 0);
        assert_eq!(json["types"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn a_missing_host_names_the_reason_and_carries_no_types() {
        let json = snapshot_json(
            &snap(Scan::not_found(
                Reason::HostMissing,
                "ferrous-obs-host is missing (x)",
            )),
            Path::new("definitely/not/here.exe"),
            None,
            Instant::now(),
        );
        assert_eq!(json["state"], "not_found");
        assert_eq!(json["reason"], "host_missing");
        assert_eq!(json["host"]["present"], false);
        assert_eq!(json["obs"]["found"], false);
        assert_eq!(json["count"], 0);
    }

    #[test]
    fn an_error_carries_the_hosts_text() {
        let json = snapshot_json(
            &snap(Scan::error(
                Reason::UnsupportedObs,
                "libobs 29.1 isn't supported",
            )),
            Path::new("host.exe"),
            None,
            Instant::now(),
        );
        assert_eq!(json["state"], "error");
        assert_eq!(json["reason"], "unsupported_obs");
        assert_eq!(json["message"], "libobs 29.1 isn't supported");
    }

    #[test]
    fn duplicate_names_are_marked_and_both_listed() {
        let scan = Scan::ready(
            None,
            vec![type_info("a", "Browser"), type_info("b", "Browser")],
        );
        let json = snapshot_json(&snap(scan), Path::new("h"), None, Instant::now());
        assert_eq!(json["count"], 2);
        assert_eq!(json["types"][0]["duplicate_name"], true);
        assert_eq!(json["types"][1]["duplicate_name"], true);
    }

    #[test]
    fn state_strings_are_the_contract() {
        assert_eq!(State::NotFound.as_str(), "not_found");
        assert_eq!(State::Starting.as_str(), "starting");
        assert_eq!(State::Ready.as_str(), "ready");
        assert_eq!(State::Error.as_str(), "error");
    }

    #[test]
    fn null_arguments_are_invalid_and_write_nothing() {
        let mut out: *mut c_char = std::ptr::null_mut();
        // SAFETY: a null handle is the case under test; `out` is writable.
        let code = unsafe { ferrous_obs_source_types_json(std::ptr::null_mut(), &mut out) };
        assert_eq!(code, crate::error::FERROUS_E_INVALID);
        assert!(out.is_null());
        // SAFETY: a null handle is the case under test.
        let code = unsafe { ferrous_obs_source_types_refresh(std::ptr::null_mut()) };
        assert_eq!(code, crate::error::FERROUS_E_INVALID);
    }
}
