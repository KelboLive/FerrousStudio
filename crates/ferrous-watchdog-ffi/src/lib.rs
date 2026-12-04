//! `ferrous-watchdog-ffi`: a deterministic stream health watchdog for the Qt Stats/Performance
//! dock.
//!
//! The shell pushes one stats sample per second (`ferrous_watchdog_push_json`) and gets back the
//! incidents that sample started, updated or resolved, plus every incident that is active now.
//! Incidents have stable ids (`low_fps`, `low_bitrate`, `reconnecting`, `encoder_drops`,
//! `gpu_stalls`, `render_overrun`), hysteresis (a bad run must last `bad_seconds`, a good run
//! `good_seconds`, so a single good second cannot clear a real problem), evidence and plain-language
//! advice.
//!
//! There is **no engine, no GPU, no clock and no I/O** in here: `now_ms` comes from the shell, so a
//! recorded series replays to exactly the same incidents. The watchdog is advice only: it never
//! starts, stops or reconfigures anything.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_WATCHDOG_E_*` code
//! with the reason in `ferrous_watchdog_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_watchdog_string_free`. Strings in are NUL-terminated
//! UTF-8 (config 64 KiB, sample 16 KiB). No panic crosses the ABI.

#![allow(clippy::missing_safety_doc)]

mod config;
mod engine;
mod error;
mod sample;
mod strings;
mod validate;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;
use std::sync::{Mutex, MutexGuard};

use engine::Engine;
use error::*;
use serde_json::json;
use strings::{input_str, write_string};

pub use error::{
    FerrousWatchdogCode, FERROUS_WATCHDOG_ABI_VERSION, FERROUS_WATCHDOG_E_INVALID,
    FERROUS_WATCHDOG_E_MALFORMED, FERROUS_WATCHDOG_E_PANIC, FERROUS_WATCHDOG_E_TOO_LARGE,
    FERROUS_WATCHDOG_OK,
};

static VERSION_STRING: &str = concat!("ferrous-watchdog-ffi ", env!("CARGO_PKG_VERSION"), "\0");

/// A watchdog. Created by `ferrous_watchdog_new`, released by `ferrous_watchdog_free`. Calls are
/// serialised internally; the handle is not tied to a thread.
pub struct FerrousWatchdog {
    inner: Mutex<Engine>,
}

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousWatchdogCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_WATCHDOG_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

fn lock<'a>(h: *const FerrousWatchdog) -> Result<MutexGuard<'a, Engine>, FerrousWatchdogCode> {
    if h.is_null() {
        return Err(fail(FERROUS_WATCHDOG_E_INVALID, "null watchdog handle"));
    }
    // SAFETY: non-null and live per the contract (created by `ferrous_watchdog_new`, not freed).
    let h = unsafe { &*h };
    h.inner.lock().map_err(|_| {
        fail(
            FERROUS_WATCHDOG_E_PANIC,
            "the watchdog panicked earlier; ferrous_watchdog_reset clears it",
        )
    })
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_watchdog_abi_version() -> u32 {
    guard_value(0, || FERROUS_WATCHDOG_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_watchdog_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_watchdog_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_watchdog_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// The default `ferrous.watchdog/1` configuration, pretty printed. It validates as-is.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_config_json(
    out_json: *mut *mut c_char,
) -> FerrousWatchdogCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &config::default_json()) }
    })
}

/// Validates a `ferrous.watchdog/1` document and reports every problem at once:
/// `{ "ok": bool, "truncated": bool, "errors": [ { "path", "code", "message" } ] }`.
///
/// Text that is not JSON, is not an object or has the wrong `schema` is a result (`malformed_json`,
/// `type`, `schema`), not an API error: the return code is only for a null, non-UTF-8 or over-size
/// argument. `path` is the offending field (`fps.min_ratio`, `render_overrun.good_seconds`) or `$`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_validate_json(
    config_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousWatchdogCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let text = match unsafe { input_str(config_json, "config_json", config::MAX_CONFIG_BYTES) }
        {
            Ok(t) => t,
            Err(c) => return c,
        };
        let report = validate::parse(text);
        let errors: Vec<_> = report
            .issues
            .iter()
            .map(|i| json!({ "path": i.path, "code": i.code, "message": i.message }))
            .collect();
        let v = json!({
            "ok": report.issues.is_empty(),
            "truncated": report.truncated,
            "errors": errors,
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Creates a watchdog. `config_json` is a `ferrous.watchdog/1` document; **null uses the
/// defaults**. A document with any validation issue returns null and the first issue is in
/// `ferrous_watchdog_last_error()`. `{}` is the default configuration.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_new(config_json: *const c_char) -> *mut FerrousWatchdog {
    guard_value(std::ptr::null_mut(), || {
        let config = if config_json.is_null() {
            config::Config::default()
        } else {
            // SAFETY: caller contract.
            let text =
                match unsafe { input_str(config_json, "config_json", config::MAX_CONFIG_BYTES) } {
                    Ok(t) => t,
                    Err(_) => return std::ptr::null_mut(),
                };
            let report = validate::parse(text);
            if let Some(first) = report.issues.first() {
                let more = if report.issues.len() > 1 {
                    format!(" (and {} more)", report.issues.len() - 1)
                } else {
                    String::new()
                };
                set_last_error(format!(
                    "config does not validate: {}: {}{more}",
                    first.path, first.message
                ));
                return std::ptr::null_mut();
            }
            report.config
        };
        Box::into_raw(Box::new(FerrousWatchdog {
            inner: Mutex::new(Engine::new(config)),
        }))
    })
}

/// Releases a watchdog. Null is allowed. Using the handle afterwards, or freeing it twice, is
/// undefined behaviour.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_free(handle: *mut FerrousWatchdog) {
    if !handle.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: created by Box::into_raw in `ferrous_watchdog_new`, freed exactly once.
            drop(unsafe { Box::from_raw(handle) });
        });
    }
}

