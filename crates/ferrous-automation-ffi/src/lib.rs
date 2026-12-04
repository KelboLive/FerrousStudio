//! `ferrous-automation-ffi`: timed and event-driven actions for the Qt shell, as pure data and a
//! deterministic evaluator.
//!
//! The shell owns the clock, the engine and every effect. It calls
//! `ferrous_automation_evaluate_json(config, event, state)`, gets back the actions to perform, the
//! state to persist for the next call and any warnings, and does the work itself. There is no
//! engine, no clock read, no I/O and no randomness in here, so the same config, event and state
//! always give the same output.
//!
//! * `config_json()` — the default `ferrous.automation/1` document (no rules).
//! * `validate_json(config)` — every problem in a rule document at once, with paths.
//! * `evaluate_json(config, event, state)` — what fires for one event
//!   (`{ "actions": [...], "state": {...}, "warnings": [...] }`). The shell stores `state`; there
//!   is no handle and no reset call.
//!
//! Triggers: `every` (on ticks), `daily` (once per local day, on ticks with `local_day` and
//! `local_minutes`), `on_output`, `on_scene`, `on_startup` and `on_watchdog`. Rules fire at most
//! once per call, in config order; cooldowns suppress repeats; disabled rules never fire; a missing
//! state is a first run.
//!
//! Safety: the evaluator never performs an action. Action documents are data for the shell, and the
//! shell must confirm destructive ones (stopping a stream, hiding a source) with the user.
//! Inputs are bounded (config 256 KiB, event 16 KiB, state 1 MiB, 256 rules). No panic crosses the
//! ABI.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_AUTOMATION_E_*` code
//! with the reason in `ferrous_automation_last_error()` (a later success does not clear it).
//! Strings out are Rust-owned and freed with `ferrous_automation_string_free`. Strings in are
//! NUL-terminated UTF-8.

#![allow(clippy::missing_safety_doc)]

mod config;
mod error;
mod evaluate;
mod strings;
mod validate;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;

use error::*;
use serde_json::{json, Value};
use strings::{input_str, write_string};

pub use error::{
    FerrousAutomationCode, FERROUS_AUTOMATION_ABI_VERSION, FERROUS_AUTOMATION_E_INVALID,
    FERROUS_AUTOMATION_E_MALFORMED, FERROUS_AUTOMATION_E_PANIC, FERROUS_AUTOMATION_E_SCHEMA,
    FERROUS_AUTOMATION_E_TOO_LARGE, FERROUS_AUTOMATION_OK,
};

static VERSION_STRING: &str = concat!("ferrous-automation-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousAutomationCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_AUTOMATION_E_INVALID,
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
) -> Result<&'a str, FerrousAutomationCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, max) }?;
    if s.trim().is_empty() {
        return Err(fail(
            FERROUS_AUTOMATION_E_INVALID,
            format!("{what} is empty"),
        ));
    }
    Ok(s)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_automation_abi_version() -> u32 {
    guard_value(0, || FERROUS_AUTOMATION_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_automation_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_automation_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_automation_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// The default `ferrous.automation/1` document, pretty printed: no rules. It validates as-is.
#[no_mangle]
pub unsafe extern "C" fn ferrous_automation_config_json(
    out_json: *mut *mut c_char,
) -> FerrousAutomationCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &config::default_json()) }
    })
}

/// Validates a `ferrous.automation/1` document and reports every problem at once:
/// `{ "ok": bool, "truncated": bool, "errors": [ { "path", "code", "message" } ] }`.
///
/// Text that is not JSON, is not an object or has the wrong `schema` is a result (`malformed_json`,
/// `type`, `schema`), not an API error: the return code is only for a null, non-UTF-8 or over-size
/// argument. `path` is the offending field (`rules[0].trigger.minutes`, `rules[2].action.scene`) or
/// `$`. A rule with any issue is dropped by `evaluate` with a warning.
#[no_mangle]
pub unsafe extern "C" fn ferrous_automation_validate_json(
    config_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousAutomationCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(config_json, "config", config::MAX_CONFIG_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        let report = validate::parse(text);
        let errors: Vec<Value> = report.issues.iter().map(validate::Issue::to_json).collect();
        let result = json!({
            "ok": report.issues.is_empty(),
            "truncated": report.truncated,
            "errors": errors,
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &result.to_string()) }
    })
}

/// Evaluates one event against a rule document and the state the shell saved.
///
/// `config_json` is a `ferrous.automation/1` document; `event_json` is
/// `{ "now_ms", "kind": "tick|output|scene|startup|watchdog", "output", "active", "scene",
/// "watchdog_kind", "local_day", "local_minutes" }` with only the fields of its kind; `state_json`
/// is null, `""`, `"{}"` or the `state` object from the previous call (a missing state is a first
/// run).
///
/// Returns `{ "actions": [ { "rule_id", "rule_name", "action" } ], "state": { ... },
/// "warnings": [ ... ] }`. `actions` is in config order, at most once per rule. `state` is the
/// document to persist and pass back next time (a tag, not a handle), so cooldowns and edge
/// detection survive a restart. Rules that fail validation are skipped and listed in `warnings`,
/// so one bad rule never stops the rest.
#[no_mangle]
pub unsafe extern "C" fn ferrous_automation_evaluate_json(
    config_json: *const c_char,
    event_json: *const c_char,
    state_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousAutomationCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let config_text = match unsafe { arg(config_json, "config", config::MAX_CONFIG_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        // SAFETY: caller contract.
        let event_text = match unsafe { arg(event_json, "event", config::MAX_EVENT_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        // A null, empty or "null" state is a first run.
        let state_text = if state_json.is_null() {
            ""
        } else {
            match unsafe { input_str(state_json, "state", config::MAX_STATE_BYTES) } {
                Ok(t) => t.trim(),
                Err(code) => return code,
            }
        };
        let report = validate::parse(config_text);
        if let Some((kind, message)) = report.fatal.as_ref() {
            let code = if *kind == "schema" {
                FERROUS_AUTOMATION_E_SCHEMA
            } else {
                FERROUS_AUTOMATION_E_MALFORMED
            };
            return fail(code, message.clone());
        }
        let event = match evaluate::Event::parse(event_text) {
            Ok(e) => e,
            Err(message) => return fail(FERROUS_AUTOMATION_E_MALFORMED, message),
        };
        let state = if state_text.is_empty() || state_text == "null" {
            evaluate::State::default()
        } else {
            match serde_json::from_str::<Value>(state_text) {
                Ok(v) => match evaluate::State::from_value(&v) {
                    Ok(s) => s,
                    Err((schema, message)) => {
                        let code = if schema {
                            FERROUS_AUTOMATION_E_SCHEMA
                        } else {
                            FERROUS_AUTOMATION_E_MALFORMED
                        };
                        return fail(code, message);
                    }
                },
                Err(e) => {
                    return fail(
                        FERROUS_AUTOMATION_E_MALFORMED,
                        format!("state is not valid JSON: {e}"),
                    )
                }
            }
        };
        let mut warnings = evaluate::config_warnings(&report);
        let (fired, state) = evaluate::evaluate(&report.rules, &event, state, &mut warnings);
        warnings.truncate(config::MAX_WARNINGS);
        let actions: Vec<Value> = fired
            .iter()
            .map(|f| {
                json!({
                    "rule_id": &f.rule_id,
                    "rule_name": &f.rule_name,
                    "action": &f.action,
                })
            })
            .collect();
        let result = json!({
            "actions": actions,
            "state": state.to_value(&report.rules),
            "warnings": warnings,
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &result.to_string()) }
    })
}
