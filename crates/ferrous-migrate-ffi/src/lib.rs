//! `ferrous-migrate-ffi`: discovery and conversion of an existing egui profile into what the Qt
//! shell can apply.
//!
//! **Read-only.** Nothing here writes, renames or deletes a file, and nothing calls
//! `ferrous_core::paths::config_dir()` or `Library::open` (both create folders and move legacy
//! files). The legacy files are read once, bounded to 32 MiB and required to be UTF-8, and the
//! results are plain JSON in the current shapes. The shell applies them through the engine
//! (`ferrous_engine_apply_settings_async`, `ferrous_engine_set_collection`) and records that the
//! migration happened; this crate has no state to record it in.
//!
//! **Deterministic.** The same legacy bytes produce the same output bytes: no clocks, no random
//! ids, sorted report lists. Only `ferrous_migrate_discover_json` reports file times.
//!
//! **Secrets.** `ferrous_migrate_settings_json` and `ferrous_migrate_collection_json` return the
//! full data to apply, secrets included (stream key, destination keys, remote password, Link PINs);
//! treat them like the settings file itself. `ferrous_migrate_plan_json` and the reports never
//! contain a secret value, only paths and `"redacted"`.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_MIGRATE_E_*` code with
//! the reason in `ferrous_migrate_last_error()`. Strings out are Rust-owned and freed with
//! `ferrous_migrate_string_free`. Strings in are non-empty NUL-terminated UTF-8, except path
//! arguments, where null or empty means "the active profile / collection". No panic crosses the ABI.

#![allow(clippy::missing_safety_doc)]

mod collection;
mod error;
mod io;
mod layout;
mod plan;
mod repair;
mod ron;
mod settings;
mod strings;

#[cfg(test)]
mod tests;

use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;

use error::*;
use strings::write_string;

pub use error::{
    FerrousMigrateCode, FERROUS_MIGRATE_ABI_VERSION, FERROUS_MIGRATE_E_CORRUPT,
    FERROUS_MIGRATE_E_INVALID, FERROUS_MIGRATE_E_IO, FERROUS_MIGRATE_E_NOT_FOUND,
    FERROUS_MIGRATE_E_PANIC, FERROUS_MIGRATE_E_TOO_LARGE, FERROUS_MIGRATE_E_VERSION,
    FERROUS_MIGRATE_OK,
};

static VERSION_STRING: &str = concat!("ferrous-migrate-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn nul_out(out: *mut *mut c_char) -> Result<(), FerrousMigrateCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_MIGRATE_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

/// A path argument: null or empty is `None` (the active one).
fn opt_path(p: *const c_char) -> Result<Option<PathBuf>, FerrousMigrateCode> {
    if p.is_null() {
        return Ok(None);
    }
    // SAFETY: the caller passes a NUL-terminated string valid for the call.
    match unsafe { CStr::from_ptr(p) }.to_str() {
        Ok("") => Ok(None),
        Ok(s) => Ok(Some(PathBuf::from(s))),
        Err(_) => Err(fail(FERROUS_MIGRATE_E_INVALID, "path is not valid UTF-8")),
    }
}

fn emit(out: *mut *mut c_char, r: Result<serde_json::Value, plan::Fail>) -> FerrousMigrateCode {
    match r {
        // SAFETY: out was checked by `nul_out`.
        Ok(v) => unsafe { write_string(out, &v.to_string()) },
        Err(plan::Fail(code, msg)) => fail(code, msg),
    }
}

/// ABI generation, `major << 16 | minor` (`0x00010000`). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_migrate_abi_version() -> u32 {
    guard_value(0, || FERROUS_MIGRATE_ABI_VERSION)
}

/// A static, NUL-terminated UTF-8 version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_migrate_version_string() -> *const c_char {
    guard_value(std::ptr::null(), || VERSION_STRING.as_ptr().cast())
}

