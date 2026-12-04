//! `ferrous-hotkeys-ffi`: the hotkey model behind the Qt Settings window and key capture.
//!
//! Pure logic, no OS registration and no engine, so it builds and tests on any OS. This crate only
//! decides what a key chord *means*: how text parses into modifiers plus a key, whether it is
//! acceptable, whether bindings collide, and which actions a key event triggers. Registering
//! chords with Windows (`RegisterHotKey`, or the `global-hotkey` crate) and delivering key events is
//! the shell's job.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_HOTKEYS_E_*` code
//! with the reason in `ferrous_hotkeys_last_error()`. Strings out are Rust-owned and freed with
//! `ferrous_hotkeys_string_free`. Strings in are non-empty NUL-terminated UTF-8. No panic crosses
//! the ABI. A chord that is merely *invalid* is reported inside the JSON of `validate` and
//! `conflicts_json` (code 0); `format` has nothing to return for one, so it fails with
//! `FERROUS_HOTKEYS_E_INVALID`.

#![allow(clippy::missing_safety_doc)]

mod catalog;
mod error;
mod keys;
mod model;
mod strings;
mod table;

#[cfg(test)]
mod tests;

use std::ffi::{c_char, CString};

use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousHotkeysCode, FERROUS_HOTKEYS_ABI_VERSION, FERROUS_HOTKEYS_E_INVALID,
    FERROUS_HOTKEYS_E_PANIC, FERROUS_HOTKEYS_E_TOO_LARGE, FERROUS_HOTKEYS_OK,
};

static VERSION_STRING: &str = concat!("ferrous-hotkeys-ffi ", env!("CARGO_PKG_VERSION"), "\0");

/// Largest input accepted, in bytes.
const MAX_INPUT_BYTES: usize = 1 << 20;

fn nul_out(out: *mut *mut c_char) -> Result<(), FerrousHotkeysCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_HOTKEYS_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

fn read<'a>(p: *const c_char) -> Result<&'a str, FerrousHotkeysCode> {
    // SAFETY: the caller passes a NUL-terminated string valid for the call.
    let s = unsafe { input_str(p) }?;
    if s.len() > MAX_INPUT_BYTES {
        return Err(fail(FERROUS_HOTKEYS_E_TOO_LARGE, "input is over 1 MiB"));
    }
    Ok(s)
}

/// A text that may be empty (the chord field of a Settings row): null is still an error.
fn read_allow_empty<'a>(p: *const c_char) -> Result<&'a str, FerrousHotkeysCode> {
    if p.is_null() {
        return Err(fail(FERROUS_HOTKEYS_E_INVALID, "null string pointer"));
    }
    // SAFETY: the caller passes a NUL-terminated string valid for the call.
    let s = unsafe { std::ffi::CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| fail(FERROUS_HOTKEYS_E_INVALID, "string is not valid UTF-8"))?;
    if s.len() > MAX_INPUT_BYTES {
        return Err(fail(FERROUS_HOTKEYS_E_TOO_LARGE, "input is over 1 MiB"));
    }
    Ok(s)
}

/// An optional input: null or empty means "none".
fn read_optional<'a>(p: *const c_char) -> Result<Option<&'a str>, FerrousHotkeysCode> {
    if p.is_null() {
        return Ok(None);
    }
    // SAFETY: as above.
    match unsafe { std::ffi::CStr::from_ptr(p) }.to_str() {
        Ok("") => Ok(None),
        Ok(s) if s.len() > MAX_INPUT_BYTES => {
            Err(fail(FERROUS_HOTKEYS_E_TOO_LARGE, "input is over 1 MiB"))
        }
        Ok(s) => Ok(Some(s)),
        Err(_) => Err(fail(FERROUS_HOTKEYS_E_INVALID, "string is not valid UTF-8")),
    }
}

fn emit(out: *mut *mut c_char, v: &serde_json::Value) -> FerrousHotkeysCode {
    // SAFETY: out was checked by `nul_out`.
    unsafe { write_string(out, &v.to_string()) }
}

/// ABI generation, `major << 16 | minor` (`0x00010000`). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_hotkeys_abi_version() -> u32 {
    guard_value(0, || FERROUS_HOTKEYS_ABI_VERSION)
}

/// A static, NUL-terminated UTF-8 version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_hotkeys_version_string() -> *const c_char {
    guard_value(std::ptr::null(), || VERSION_STRING.as_ptr().cast())
}

/// The calling thread's most recent error message, or null. Valid until the next
/// `ferrous_hotkeys_*` call on this thread; do not free it. A successful call does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_hotkeys_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_hotkeys_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// The action catalog (`ferrous.hotkeys.actions/1`): `{ "actions": [ { id, label, has_params,
/// params: [ { name, kind } ], scope, listed_in_settings, bound_from, template } ] }`. `id` is the
/// serde `"action"` tag of `settings.hotkeys`; `template` is a ready-to-edit action object. Every
/// `HotkeyAction` variant appears exactly once.
///
/// # Safety
/// `out_json` must be writable. Free the result with `ferrous_hotkeys_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_actions_json(
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        emit(out_json, &catalog::catalog())
    })
}

