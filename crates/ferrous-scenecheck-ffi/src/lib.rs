//! `ferrous-scenecheck-ffi`: the scene collection doctor. Validates a `SceneCollection` (as JSON)
//! and applies only safe repairs that the caller asks for by name.
//!
//! * `ferrous_scenecheck_json(collection, options, &out)` lists findings: a stable `code`, a
//!   severity, a `path` such as `scenes[1].items[3]`, a message, and, when a repair exists, the
//!   repair `{ kind, label }`.
//! * `ferrous_scenecheck_fix_json(collection, finding_ids, options, &out)` applies the repairs for
//!   the findings named in `finding_ids` and returns the collection with what was applied and what
//!   was skipped. There is no "fix everything": the caller names each finding.
//!
//! Ids are never changed: vertical placements, clones, templates and hotkeys refer to them. The only
//! file access is the opt-in `check_paths` option, which stats (never reads, opens or writes) the
//! media, image and LUT paths in the collection. No engine, no rendering, no network, no clock.
//!
//! Conventions: functions return 0 or a negative `FERROUS_SCENECHECK_E_*` code with the reason in
//! `ferrous_scenecheck_last_error()` (a later success does not clear it). Strings out are Rust-owned
//! and freed with `ferrous_scenecheck_string_free`. Strings in are NUL-terminated UTF-8 and bounded.

#![allow(clippy::missing_safety_doc)]

mod check;
mod error;
mod fix;
mod strings;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;

use check::{check, Options, MAX_FINDINGS};
use error::*;
use serde_json::{json, Value};
use strings::{input_str, write_string};

pub use error::{
    FerrousScenecheckCode, FERROUS_SCENECHECK_ABI_VERSION, FERROUS_SCENECHECK_E_INVALID,
    FERROUS_SCENECHECK_E_MALFORMED, FERROUS_SCENECHECK_E_PANIC, FERROUS_SCENECHECK_E_TOO_LARGE,
    FERROUS_SCENECHECK_OK,
};

static VERSION_STRING: &str = concat!("ferrous-scenecheck-ffi ", env!("CARGO_PKG_VERSION"), "\0");

/// Size limits (bytes).
pub(crate) const MAX_COLLECTION: usize = 16 * 1024 * 1024;
pub(crate) const MAX_OPTIONS: usize = 64 * 1024;
pub(crate) const MAX_IDS: usize = 1024 * 1024;

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousScenecheckCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_SCENECHECK_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

/// A required, non-empty UTF-8 argument of at most `max` bytes.
unsafe fn arg<'a>(
    ptr: *const c_char,
    what: &str,
    max: usize,
) -> Result<&'a str, FerrousScenecheckCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, max) }?;
    if s.trim().is_empty() {
        return Err(fail(
            FERROUS_SCENECHECK_E_INVALID,
            format!("{what} is empty"),
        ));
    }
    Ok(s)
}

/// The options: null or blank means the defaults.
unsafe fn options(ptr: *const c_char) -> Result<Options, FerrousScenecheckCode> {
    let text = if ptr.is_null() {
        None
    } else {
        // SAFETY: caller contract.
        Some(unsafe { input_str(ptr, "options", MAX_OPTIONS) }?)
    };
    Options::parse(text).map_err(|e| fail(FERROUS_SCENECHECK_E_INVALID, e))
}

