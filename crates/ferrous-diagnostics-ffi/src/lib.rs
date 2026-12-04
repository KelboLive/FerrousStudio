//! `ferrous-diagnostics-ffi`: the support bundle behind Help > "Save diagnostics...".
//!
//! Two calls, one consent step between them:
//!
//! 1. `ferrous_diag_preview_json(config_json)` returns exactly what a bundle would contain (files,
//!    sizes, what was redacted, warnings) and writes nothing. The Qt dialog shows it.
//! 2. After the user agrees, `ferrous_diag_write_bundle(config_json)` writes the .zip locally and
//!    returns its absolute path. The shell reveals it in Explorer. **Nothing is ever uploaded**:
//!    this crate has no network code, and the user attaches the file themselves.
//!
//! The crate reads only the files the config names (settings, logs), the process environment (an
//! allow-list of FERROUS_* names) and the OS and architecture. It never touches the engine, a
//! device, a recording or the network. Secrets are removed by the config service's own redaction
//! (`ferrous_config_ffi::redact`), plus a final check that refuses to write if any known secret is
//! still present.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_DIAGNOSTICS_E_*`
//! code with the reason in `ferrous_diagnostics_last_error()`. Strings out are Rust-owned and freed
//! with `ferrous_diagnostics_string_free`. Strings in are non-empty NUL-terminated UTF-8. No panic
//! crosses the ABI. Error text never contains a setting value.

#![allow(clippy::missing_safety_doc)]

mod bundle;
mod clock;
mod config;
mod error;
mod scrub;
mod strings;

use std::ffi::{c_char, CString};
use std::time::SystemTime;

use bundle::{build, write_archive, Fail};
use clock::Utc;
use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousDiagnosticsCode, FERROUS_DIAGNOSTICS_ABI_VERSION, FERROUS_DIAGNOSTICS_E_EXISTS,
    FERROUS_DIAGNOSTICS_E_FORMAT, FERROUS_DIAGNOSTICS_E_INVALID, FERROUS_DIAGNOSTICS_E_IO,
    FERROUS_DIAGNOSTICS_E_NOT_FOUND, FERROUS_DIAGNOSTICS_E_PANIC, FERROUS_DIAGNOSTICS_E_TOO_LARGE,
    FERROUS_DIAGNOSTICS_E_UNSAFE, FERROUS_DIAGNOSTICS_OK,
};

static VERSION_STRING: &str = concat!("ferrous-diagnostics-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn run(config_json: *const c_char, out: *mut *mut c_char, write: bool) -> FerrousDiagnosticsCode {
    // SAFETY: `out` is checked for null by write_string/below; `config_json` by input_str.
    if out.is_null() {
        return fail(FERROUS_DIAGNOSTICS_E_INVALID, "null output string pointer");
    }
    unsafe { *out = std::ptr::null_mut() };
    let text = match unsafe { input_str(config_json) } {
        Ok(s) => s,
        Err(code) => return code,
    };
    let cfg = match config::parse(text) {
        Ok(c) => c,
        Err(m) => return fail(FERROUS_DIAGNOSTICS_E_INVALID, m),
    };
    let now = Utc::from_system(SystemTime::now());
    let built = match build(&cfg, now) {
        Ok(b) => b,
        Err(Fail { code, msg }) => return fail(code, msg),
    };
    let value = if write {
        match write_archive(&built, zip::CompressionMethod::Deflated) {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(Fail { code, msg }) => return fail(code, msg),
        }
    } else {
        built.preview_json().to_string()
    };
    unsafe { write_string(out, &value) }
}

/// ABI generation, `major << 16 | minor` (`0x00010000`). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_diagnostics_abi_version() -> u32 {
    guard_value(0, || FERROUS_DIAGNOSTICS_ABI_VERSION)
}

/// A static, NUL-terminated UTF-8 version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_diagnostics_version_string() -> *const c_char {
    guard_value(std::ptr::null(), || VERSION_STRING.as_ptr().cast())
}

/// The calling thread's most recent error message, or null. Valid until the next
/// `ferrous_diagnostics_*` call on this thread; do not free it. A successful call does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_diagnostics_last_error() -> *const c_char {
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

/// Frees a string returned by this library. Null is allowed.
///
/// # Safety
/// `s` must be null or a pointer this library returned and the caller has not freed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_diagnostics_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// Returns, as JSON in `*out_json`, exactly what `ferrous_diag_write_bundle` would write for the
/// same config: `{ "files": [ { "path", "bytes", "kind" } ], "redacted_fields": [...],
/// "total_bytes", "warnings": [...], "output_path", "max_archive_bytes" }`. Writes nothing and
/// creates no folder. `bytes` are uncompressed member sizes; the archive itself is smaller.
///
/// `config_json` is a JSON object, every key optional: `output_dir`, `settings_path` or
/// `settings_json`, `log_path`, `extra_log_paths`, `gpu`, `notes`, `versions`, `engine_running`,
/// `app_state`, `env_allow`, `max_log_bytes` (1024 to 4194304, default 2097152).
///
/// # Safety
/// `config_json` must be NUL-terminated UTF-8; `out_json` must be writable. Free the result with
/// `ferrous_diagnostics_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_diag_preview_json(
    config_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousDiagnosticsCode {
    guard(|| run(config_json, out_json, false))
}

/// Writes `diagnostics-YYYYMMDD-HHMMSS.zip` (UTC time) into `output_dir` (created if missing;
/// default: a `ferrous-diagnostics` folder in the system temp directory) and returns its absolute
/// path in `*out_path`. Never overwrites: an existing file gives `FERROUS_DIAGNOSTICS_E_EXISTS`
/// and is left alone. A failed write leaves no archive behind. Nothing is uploaded.
///
/// Call `ferrous_diag_preview_json` first and show it; write only after the user agrees.
///
/// # Safety
/// As `ferrous_diag_preview_json`. Free the path with `ferrous_diagnostics_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_diag_write_bundle(
    config_json: *const c_char,
    out_path: *mut *mut c_char,
) -> FerrousDiagnosticsCode {
    guard(|| run(config_json, out_path, true))
}

#[cfg(test)]
mod tests;
