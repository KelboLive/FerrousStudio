//! `ferrous-streamservices-ffi`: the streaming-service catalog, server/key validation and bitrate
//! ladder behind the Qt Setup wizard.
//!
//! * `services_json()` — Twitch, YouTube, Kick, TikTok LIVE (managed), Facebook Live and Custom,
//!   with ingest, protocol, key rules and bitrate caps (`ferrous.streamservices/1`).
//! * `build_json(...)` — the server, key and encoder numbers to apply to the stream settings, with
//!   warnings where a request was clamped.
//! * `validate_json(...)` — every problem in a server/key pair, as data, for inline checking.
//! * `ladder_json(...)` — a low/standard/high bitrate ladder for a resolution and frame rate.
//!
//! There is no network in here: it never resolves a name or connects (pre-flight owns
//! reachability). Every number in the catalog is documented or marked `advisory` (see the README).
//! Inputs are bounded and no panic crosses the ABI.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_STREAM_E_*` code with
//! the reason in `ferrous_stream_last_error()` (a later success does not clear it). Strings out are
//! Rust-owned and freed with `ferrous_stream_string_free`. Strings in are NUL-terminated UTF-8.

#![allow(clippy::missing_safety_doc)]

mod build;
mod catalog;
mod error;
mod ladder;
mod strings;
mod url;
mod validate;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;

use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousStreamCode, FERROUS_STREAM_ABI_VERSION, FERROUS_STREAM_E_INVALID,
    FERROUS_STREAM_E_MANAGED, FERROUS_STREAM_E_NEEDS_SERVER, FERROUS_STREAM_E_PANIC,
    FERROUS_STREAM_E_TOO_LARGE, FERROUS_STREAM_E_UNKNOWN_SERVICE, FERROUS_STREAM_E_VALIDATION,
    FERROUS_STREAM_OK,
};

static VERSION_STRING: &str = concat!(
    "ferrous-streamservices-ffi ",
    env!("CARGO_PKG_VERSION"),
    "\0"
);

/// Size limits for text arguments (bytes).
pub(crate) const MAX_ID_BYTES: usize = 64;
pub(crate) const MAX_SERVER_BYTES: usize = 2048;
pub(crate) const MAX_KEY_BYTES: usize = 4096;
pub(crate) const MAX_QUALITY_BYTES: usize = 32;

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousStreamCode> {
    if out.is_null() {
        return Err(fail(FERROUS_STREAM_E_INVALID, "null output string pointer"));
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
) -> Result<&'a str, FerrousStreamCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, max) }?;
    if s.trim().is_empty() {
        return Err(fail(FERROUS_STREAM_E_INVALID, format!("{what} is empty")));
    }
    Ok(s)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_stream_abi_version() -> u32 {
    guard_value(0, || FERROUS_STREAM_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_stream_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_stream_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_stream_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// The service catalog:
/// `{ "schema": "ferrous.streamservices/1", "services": [ { "id", "label", "protocol", "ingest_host",
/// "ingest_url_template", "key_hint", "key_looks_like", "key_max_len", "max_bitrate_kbps",
/// "supports_hevc", "supports_av1", "notes", ... } ] }` for `twitch`, `youtube`, `kick`, `tiktok`,
/// `facebook` and `custom`, in that order. `protocol` is `rtmp|rtmps|srt|whip|managed`; `tiktok` is
/// `managed` (no manual key; route to the TikTok dock). `cap_kind` says whether
/// `max_bitrate_kbps` is `documented`, `advisory` or `none`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_services_json(
    out_json: *mut *mut c_char,
) -> FerrousStreamCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &catalog::catalog_json().to_string()) }
    })
}

