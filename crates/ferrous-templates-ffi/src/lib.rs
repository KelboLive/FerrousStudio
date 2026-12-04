//! `ferrous-templates-ffi`: reusable scene templates and collection merge for the Qt shell, as pure
//! JSON transforms.
//!
//! * `from_scene_json(collection, scene)` makes a `ferrous.template/1` from one scene (and the scenes
//!   it nests), with template-local ids and the machine-specific parts marked `external`.
//! * `validate_json(template)` lists every problem, including a nested reference that points outside
//!   the template.
//! * `apply_json(collection, template, options)` adds the template to a collection: new ids for every
//!   source, nested scene names rewritten, name collisions resolved as `Name (2)`, kinds this build
//!   does not have reported and skipped.
//! * `merge_json(target, source, options)` adds a whole collection the same way, with a conflict
//!   policy (`rename` or `skip`) and the current scene preserved.
//! * A small store (`list`, `save`, `load`, `delete`, `import`, `export`) in its own folder.
//!
//! Ids are local, names are shared: a template never carries an id into a collection, and every
//! nested scene reference is rewritten by name. There is no engine, no network and no clock; the
//! only file access is the template store and the files the shell names.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_TEMPLATES_E_*` code
//! with the reason in `ferrous_templates_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_templates_string_free`. Strings in are NUL-terminated
//! UTF-8 and bounded.

#![allow(clippy::missing_safety_doc)]

mod error;
mod model;
mod ops;
mod store;
mod strings;
mod template;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::ffi::c_char;
use std::path::Path;

use error::*;
use serde_json::Value;
use strings::{input_str, write_string};

pub use error::{
    FerrousTemplatesCode, FERROUS_TEMPLATES_ABI_VERSION, FERROUS_TEMPLATES_E_CONFLICT,
    FERROUS_TEMPLATES_E_CORRUPT, FERROUS_TEMPLATES_E_INVALID, FERROUS_TEMPLATES_E_IO,
    FERROUS_TEMPLATES_E_MALFORMED, FERROUS_TEMPLATES_E_NOT_FOUND, FERROUS_TEMPLATES_E_PANIC,
    FERROUS_TEMPLATES_E_SCHEMA, FERROUS_TEMPLATES_E_TOO_LARGE, FERROUS_TEMPLATES_E_UNSAFE_NAME,
    FERROUS_TEMPLATES_E_VALIDATION, FERROUS_TEMPLATES_OK,
};

static VERSION_STRING: &str = concat!("ferrous-templates-ffi ", env!("CARGO_PKG_VERSION"), "\0");

/// Size limits (bytes).
pub(crate) const MAX_TEMPLATE: usize = 8 * 1024 * 1024;
pub(crate) const MAX_COLLECTION: usize = 64 * 1024 * 1024;
pub(crate) const MAX_OPTIONS: usize = 64 * 1024;
pub(crate) const MAX_SELECTOR: usize = 1024;
pub(crate) const MAX_NAME: usize = 1024;
pub(crate) const MAX_PATH: usize = 4096;

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousTemplatesCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_TEMPLATES_E_INVALID,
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
) -> Result<&'a str, FerrousTemplatesCode> {
    // SAFETY: caller contract.
    let s = unsafe { input_str(ptr, what, max) }?;
    if s.trim().is_empty() {
        return Err(fail(
            FERROUS_TEMPLATES_E_INVALID,
            format!("{what} is empty"),
        ));
    }
    Ok(s)
}

fn parse_collection(text: &str, what: &str) -> Result<Value, FerrousTemplatesCode> {
    serde_json::from_str(text).map_err(|e| {
        fail(
            FERROUS_TEMPLATES_E_MALFORMED,
            format!("{what} is not valid JSON: {e}"),
        )
    })
}