/// Normalises a chord to `{ "modifiers": ["ctrl","shift"], "key": "f9", "canonical": "Ctrl+Shift+F9" }`.
/// `chord` is user text (`"ctrl + shift + f9"`) or a JSON object `{ "modifiers": [...], "key": ... }`
/// as built from a Qt key event. Fails with `FERROUS_HOTKEYS_E_INVALID` when it is not a chord (use
/// `ferrous_hotkeys_validate` for the reason as data). Reserved and unregistrable chords still
/// format: formatting is not validation.
///
/// # Safety
/// `chord` must be a NUL-terminated string; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_format(
    chord: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        let text = match read_allow_empty(chord) {
            Ok(s) => s,
            Err(c) => return c,
        };
        let parsed = if text.trim_start().starts_with('{') {
            model::chord_from_parts(text)
        } else {
            keys::parse(text).map(|p| p.chord).map_err(|e| e.message())
        };
        match parsed {
            Ok(c) => emit(out_json, &model::normalized(&c)),
            Err(m) => fail(FERROUS_HOTKEYS_E_INVALID, m),
        }
    })
}

/// Validates a chord: `{ "valid": bool, "normalized": {...}|null, "errors": [ { code, message } ],
/// "warnings": [ { code, message } ] }`. Returns 0 whether or not the chord is valid; an empty string
/// is a (not valid) `empty` result, a null pointer is `FERROUS_HOTKEYS_E_INVALID`. Error codes:
/// `empty`, `empty_token`, `unknown_key`, `modifier_only`, `modifier_after_key`, `multiple_keys`,
/// `too_long`, `reserved`, `unsupported_key`. Warning codes: `duplicate_modifier`,
/// `bare_typing_key`, `system_shortcut`.
///
/// # Safety
/// `chord` must be a NUL-terminated string; `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_validate(
    chord: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        match read_allow_empty(chord) {
            Ok(s) => emit(out_json, &model::validate(s)),
            Err(c) => c,
        }
    })
}

/// Conflicts among `settings.hotkeys` (`bindings_json`, a JSON array of `{ keys, action, ... }`)
/// and, optionally, Soundboard pad hotkeys (`pads_json`, null or empty for none: an array of
/// `{ id, hotkey }` pads or of the same rows as `bindings_json`). Returns
/// `{ ok, problems: [ { kind, severity, message, chord, rows: [ { source, index } ] } ], rows: [ {
/// source, index, canonical, status } ] }` where `source` is `"hotkeys"` or `"pads"` and `index` is
/// the position in that array. Kinds: `bad_row`, `invalid_keys`, `reserved`, `unsupported_key`,
/// `duplicate_chord`, `pad_collision` (errors); `same_action`, `duplicate_modifier`,
/// `bare_typing_key`, `system_shortcut` (warnings).
///
/// # Safety
/// Strings must be NUL-terminated (`pads_json` may be null); `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_conflicts_json(
    bindings_json: *const c_char,
    pads_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        let bindings = match read(bindings_json) {
            Ok(s) => s,
            Err(c) => return c,
        };
        let pads = match read_optional(pads_json) {
            Ok(p) => p,
            Err(c) => return c,
        };
        match model::read_all(bindings, pads) {
            Ok(rows) => emit(out_json, &model::conflicts(&rows)),
            Err(m) => fail(FERROUS_HOTKEYS_E_INVALID, m),
        }
    })
}

/// The actions a key event triggers. `event_json` is `{ "modifiers": ["ctrl"], "key": "f9",
/// "pressed": true }`; `bindings_json` and `pads_json` are as for `ferrous_hotkeys_conflicts_json`.
/// Returns `{ chord, pressed: [ match ], released: [ match ] }` with `match` = `{ source, index,
/// keys, action, shadowed }`; a press fills `pressed`, a release `released`. Modifiers must match
/// exactly (`Ctrl+R` does not match `Ctrl+Shift+R`). Rows whose keys do not parse are skipped.
///
/// # Safety
/// Strings must be NUL-terminated (`pads_json` may be null); `out_json` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_match(
    event_json: *const c_char,
    bindings_json: *const c_char,
    pads_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        let event = match read(event_json) {
            Ok(s) => s,
            Err(c) => return c,
        };
        let bindings = match read(bindings_json) {
            Ok(s) => s,
            Err(c) => return c,
        };
        let pads = match read_optional(pads_json) {
            Ok(p) => p,
            Err(c) => return c,
        };
        let ev = match model::read_event(event) {
            Ok(e) => e,
            Err(m) => return fail(FERROUS_HOTKEYS_E_INVALID, m),
        };
        match model::read_all(bindings, pads) {
            Ok(rows) => emit(out_json, &model::matches(&ev, &rows)),
            Err(m) => fail(FERROUS_HOTKEYS_E_INVALID, m),
        }
    })
}

/// The shipping defaults as `settings.hotkeys` entries (a JSON array), validated on the way out.
/// Today the array is empty: Ferrous binds nothing until the user does.
///
/// # Safety
/// `out_json` must be writable. Free the result with `ferrous_hotkeys_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_hotkeys_defaults_json(
    out_json: *mut *mut c_char,
) -> FerrousHotkeysCode {
    guard(|| {
        if let Err(c) = nul_out(out_json) {
            return c;
        }
        let list = model::defaults();
        let v = serde_json::to_value(&list).unwrap_or_default();
        let rows = match model::read_all(&v.to_string(), None) {
            Ok(r) => r,
            Err(m) => return fail(FERROUS_HOTKEYS_E_INVALID, m),
        };
        let report = model::conflicts(&rows);
        if report["problems"].as_array().is_some_and(|p| !p.is_empty()) {
            return fail(
                FERROUS_HOTKEYS_E_INVALID,
                format!("the built-in defaults are invalid: {}", report["problems"]),
            );
        }
        emit(out_json, &v)
    })
}