/// Builds what the stream settings need for `service_id`:
/// `{ "server", "key", "protocol", "video": {width,height,fps}, "encoder": { "rate_control",
/// "bitrate_kbps", "keyframe_secs", "keyframe_interval_secs" }, "settings": { ...StreamSettings
/// fields... }, "cap", "warnings": [ { "code", "message" } ] }`.
///
/// `quality` is `low`, `standard` or `high` (ladder tiers). `server_override` may be null or empty
/// (use the catalog default); Kick and Custom have no default and need it. An explicit override is
/// honoured as given. A resolution, frame rate or bitrate over the service's cap is clamped and
/// reported in `warnings`, never exceeded silently.
///
/// Returns `E_MANAGED` for TikTok (no manual server or key), `E_NEEDS_SERVER`, `E_UNKNOWN_SERVICE`,
/// `E_VALIDATION` (call `validate_json` for the full list) or `E_INVALID` (null/zero argument).
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_build_json(
    service_id: *const c_char,
    key: *const c_char,
    server_override: *const c_char,
    width: u32,
    height: u32,
    fps: u32,
    quality: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousStreamCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let id = match unsafe { arg(service_id, "service_id", MAX_ID_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        // The key may be empty (it is then a validation error), but never null.
        // SAFETY: caller contract.
        let key = match unsafe { input_str(key, "key", MAX_KEY_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        let over = if server_override.is_null() {
            None
        } else {
            // SAFETY: caller contract.
            match unsafe { input_str(server_override, "server_override", MAX_SERVER_BYTES) } {
                Ok(v) => Some(v),
                Err(c) => return c,
            }
        };
        // SAFETY: caller contract.
        let quality = match unsafe { arg(quality, "quality", MAX_QUALITY_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        match build::build(id, key, over, width, height, fps, quality) {
            // SAFETY: out_json was checked above.
            Ok(b) => unsafe { write_string(out_json, &b.json.to_string()) },
            Err((code, message)) => fail(code, message),
        }
    })
}

/// Checks a server/key pair for `service_id` and returns every problem at once:
/// `{ "ok": bool, "errors": [ { "path", "code", "message" } ], "warnings": [ same ] }`.
///
/// `path` is `service`, `server` or `key`. An empty `server` means "the catalog default". Problems
/// are reported in the result (the call still returns 0); the return code is only for null or
/// over-large arguments. Messages never contain the key. Codes: `unknown_service`,
/// `managed_service`, `tiktok_manual_key`, `server_required`, `server_whitespace`, `key_in_server`,
/// `server_no_scheme`, `server_scheme`, `server_host`, `server_port`, `server_credentials`,
/// `rtmps_required`, `srt_port_missing`, `server_contains_key`, `server_trailing_mark`,
/// `server_fragment`, `host_wrong_service`, `key_empty`, `key_has_newline`, `key_control_char`,
/// `key_edge_space`, `key_has_space`, `key_is_url`, `key_is_username`, `key_trailing_mark`,
/// `key_not_ascii`, `key_too_long`, `key_too_short`; warnings: `rtmps_recommended`,
/// `port_unusual`, `whip_insecure`, `server_query`, `host_not_in_catalog`, `twitch_bandwidthtest`,
/// `key_has_query`, `key_format_unexpected`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_validate_json(
    service_id: *const c_char,
    server: *const c_char,
    key: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousStreamCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let id = match unsafe { arg(service_id, "service_id", MAX_ID_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let server = match unsafe { input_str(server, "server", MAX_SERVER_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let key = match unsafe { input_str(key, "key", MAX_KEY_BYTES) } {
            Ok(v) => v,
            Err(c) => return c,
        };
        let report = validate::validate(id, server, key);
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &report.to_json().to_string()) }
    })
}

/// A bitrate ladder for an output size and frame rate:
/// `{ "width", "height", "fps", "ideal_kbps", "formula", "units", "range", "recommended",
/// "tiers": [ { "id": "low|standard|high", "label", "multiplier", "bitrate_kbps" } ] }`.
///
/// Units are kbps and seconds, the ranges those of the encoder settings (100..=500000 kbps). The
/// ladder does not know the service; `build_json` clamps the chosen tier to the service cap.
/// Width and height must be 16..=16384 and fps 1..=240, else `E_INVALID`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_ladder_json(
    width: u32,
    height: u32,
    fps: u32,
    out_json: *mut *mut c_char,
) -> FerrousStreamCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        if let Err(m) = ladder::in_range(width, height, fps) {
            return fail(FERROUS_STREAM_E_INVALID, m);
        }
        // SAFETY: out_json was checked above.
        unsafe {
            write_string(
                out_json,
                &ladder::ladder_json(width, height, fps).to_string(),
            )
        }
    })
}