/// The calling thread's most recent error message, or null. Valid until the next
/// `ferrous_migrate_*` call on this thread; do not free it. A successful call does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_migrate_last_error() -> *const c_char {
    thread_local! {
        static HOLD: std::cell::RefCell<Option<CString>> = const { std::cell::RefCell::new(None) };
    }
    guard_value(std::ptr::null(), || {
        HOLD.with(|h| {
            let c = last_error_message().and_then(|m| CString::new(m.replace('\0', " ")).ok());
            *h.borrow_mut() = c;
            h.borrow().as_ref().map_or(std::ptr::null(), |c| c.as_ptr())
        })
    })
}

/// Frees a string returned through an `out` parameter. Null is allowed.
///
/// # Safety
/// `s` must be null or a pointer this library returned and the caller has not freed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// What exists in the standard legacy locations (`ferrous.migrate.discovery/1`): the config folder,
/// `active.json`, every profile (`settings`), every scene collection, and each profile's dock
/// layout, with path, size, modified time and `parse`: `"ok"`, `"invalid"` or `"missing"`. A
/// missing file or folder is a normal result. Nothing is created or moved.
///
/// # Safety
/// `out_json` must be writable. Free the result with `ferrous_migrate_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_discover_json(
    out_json: *mut *mut c_char,
) -> FerrousMigrateCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        emit(out_json, Ok(plan::discover(&io::config_dir())))
    })
}

/// The consent plan (`ferrous.migrate.plan/1`) for the settings and collection at the given paths
/// (null or empty: the active profile and collection, found as the egui shell finds them). Counts,
/// fields that gain a default, fields dropped, skipped sources, docks that map, redacted secrets,
/// warnings and `blocking` problems. Returns 0 even when something blocks (`can_apply: false`) so
/// the dialog can say why; no secret value appears.
///
/// # Safety
/// Paths must be null or NUL-terminated; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_plan_json(
    settings_path: *const c_char,
    collection_path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMigrateCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        let (s, c) = match (opt_path(settings_path), opt_path(collection_path)) {
            (Ok(s), Ok(c)) => (s, c),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        emit(out_json, Ok(plan::plan(s, c, &io::config_dir())))
    })
}

/// The full current `Settings` JSON for the legacy profile at `path` (null or empty: the active
/// profile), plus a conversion report (`ferrous.migrate.settings/1`: `{ legacy, settings, report }`).
/// Unknown fields are dropped and listed by path, missing fields take current defaults, wrong-typed
/// values fall back to their default, and a file saved by a newer Ferrous is refused with
/// `FERROUS_MIGRATE_E_VERSION`. The result contains secrets.
///
/// # Safety
/// `path` must be null or NUL-terminated; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_settings_json(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMigrateCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        match opt_path(path) {
            Ok(p) => emit(out_json, plan::convert_settings(p, &io::config_dir())),
            Err(c) => c,
        }
    })
}

/// The current `SceneCollection` JSON for the legacy collection at `path` (null or empty: the
/// active one), plus a report (`ferrous.migrate.collection/1`: `{ legacy, collection, report }`).
/// Source ids are preserved. Unsupported source kinds and malformed items are skipped and listed in
/// `report.skipped_sources`; clones of a skipped source are skipped with it.
///
/// # Safety
/// `path` must be null or NUL-terminated; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_collection_json(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMigrateCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        match opt_path(path) {
            Ok(p) => emit(out_json, plan::convert_collection(p, &io::config_dir())),
            Err(c) => c,
        }
    })
}

/// A neutral `ferrous.layout.plan/1` for the dock layout of the profile at `path` (a profile JSON;
/// null or empty: the active profile) or of a bare RON file: docks open or closed, tab groups,
/// split shares, floating rectangles, the simple-mode flag, keyed by stable dock ids. An
/// unparseable or missing layout returns the documented default arrangement with a warning.
///
/// # Safety
/// `path` must be null or NUL-terminated; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_migrate_layout_json(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMigrateCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        match opt_path(path) {
            Ok(p) => emit(out_json, plan::convert_layout(p, &io::config_dir())),
            Err(c) => c,
        }
    })
}
