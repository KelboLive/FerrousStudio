//! `ferrous-chatrules-ffi`: TikTok chat rules for the Qt shell, as pure data and a deterministic
//! evaluator.
//!
//! Moderation filters (banned words, regex, links, caps, emotes, repeats), `!commands` with
//! permissions and cooldowns, and gift triggers. The shell passes one chat event with its own
//! `now_ms` and the saved state; it gets back a decision (drop, masked text, replies, actions) and
//! the updated state, and applies them. There is no network, no clock, no engine and no randomness
//! in here, so the same inputs always give the same output.
//!
//! * `evaluate_json(rules, event, state)` — the evaluation order is documented in `eval.rs` and the
//!   README: moderation filters → repeat → command match (permission, cooldowns) → gift triggers.
//! * `validate_json(rules)` — every problem in a rules document at once, as data.
//! * `config_json()` — the default rules.
//!
//! Safety: user regular expressions are compiled with the `regex` crate (finite automata: no
//! backtracking, no look-around) under size, DFA-cache and nesting limits, and only ever run on text
//! of at most 1024 scalar values; link detection is a bounded single-pass extractor. Inputs are
//! bounded (rules 512 KiB, event 16 KiB, state 2 MiB). No panic crosses the ABI.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_CHATRULES_E_*` code
//! with the reason in `ferrous_chatrules_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_chatrules_string_free`. Strings in are NUL-terminated
//! UTF-8.

#![allow(clippy::missing_safety_doc)]

mod error;
mod eval;
mod rules;
mod strings;
mod text;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;
use std::rc::Rc;

use error::*;
use rules::{Parsed, MAX_EVENT_BYTES, MAX_RULES_BYTES, MAX_STATE_BYTES};
use serde_json::{json, Value};
use strings::{input_str, write_string};

pub use error::{
    FerrousChatrulesCode, FERROUS_CHATRULES_ABI_VERSION, FERROUS_CHATRULES_E_INVALID,
    FERROUS_CHATRULES_E_MALFORMED, FERROUS_CHATRULES_E_PANIC, FERROUS_CHATRULES_E_SCHEMA,
    FERROUS_CHATRULES_E_TOO_LARGE, FERROUS_CHATRULES_OK,
};

static VERSION_STRING: &str = concat!("ferrous-chatrules-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousChatrulesCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_CHATRULES_E_INVALID,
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
) -> Result<&'a str, FerrousChatrulesCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, max) }?;
    if s.trim().is_empty() {
        return Err(fail(
            FERROUS_CHATRULES_E_INVALID,
            format!("{what} is empty"),
        ));
    }
    Ok(s)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_chatrules_abi_version() -> u32 {
    guard_value(0, || FERROUS_CHATRULES_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_chatrules_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_chatrules_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_chatrules_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// The default rules (`ferrous.chatrules/1`): every filter present and switched off, no commands,
/// no gift triggers.
#[no_mangle]
pub unsafe extern "C" fn ferrous_chatrules_config_json(
    out_json: *mut *mut c_char,
) -> FerrousChatrulesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &rules::default_rules_json().to_string()) }
    })
}

/// Parses rules text. A document that is not JSON is `MALFORMED`; one that is not an object with
/// the right `schema` is `SCHEMA`/`MALFORMED`; both only for `evaluate`.
fn parse_rules_text(text: &str) -> Result<Parsed, (FerrousChatrulesCode, String)> {
    let doc: Value = serde_json::from_str(text).map_err(|e| {
        (
            FERROUS_CHATRULES_E_MALFORMED,
            format!("rules are not valid JSON: {e}"),
        )
    })?;
    rules::parse_rules(&doc).map_err(|issue| {
        let code = if issue.code == "schema" {
            FERROUS_CHATRULES_E_SCHEMA
        } else {
            FERROUS_CHATRULES_E_MALFORMED
        };
        (code, format!("rules {}: {}", issue.path, issue.message))
    })
}

thread_local! {
    /// The last rules text and what it parsed to. Chat calls `evaluate` with the same rules for
    /// every event; this saves re-parsing and re-compiling the regexes each time. Results are
    /// identical with or without it.
    static PARSED: RefCell<Option<(String, Rc<Parsed>)>> = const { RefCell::new(None) };
}

fn parsed_rules(text: &str) -> Result<Rc<Parsed>, (FerrousChatrulesCode, String)> {
    if let Some(hit) = PARSED.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(t, _)| t == text)
            .map(|(_, p)| Rc::clone(p))
    }) {
        return Ok(hit);
    }
    let parsed = Rc::new(parse_rules_text(text)?);
    PARSED.with(|c| *c.borrow_mut() = Some((text.to_string(), Rc::clone(&parsed))));
    Ok(parsed)
}