/// Returns the watchdog to a fresh run (no incidents, no streaks, no counters) and keeps the
/// configuration. Also clears the refusal after a caught panic.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_reset(
    handle: *const FerrousWatchdog,
) -> FerrousWatchdogCode {
    guard(|| {
        if handle.is_null() {
            return fail(FERROUS_WATCHDOG_E_INVALID, "null watchdog handle");
        }
        // SAFETY: non-null and live per the contract.
        let h = unsafe { &*handle };
        // A panic while holding the lock poisons it; reset is the documented way out.
        let mut inner = match h.inner.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        inner.reset();
        FERROUS_WATCHDOG_OK
    })
}

/// The active configuration of this watchdog, pretty printed. It is the document
/// `ferrous_watchdog_new` accepted (defaults filled in), not the defaults.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_get_config_json(
    handle: *const FerrousWatchdog,
    out_json: *mut *mut c_char,
) -> FerrousWatchdogCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let inner = match lock(handle) {
            Ok(g) => g,
            Err(c) => return c,
        };
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &inner.config_json()) }
    })
}

/// Feeds one stats sample and returns what it changed:
///
/// ```json
/// { "incidents": [ ... ], "active": [ ... ], "state": { ... },
///   "warnings": { "out_of_order": 0, "duplicate": 0 }, "ignored": false }
/// ```
///
/// `incidents` is only this sample's transitions: started, severity-changed or resolved (a resolved
/// incident has `resolved_ms`). `active` is every incident that is active now, with the latest
/// evidence. `state` is opaque diagnostics. `ignored` is true when `now_ms` went backwards or
/// repeated; that sample changed nothing and only the warning counter moved.
///
/// The sample is
/// `{ "now_ms", "output": "idle|starting|running|stopping", "fps", "target_fps", "bitrate_kbps",
/// "configured_kbps", "reconnecting", "encoder_drops", "gpu_stalls", "render_ms",
/// "frame_budget_ms" }`; only `now_ms` and `output` are required, every number is non-negative and
/// unknown keys are refused. `encoder_drops` and `gpu_stalls` are the engine's **totals** (deltas
/// are computed here, and a total that goes backwards is a reset, not a burst). While
/// `reconnecting` is true only the reconnect rule is evaluated: fps, bitrate, render, drops and
/// stalls are meaningless then. `idle` and `stopping` resolve every active incident; `starting`
/// raises nothing.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_push_json(
    handle: *const FerrousWatchdog,
    sample_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousWatchdogCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // A null handle is invalid whatever the sample says.
        let mut inner = match lock(handle) {
            Ok(g) => g,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let text = match unsafe { input_str(sample_json, "sample", config::MAX_SAMPLE_BYTES) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let sample = match sample::parse(text) {
            Ok(s) => s,
            Err(m) => return fail(FERROUS_WATCHDOG_E_MALFORMED, m),
        };
        let out = inner.push(&sample);
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &out.to_string()) }
    })
}

/// The current incidents without pushing a sample:
/// `{ "active": [ ... ], "state": { ... }, "warnings": { ... } }`. Non-destructive.
#[no_mangle]
pub unsafe extern "C" fn ferrous_watchdog_active_json(
    handle: *const FerrousWatchdog,
    out_json: *mut *mut c_char,
) -> FerrousWatchdogCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let inner = match lock(handle) {
            Ok(g) => g,
            Err(c) => return c,
        };
        let v = inner.active_json();
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}