fn collection(text: &str) -> Result<Value, FerrousScenecheckCode> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        fail(
            FERROUS_SCENECHECK_E_MALFORMED,
            format!("the collection is not valid JSON: {e}"),
        )
    })?;
    if !v.get("scenes").is_some_and(Value::is_array) {
        return Err(fail(
            FERROUS_SCENECHECK_E_MALFORMED,
            "the collection has no \"scenes\" list",
        ));
    }
    Ok(v)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_scenecheck_abi_version() -> u32 {
    guard_value(0, || FERROUS_SCENECHECK_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_scenecheck_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_scenecheck_last_error() -> *const c_char {
    thread_local! {
        static HOLD: RefCell<Option<std::ffi::CString>> = const { RefCell::new(None) };
    }
    guard_value(std::ptr::null(), || match last_error_message() {
        Some(m) => HOLD.with(|h| {
            let c = std::ffi::CString::new(m.replace('\0', "")).unwrap_or_default();
            let p = c.as_ptr();
            *h.borrow_mut() = Some(c);
            p
        }),
        None => std::ptr::null(),
    })
}

/// Frees a string returned by this library. Null is allowed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scenecheck_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// Checks a scene collection (the `SceneCollection` JSON the app saves, at most 16 MiB).
///
/// `options_json` is null, blank, or an object with `supported_kinds` (an array of source kind
/// tags such as `"display_capture"`, or null to skip the kind check) and `check_paths` (default
/// false). Any other key is `E_INVALID`. `check_paths` is the only filesystem access: it stats the
/// image, media-file and LUT paths named in the collection.
///
/// Returns `{ "ok", "findings": [ { "id", "code", "severity", "path", "message", "fix" } ],
/// "counts": { "error", "warn", "info" }, "truncated" }`. `ok` is true when there are no errors.
/// At most 10000 findings are listed (`truncated`); the counts are always exact. A problem inside a
/// well-formed collection is a finding, never an error code: `E_MALFORMED` is only for text that is
/// not JSON or has no `scenes` list.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scenecheck_json(
    collection_json: *const c_char,
    options_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousScenecheckCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(collection_json, "collection", MAX_COLLECTION) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let opts = match unsafe { options(options_json) } {
            Ok(o) => o,
            Err(c) => return c,
        };
        let c = match collection(text) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let report = check(&c, &opts, MAX_FINDINGS);
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &report.to_json().to_string()) }
    })
}

/// Applies the repairs for the findings named in `finding_ids_json` (a JSON array of finding ids,
/// at most 1 MiB), in that order, and returns `{ "collection", "applied": [ { "id", "kind", "path",
/// "detail" } ], "skipped": [ { "id", "reason" } ] }`.
///
/// Only findings that carry a `fix` can be applied: `rename_scene` (`Name (2)`, the next free
/// number), `fill_source_name`, `clamp_audio_tracks` (keeps tracks 1 to 6, track 1 if none),
/// `clamp_audio_monitor`, `reset_transform_value` (the one field, to its identity value),
/// `clamp_current` (to 0) and `remove_item` (a source nesting a scene that does not exist:
/// destructive, and only when its finding is named). An id that is not in the collection, has no
/// repair, or is named twice is skipped with a reason; nothing else happens. No id of a scene
/// item is ever changed, no other source is removed, and filters and vertical placements are never
/// touched. The `options_json` must be the one used for the check, so the finding ids match.
///
/// The collection comes back as compact JSON with keys sorted; anything this build does not know is
/// carried through unchanged.
#[no_mangle]
pub unsafe extern "C" fn ferrous_scenecheck_fix_json(
    collection_json: *const c_char,
    finding_ids_json: *const c_char,
    options_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousScenecheckCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(collection_json, "collection", MAX_COLLECTION) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let ids_text = match unsafe { arg(finding_ids_json, "finding ids", MAX_IDS) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let opts = match unsafe { options(options_json) } {
            Ok(o) => o,
            Err(c) => return c,
        };
        let ids: Vec<String> = match serde_json::from_str::<Vec<String>>(ids_text) {
            Ok(v) => v,
            Err(e) => {
                return fail(
                    FERROUS_SCENECHECK_E_INVALID,
                    format!("finding ids must be a JSON array of strings: {e}"),
                )
            }
        };
        let c = match collection(text) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let outcome = fix::fix(c, &ids, &opts);
        let doc = json!({
            "collection": outcome.collection,
            "applied": outcome.applied,
            "skipped": outcome.skipped,
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &doc.to_string()) }
    })
}