/// Checks a rules document and returns every problem at once:
/// `{ "ok": bool, "errors": [ { "path", "code", "message" } ], "truncated": bool }`.
///
/// A document that is not JSON, not an object or has the wrong `schema` is reported in `errors`
/// like any other problem (the call still returns 0): the return code is only for bad arguments
/// and over-large input. Codes: `type`, `missing`, `schema`, `empty`, `too_long`, `too_many`,
/// `range`, `bad_match`, `bad_action`, `bad_permission`, `bad_output`, `bad_mode`, `bad_domain`,
/// `invalid_trigger`, `reserved_trigger`, `duplicate_trigger`, `duplicate_gift`, `regex_invalid`,
/// `regex_too_large`, `regex_matches_empty`, `malformed_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_chatrules_validate_json(
    rules_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousChatrulesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(rules_json, "rules", MAX_RULES_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        let errors: Vec<Value> = match serde_json::from_str::<Value>(text) {
            Err(e) => vec![
                json!({ "path": "", "code": "malformed_json", "message": format!("not valid JSON: {e}") }),
            ],
            Ok(doc) => match rules::parse_rules(&doc) {
                Err(issue) => vec![issue.to_json()],
                Ok(p) => p.issues.iter().map(rules::Issue::to_json).collect(),
            },
        };
        let result = json!({
            "ok": errors.is_empty(),
            "truncated": errors.len() >= rules::MAX_ISSUES,
            "errors": errors,
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &result.to_string()) }
    })
}

/// Evaluates one chat event.
///
/// `rules_json` is a `ferrous.chatrules/1` document; `event_json` is
/// `{ "kind": "message|gift|follow|like|join", "user": { "id", "name", "roles": [...] }, "text",
/// "gift": { "name", "count" }, "now_ms" }`; `state_json` is `"{}"` (or `""`) for a fresh start,
/// else the `state` returned by the previous call.
///
/// Returns `{ "kind", "drop", "text", "reasons", "replies", "actions", "warnings", "counters",
/// "state" }`; the shell applies `drop`/`text` to the chat line, runs the `actions`, sends the
/// `replies`, and stores `state` for the next call. Rules that fail validation are skipped and
/// listed in `warnings`, so one bad pattern never stops moderation.
#[no_mangle]
pub unsafe extern "C" fn ferrous_chatrules_evaluate_json(
    rules_json: *const c_char,
    event_json: *const c_char,
    state_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousChatrulesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let rules_text = match unsafe { arg(rules_json, "rules", MAX_RULES_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        // SAFETY: caller contract.
        let event_text = match unsafe { arg(event_json, "event", MAX_EVENT_BYTES) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        // SAFETY: caller contract. The state may be empty (a fresh start) but not null.
        let state_text = match unsafe { input_str(state_json, "state", MAX_STATE_BYTES) } {
            Ok(t) => t.trim(),
            Err(code) => return code,
        };
        let parsed = match parsed_rules(rules_text) {
            Ok(p) => p,
            Err((code, message)) => return fail(code, message),
        };
        let event = match serde_json::from_str::<Value>(event_text)
            .map_err(|e| format!("event is not valid JSON: {e}"))
            .and_then(|v| eval::Event::from_value(&v))
        {
            Ok(e) => e,
            Err(message) => return fail(FERROUS_CHATRULES_E_MALFORMED, message),
        };
        let state = if state_text.is_empty() {
            eval::State::default()
        } else {
            match serde_json::from_str::<Value>(state_text) {
                Ok(v) => match eval::State::from_value(&v) {
                    Ok(s) => s,
                    Err((true, m)) => return fail(FERROUS_CHATRULES_E_SCHEMA, m),
                    Err((false, m)) => return fail(FERROUS_CHATRULES_E_MALFORMED, m),
                },
                Err(e) => {
                    return fail(
                        FERROUS_CHATRULES_E_MALFORMED,
                        format!("state is not valid JSON: {e}"),
                    )
                }
            }
        };
        let (d, state) = eval::evaluate(&parsed.rules, &event, state);
        let result = json!({
            "kind": d.kind,
            "drop": d.drop,
            "text": d.text,
            "reasons": d.reasons,
            "replies": d.replies,
            "actions": d.actions,
            "warnings": parsed.issues.iter().map(rules::Issue::to_json).collect::<Vec<_>>(),
            "counters": { "caps_violations": d.caps_violations },
            "state": state.to_value(),
        });
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &result.to_string()) }
    })
}
