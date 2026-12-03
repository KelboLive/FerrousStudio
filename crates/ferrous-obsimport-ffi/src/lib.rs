//! `ferrous-obsimport-ffi`: the "Import from OBS" service for the Qt shell.
//!
//! A thin C ABI over `ferrous_core::import_obs`: find an OBS installation, import a scene
//! collection into a Ferrous `SceneCollection` with a report of what was mapped and what was not,
//! and apply an OBS profile to a settings document. Every call is file I/O and JSON; call them from
//! a worker thread (see the README for the bounds).
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_OBSIMPORT_E_*` code
//! with the reason in `ferrous_obsimport_last_error()`. Strings out are Rust-owned and freed with
//! `ferrous_obsimport_string_free`. Strings in are non-empty NUL-terminated UTF-8. No panic crosses
//! the ABI. A stream key is never read, returned, or logged.

#![allow(clippy::missing_safety_doc)]

mod error;
pub mod ops;
mod report;
mod strings;

use std::ffi::{c_char, CStr, CString};
use std::path::Path;

use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousObsimportCode, FERROUS_OBSIMPORT_ABI_VERSION, FERROUS_OBSIMPORT_E_FORMAT,
    FERROUS_OBSIMPORT_E_INVALID, FERROUS_OBSIMPORT_E_IO, FERROUS_OBSIMPORT_E_NOT_FOUND,
    FERROUS_OBSIMPORT_E_PANIC, FERROUS_OBSIMPORT_E_TOO_LARGE, FERROUS_OBSIMPORT_OK,
};

const VERSION_STRING: &CStr = c"ferrous-obsimport-ffi 1.0.0 (schema ferrous.obsimport/1)";

/// ABI generation, `major << 16 | minor` (0x00010000). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_obsimport_abi_version() -> u32 {
    guard_value(0, || FERROUS_OBSIMPORT_ABI_VERSION)
}

/// Static version text. Do not free.
#[no_mangle]
pub extern "C" fn ferrous_obsimport_version_string() -> *const c_char {
    VERSION_STRING.as_ptr()
}

/// The calling thread's most recent error message, or NULL. Rust-owned: valid until the next call
/// on this thread, do not free. A successful call does NOT clear it.
#[no_mangle]
pub extern "C" fn ferrous_obsimport_last_error() -> *const c_char {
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

/// Frees a string returned through an `out` parameter. NULL is ignored.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obsimport_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// Every call that returns a string checks its `out` before doing any work.
fn need_out(out: *mut *mut c_char) -> Result<(), FerrousObsimportCode> {
    if out.is_null() {
        Err(fail(FERROUS_OBSIMPORT_E_INVALID, "out pointer is null"))
    } else {
        Ok(())
    }
}

fn finish(out: *mut *mut c_char, r: Result<serde_json::Value, ops::Fail>) -> FerrousObsimportCode {
    match r {
        // SAFETY: `out` is checked by `write_string`.
        Ok(v) => unsafe { write_string(out, &v.to_string()) },
        Err((code, msg)) => fail(code, msg),
    }
}

/// Looks for OBS Studio's data folder and lists its scene collections and profiles:
/// `{"found":bool,"install":{"root","profiles":[{name,path}],"scenes":[{name,path}]}|null}`.
/// No OBS installed is `found:false` with a return code of 0, not an error.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_detect_json(out: *mut *mut c_char) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        finish(out, Ok(ops::detect()))
    })
}

/// Like `ferrous_obs_detect_json` for an explicit OBS data folder (the one that contains `basic`),
/// for portable installs. A folder that does not exist or is not an OBS folder is `found:false`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_scan_json(
    root_path: *const c_char,
    out: *mut *mut c_char,
) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        // SAFETY: forwarded contract.
        let p = match unsafe { input_str(root_path) } {
            Ok(p) => p,
            Err(c) => return c,
        };
        finish(out, Ok(ops::scan(Path::new(p))))
    })
}

/// Imports an OBS scene collection file (at most 64 MiB). On success `out` holds
/// `{"schema":"ferrous.obsimport/1","collection":{...},"report":{...}}`: `collection` is exactly
/// what `ferrous_engine_set_collection` accepts; `report` is described in the README.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_import_file(
    path: *const c_char,
    out: *mut *mut c_char,
) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        // SAFETY: forwarded contract.
        let p = match unsafe { input_str(path) } {
            Ok(p) => p,
            Err(c) => return c,
        };
        finish(out, ops::import_path(Path::new(p)))
    })
}

/// Like `ferrous_obs_import_file` for scene collection JSON already in memory (at most 64 MiB).
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_import_json(
    text: *const c_char,
    out: *mut *mut c_char,
) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        // SAFETY: forwarded contract.
        let t = match unsafe { input_str(text) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        finish(out, ops::import_text(t))
    })
}

/// Applies an OBS profile folder (the one holding `basic.ini`) to the default settings and returns
/// `{"settings":{...whole Settings document...},"applied":[...],"warnings":[...]}`.
///
/// The OBS stream key is never read: it cannot appear in the result, in a warning, or in a log.
/// Use `ferrous_obs_apply_profile_onto` to keep the user's current settings (and their key).
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_apply_profile(
    dir_path: *const c_char,
    out: *mut *mut c_char,
) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        // SAFETY: forwarded contract.
        let d = match unsafe { input_str(dir_path) } {
            Ok(d) => d,
            Err(c) => return c,
        };
        finish(out, ops::apply_profile_onto(Path::new(d), None))
    })
}

/// Like `ferrous_obs_apply_profile`, starting from `settings_json` (a whole settings document, at
/// most 4 MiB) instead of the defaults, so everything the profile does not set stays as it is and
/// the result can be applied as it stands. The document's own stream key stays inside
/// `settings` only.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_apply_profile_onto(
    dir_path: *const c_char,
    settings_json: *const c_char,
    out: *mut *mut c_char,
) -> FerrousObsimportCode {
    guard(|| {
        if let Err(c) = need_out(out) {
            return c;
        }
        // SAFETY: forwarded contract.
        let (d, s) = match unsafe { (input_str(dir_path), input_str(settings_json)) } {
            (Ok(d), Ok(s)) => (d, s),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        finish(out, ops::apply_profile_onto(Path::new(d), Some(s)))
    })
}
