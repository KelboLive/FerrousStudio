//! `ferrous-config-ffi`: the configuration service for the Qt Settings window and the uninstaller.
//!
//! Pure data and file I/O: a schema of every setting, a validator, presets, secret redaction and
//! an uninstall manifest. Nothing here starts the engine or opens a device, so it builds and
//! tests on any OS. Every function is cheap enough for the GUI thread except the preset calls
//! (small file reads and writes, bounded in `presets`) and the cleanup manifest (walks a few
//! folders, bounded).
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_CONFIG_E_*` code and
//! record a message for `ferrous_config_last_error()`. Strings out are Rust-owned and freed with
//! `ferrous_config_string_free`. Strings in are UTF-8, NUL-terminated and never empty.

#![allow(clippy::missing_safety_doc)]

mod cleanup;
mod dirs;
mod error;
pub mod presets;
pub mod redact;
pub mod schema;
mod strings;
pub mod validate;

use std::ffi::{c_char, CStr};
use std::path::Path;

use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousConfigCode, FERROUS_CONFIG_E_CORRUPT, FERROUS_CONFIG_E_EXISTS, FERROUS_CONFIG_E_INVALID,
    FERROUS_CONFIG_E_IO, FERROUS_CONFIG_E_NOT_FOUND, FERROUS_CONFIG_E_PANIC,
    FERROUS_CONFIG_E_TOO_LARGE, FERROUS_CONFIG_E_VERSION, FERROUS_CONFIG_OK,
};

const VERSION_STRING: &CStr = c"ferrous-config-ffi 1.0.0 (schema ferrous.config.schema/1)";

/// ABI generation, `major << 16 | minor` (0x00010000). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_config_abi_version() -> u32 {
    guard_value(0, || FERROUS_CONFIG_ABI_VERSION)
}

/// Static version text. Do not free.
#[no_mangle]
pub extern "C" fn ferrous_config_version_string() -> *const c_char {
    VERSION_STRING.as_ptr()
}

/// The calling thread's most recent error message, or NULL. Rust-owned: valid until the next
/// call on this thread, do not free. A successful call does NOT clear it.
#[no_mangle]
pub extern "C" fn ferrous_config_last_error() -> *const c_char {
    thread_local! {
        static HOLD: std::cell::RefCell<Option<std::ffi::CString>> = const { std::cell::RefCell::new(None) };
    }
    guard_value(std::ptr::null(), || {
        HOLD.with(|h| {
            let c = last_error_message()
                .and_then(|m| std::ffi::CString::new(m.replace('\0', " ")).ok());
            *h.borrow_mut() = c;
            h.borrow().as_ref().map_or(std::ptr::null(), |c| c.as_ptr())
        })
    })
}

/// Frees a string returned through an `out` parameter. NULL is ignored.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            drop(std::ffi::CString::from_raw(s));
        }
    })
}

fn config_dir() -> std::path::PathBuf {
    dirs::config_dir_readonly()
}

fn from_fail((code, msg): presets::Fail) -> FerrousConfigCode {
    fail(code, msg)
}

/// The settings schema as JSON (`ferrous.config.schema/1`): tabs, groups, fields. Build the
/// Settings window and its search index from this once at startup.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_schema_json(out: *mut *mut c_char) -> FerrousConfigCode {
    guard(|| write_string(out, &schema::schema_json().to_string()))
}

/// Validates a settings patch (or a whole settings object) and returns
/// `{"ok":bool,"errors":[{path,code,message}],"warnings":[...]}`. Returns 0 even when the
/// settings are invalid; a negative code means the call itself failed (null, not UTF-8).
/// Never touches the file system.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_validate_json(
    patch_json: *const c_char,
    out: *mut *mut c_char,
) -> FerrousConfigCode {
    guard(|| {
        let text = match input_str(patch_json) {
            Ok(t) => t,
            Err(c) => return c,
        };
        write_string(out, &validate::validate_text(text).to_json().to_string())
    })
}

/// Lists presets: `{"schema","path","presets":[{name,created_unix_secs,bytes}]}`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_presets_json(out: *mut *mut c_char) -> FerrousConfigCode {
    guard(|| match presets::list(&config_dir()) {
        Ok(v) => write_string(out, &v.to_string()),
        Err(f) => from_fail(f),
    })
}

/// Saves `settings_json` as a new preset. Secrets are cleared. EXISTS if the name is taken
/// (case-insensitive).
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_preset_save(
    name: *const c_char,
    settings_json: *const c_char,
) -> FerrousConfigCode {
    guard(|| {
        let (n, s) = match (input_str(name), input_str(settings_json)) {
            (Ok(n), Ok(s)) => (n, s),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        match presets::save(&config_dir(), n, s) {
            Ok(()) => FERROUS_CONFIG_OK,
            Err(f) => from_fail(f),
        }
    })
}

/// Returns a preset's settings JSON. It never carries secrets: keep the current stream key
/// when applying it.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_preset_load(
    name: *const c_char,
    out: *mut *mut c_char,
) -> FerrousConfigCode {
    guard(|| {
        let n = match input_str(name) {
            Ok(n) => n,
            Err(c) => return c,
        };
        match presets::load(&config_dir(), n) {
            Ok(s) => write_string(out, &s),
            Err(f) => from_fail(f),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn ferrous_config_preset_delete(name: *const c_char) -> FerrousConfigCode {
    guard(|| {
        let n = match input_str(name) {
            Ok(n) => n,
            Err(c) => return c,
        };
        match presets::delete(&config_dir(), n) {
            Ok(()) => FERROUS_CONFIG_OK,
            Err(f) => from_fail(f),
        }
    })
}

/// Imports an exported preset file (at most 1 MiB). All or nothing. `out` receives the JSON
/// array of imported names.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_preset_import(
    path: *const c_char,
    out: *mut *mut c_char,
) -> FerrousConfigCode {
    guard(|| {
        let p = match input_str(path) {
            Ok(p) => p,
            Err(c) => return c,
        };
        match presets::import(&config_dir(), Path::new(p)) {
            Ok(names) => write_string(
                out,
                &serde_json::to_string(&names).unwrap_or_else(|_| "[]".into()),
            ),
            Err(f) => from_fail(f),
        }
    })
}

/// Writes one preset to `path` as a standalone file.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_preset_export(
    path: *const c_char,
    name: *const c_char,
) -> FerrousConfigCode {
    guard(|| {
        let (p, n) = match (input_str(path), input_str(name)) {
            (Ok(p), Ok(n)) => (p, n),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        match presets::export(&config_dir(), Path::new(p), n) {
            Ok(()) => FERROUS_CONFIG_OK,
            Err(f) => from_fail(f),
        }
    })
}

/// Returns `{"settings": <copy with secrets replaced by "<redacted>">, "redacted": [paths]}`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_redact_json(
    settings_json: *const c_char,
    out: *mut *mut c_char,
) -> FerrousConfigCode {
    guard(|| {
        let text = match input_str(settings_json) {
            Ok(t) => t,
            Err(c) => return c,
        };
        let mut v: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return fail(FERROUS_CONFIG_E_INVALID, format!("not valid JSON: {e}")),
        };
        if !v.is_object() {
            return fail(FERROUS_CONFIG_E_INVALID, "expected a JSON object");
        }
        let mut hit = redact::redact(&mut v);
        hit.sort();
        write_string(
            out,
            &serde_json::json!({"settings": v, "redacted": hit}).to_string(),
        )
    })
}

/// Returns the uninstall manifest `{"categories":[{id,label,paths,exists,bytes,deletable,
/// protected,reason}]}`. Read-only: nothing is deleted. `include_temp` adds scratch folders.
#[no_mangle]
pub unsafe extern "C" fn ferrous_config_cleanup_json(
    include_temp: bool,
    out: *mut *mut c_char,
) -> FerrousConfigCode {
    guard(|| {
        let dir = config_dir();
        let base = if std::env::var_os("FERROUS_CONFIG_DIR").is_some() {
            None
        } else {
            dir.parent().map(Path::to_path_buf)
        };
        let v = cleanup::manifest(&dir, base.as_deref(), &std::env::temp_dir(), include_temp);
        write_string(out, &v.to_string())
    })
}