fn failed((code, message): (FerrousTemplatesCode, String)) -> FerrousTemplatesCode {
    fail(code, message)
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_templates_abi_version() -> u32 {
    guard_value(0, || FERROUS_TEMPLATES_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_templates_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_templates_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_templates_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// Makes a template from one scene of a collection (the `SceneCollection` JSON the app saves).
///
/// `scene` is the scene's name, or `#N` for the scene at index N (a plain number is an index only
/// when no scene has that name). The template carries the scene, every scene it nests (found by
/// name), and nothing else; clones of sources in scenes it does not carry are copied as ordinary
/// sources and noted. See the README for the field order: `schema`, `name`, `description`, `author`,
/// `created_at`, `app_version`, `scene`, `source_count`, `filter_count`, `requires`,
/// `nested_scenes`, `external`, `notes`.
///
/// Source ids inside the template are local labels `1..n`; no id from the collection is kept.
/// `description`, `author` and `created_at` come out empty: the library has no clock, so the shell
/// sets them with `ferrous_templates_set_meta_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_from_scene_json(
    collection_json: *const c_char,
    scene: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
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
        let selector = match unsafe { arg(scene, "scene", MAX_SELECTOR) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let collection = match parse_collection(text, "the collection") {
            Ok(v) => v,
            Err(c) => return c,
        };
        match template::from_scene(&collection, selector) {
            // SAFETY: out_json was checked above.
            Ok(t) => unsafe { write_string(out_json, &model::template_to_string(&t)) },
            Err(e) => failed(e),
        }
    })
}

/// Sets `name`, `description`, `author` and `created_at` on a template (`meta` is a JSON object with
/// any of them) and returns the template. The shell calls this after the "Save scene as template"
/// dialog, with its own clock for `created_at`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_set_meta_json(
    template_json: *const c_char,
    meta_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(template_json, "template", MAX_TEMPLATE) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let meta = match unsafe { arg(meta_json, "meta", MAX_OPTIONS) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let mut t = match store::parse_template(text) {
            Ok(t) => t,
            Err(e) => return failed(e),
        };
        let meta: Value = match serde_json::from_str(meta) {
            Ok(m) => m,
            Err(e) => {
                return fail(
                    FERROUS_TEMPLATES_E_INVALID,
                    format!("meta is not valid JSON: {e}"),
                )
            }
        };
        if let Err(e) = template::set_meta(&mut t, &meta) {
            return failed(e);
        }
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &model::template_to_string(&t)) }
    })
}

/// Checks a template and returns every problem at once:
/// `{ "ok": bool, "errors": [ { "path", "code", "message" } ], "warnings": [ same ] }`.
///
/// Problems are data (the call still returns 0; so is text that is not JSON, as `malformed_json`).
/// Error codes: `malformed_json`, `malformed`, `schema`, `missing`, `type`, `empty`, `too_long`,
/// `too_many`, `control_char`, `name`, `id`, `duplicate_id`, `duplicate_scene_name`,
/// `nested_outside` (a nested scene that is not in the template), `nested_cycle`, `clone_outside`
/// (a clone of an item that is not in the template), `vertical_orphan`. Warnings: `count_mismatch`,
/// `requires_mismatch`, `unused_nested_scene`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_validate_json(
    template_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let text = match unsafe { arg(template_json, "template", MAX_TEMPLATE) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let report = match serde_json::from_str::<Value>(text) {
            Ok(v) => template::validate(&v).to_json(),
            Err(e) => serde_json::json!({
                "ok": false,
                "errors": [{ "path": "", "code": "malformed_json", "message": format!("not valid JSON: {e}") }],
                "warnings": [],
            }),
        };
        // SAFETY: out_json was checked above.
        unsafe { write_string(out_json, &report.to_string()) }
    })
}

/// Adds a template to a collection: `{ "collection": <new collection>, "report": { ... } }`.
///
/// `options_json` may be null or empty (defaults) or an object: `scene_name` (text; default the
/// template scene's name), `derive_name` (default true: a taken name becomes `Name (2)`, `Name (3)`
/// ...; false makes a collision an error), `make_current` (default false), `supported_kinds` (list of
/// source kinds this build has; default every kind this library knows).
///
/// The report has `scene_index`, `scene_name`, `scenes_added`, `remapped_sources` (`scene`, `name`,
/// `from`, `to`), `renamed`, `missing_kinds`, `skipped` and `warnings`. Items of a kind that is not
/// supported are skipped and listed, never kept. Filters and transforms are copied unchanged.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_apply_json(
    collection_json: *const c_char,
    template_json: *const c_char,
    options_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let ctext = match unsafe { arg(collection_json, "collection", MAX_COLLECTION) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let ttext = match unsafe { arg(template_json, "template", MAX_TEMPLATE) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let otext = match optional(options_json, "options", MAX_OPTIONS) {
            Ok(t) => t,
            Err(c) => return c,
        };
        let opts = match ops::parse_options(otext, false) {
            Ok(o) => o,
            Err(e) => return failed(e),
        };
        let collection = match parse_collection(ctext, "the collection") {
            Ok(v) => v,
            Err(c) => return c,
        };
        let template = match store::parse_template(ttext) {
            Ok(t) => t,
            Err(e) => return failed(e),
        };
        match ops::apply(&collection, &template, &opts) {
            // SAFETY: out_json was checked above.
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(e) => failed(e),
        }
    })
}

/// Adds every scene of `source_collection` to `target_collection`:
/// `{ "collection": <merged>, "report": { ... } }`.
///
/// Every source gets a new id; scene names are de-duplicated as in `apply` (policy `rename`, the
/// default) or a scene whose name exists is left out (`"conflict": "skip"`); nested references are
/// rewritten; the target's current scene stays current. Options: `conflict` (`rename`|`skip`) and
/// `supported_kinds`. The report has `policy`, `scenes_added`, `merged`, `skipped_scenes`, `renamed`,
/// `remapped_sources`, `missing_kinds`, `skipped`, `current`, `current_scene` and `warnings`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_merge_json(
    target_collection_json: *const c_char,
    source_collection_json: *const c_char,
    options_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let ttext =
            match unsafe { arg(target_collection_json, "target collection", MAX_COLLECTION) } {
                Ok(t) => t,
                Err(c) => return c,
            };
        // SAFETY: caller contract.
        let stext =
            match unsafe { arg(source_collection_json, "source collection", MAX_COLLECTION) } {
                Ok(t) => t,
                Err(c) => return c,
            };
        let otext = match optional(options_json, "options", MAX_OPTIONS) {
            Ok(t) => t,
            Err(c) => return c,
        };
        let opts = match ops::parse_options(otext, true) {
            Ok(o) => o,
            Err(e) => return failed(e),
        };
        let target = match parse_collection(ttext, "the target collection") {
            Ok(v) => v,
            Err(c) => return c,
        };
        let source = match parse_collection(stext, "the source collection") {
            Ok(v) => v,
            Err(c) => return c,
        };
        match ops::merge(&target, &source, &opts) {
            // SAFETY: out_json was checked above.
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(e) => failed(e),
        }
    })
}

/// A string that may be null (then empty).
fn optional<'a>(
    ptr: *const c_char,
    what: &str,
    max: usize,
) -> Result<&'a str, FerrousTemplatesCode> {
    if ptr.is_null() {
        return Ok("");
    }
    // SAFETY: caller contract.
    unsafe { input_str(ptr, what, max) }
}

// ---- the store -----------------------------------------------------------------------------------

/// Lists the stored templates: `{ "schema": "ferrous.templates.list/1", "dir", "templates": [ {
/// "name", "ok", "title", "description", "author", "created_at", "source_count", "filter_count",
/// "requires", "bytes" } ] }`, sorted by name ignoring case. A damaged file is listed with
/// `ok: false` and an `error` instead of being hidden. A missing folder is an empty list.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_list_json(
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        match store::list() {
            // SAFETY: out_json was checked above.
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(e) => failed(e),
        }
    })
}

/// Saves a template under `name` (1 to 64 characters, no path characters or device names). The
/// template is validated and written atomically. Saving an existing name replaces it; a name that
/// differs only by case is `E_CONFLICT`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_save(
    name: *const c_char,
    template_json: *const c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        // SAFETY: caller contract.
        let name = match unsafe { arg(name, "name", MAX_NAME) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let text = match unsafe { arg(template_json, "template", MAX_TEMPLATE) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        match store::save(name, text) {
            Ok(()) => FERROUS_TEMPLATES_OK,
            Err(e) => failed(e),
        }
    })
}

/// Loads the template stored under `name`. A file that is not a valid template is `E_CORRUPT`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_load(
    name: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let name = match unsafe { arg(name, "name", MAX_NAME) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        match store::load(name) {
            // SAFETY: out_json was checked above.
            Ok(t) => unsafe { write_string(out_json, &t) },
            Err(e) => failed(e),
        }
    })
}

/// Deletes the template stored under `name`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_delete(name: *const c_char) -> FerrousTemplatesCode {
    guard(|| {
        // SAFETY: caller contract.
        let name = match unsafe { arg(name, "name", MAX_NAME) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        match store::delete(name) {
            Ok(()) => FERROUS_TEMPLATES_OK,
            Err(e) => failed(e),
        }
    })
}

/// Copies a template file (at most 8 MiB, validated) into the store under a name made from its
/// display name, and returns `{ "name": "<store name>" }`. An existing name is `E_CONFLICT`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_import(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        if let Err(code) = out_ptr(out_json) {
            return code;
        }
        // SAFETY: caller contract.
        let path = match unsafe { arg(path, "path", MAX_PATH) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        match store::import(Path::new(path)) {
            // SAFETY: out_json was checked above.
            Ok(name) => unsafe {
                write_string(out_json, &serde_json::json!({ "name": name }).to_string())
            },
            Err(e) => failed(e),
        }
    })
}

/// Writes the template stored under `name` to `path` (atomically; the folder must exist).
#[no_mangle]
pub unsafe extern "C" fn ferrous_templates_export(
    path: *const c_char,
    name: *const c_char,
) -> FerrousTemplatesCode {
    guard(|| {
        // SAFETY: caller contract.
        let path = match unsafe { arg(path, "path", MAX_PATH) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        // SAFETY: caller contract.
        let name = match unsafe { arg(name, "name", MAX_NAME) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        match store::export(Path::new(path), name) {
            Ok(()) => FERROUS_TEMPLATES_OK,
            Err(e) => failed(e),
        }
    })
}
