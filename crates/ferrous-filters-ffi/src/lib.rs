//! `ferrous-filters-ffi`: the data layer behind the Qt Filters panel.
//!
//! Pure data and file I/O, no GPU and no engine, so it builds and tests on any OS:
//!
//! * a **schema** (`ferrous.filters.schema/1`) of every video and audio filter, its parameters,
//!   ranges, units and defaults, to build the Add-filter menu and the parameter editors from;
//! * **validation** of a chain, with the guarantee that a chain that validates deserializes into
//!   `ferrous_core::filters::VideoFilters` / `AudioFilters`;
//! * **chain operations** (add, remove, move, enable, patch) on plain JSON, each returning the new
//!   chain, and **describe** rows for the list UI;
//! * named **presets** of chains in `filter-presets.json`.
//!
//! The schema's `kinds` hold only filters the renderer and the audio chain really run; anything in
//! `ferrous-core` without a pass is listed in `planned` so the panel never offers a filter that does
//! nothing.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_FILTERS_E_*` code with
//! the reason in `ferrous_filters_last_error()`. Strings out are Rust-owned and freed with
//! `ferrous_filters_string_free`. Strings in are non-empty NUL-terminated UTF-8. No panic crosses the
//! ABI. `kind` is `"video"` or `"audio"`. Indices are 0-based.

#![allow(clippy::missing_safety_doc)]

mod chain;
mod error;
mod presets;
mod schema;
mod strings;
mod table;
mod validate;

use std::ffi::{c_char, CString};
use std::path::{Path, PathBuf};

use chain::Fail;
use error::*;
use strings::{input_str, write_string};
use table::Table;

pub use error::{
    FerrousFiltersCode, FERROUS_FILTERS_ABI_VERSION, FERROUS_FILTERS_E_CORRUPT,
    FERROUS_FILTERS_E_EXISTS, FERROUS_FILTERS_E_INVALID, FERROUS_FILTERS_E_IO,
    FERROUS_FILTERS_E_NOT_FOUND, FERROUS_FILTERS_E_PANIC, FERROUS_FILTERS_E_RANGE,
    FERROUS_FILTERS_E_TOO_LARGE, FERROUS_FILTERS_E_VERSION, FERROUS_FILTERS_OK,
};

static VERSION_STRING: &str = concat!("ferrous-filters-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn store_dir() -> PathBuf {
    ferrous_core::paths::config_dir()
}

fn from_fail((code, msg): Fail) -> FerrousFiltersCode {
    fail(code, msg)
}

/// Runs one operation that takes `kind` and returns text.
fn text_op(
    kind: *const c_char,
    out: *mut *mut c_char,
    f: impl FnOnce(table::Media) -> Result<String, Fail>,
) -> FerrousFiltersCode {
    if out.is_null() {
        return fail(FERROUS_FILTERS_E_INVALID, "null output string pointer");
    }
    // SAFETY: out is non-null and writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    let kind = match unsafe { input_str(kind) } {
        Ok(k) => k,
        Err(c) => return c,
    };
    let media = match chain::parse_media(kind) {
        Ok(m) => m,
        Err(f) => return from_fail(f),
    };
    match f(media) {
        Ok(s) => unsafe { write_string(out, &s) },
        Err(f) => from_fail(f),
    }
}

/// ABI generation, `major << 16 | minor` (`0x00010000`). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_filters_abi_version() -> u32 {
    guard_value(0, || FERROUS_FILTERS_ABI_VERSION)
}

/// A static, NUL-terminated UTF-8 version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_filters_version_string() -> *const c_char {
    guard_value(std::ptr::null(), || VERSION_STRING.as_ptr().cast())
}

/// The calling thread's most recent error message, or null. Valid until the next
/// `ferrous_filters_*` call on this thread; do not free it. A successful call does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_filters_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_filters_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// The filter schema (`ferrous.filters.schema/1`): `{ "kinds": [ { id, label, media, category, help,
/// implemented, params: [ { id, label, help, kind, min, max, step, unit, default, options,
/// advanced, required, non_empty, max_length } ] } ], "planned": [ { id, media, label, reason } ],
/// "common": [ the `enabled` param ], "limits": {...} }`. `kinds` holds only filters that really
/// run. Build the Add menu and the editors from it once at startup.
///
/// # Safety
/// `out_json` must be writable. Free the result with `ferrous_filters_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_schema_json(
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        if out_json.is_null() {
            return fail(FERROUS_FILTERS_E_INVALID, "null output string pointer");
        }
        // SAFETY: out_json is non-null and writable.
        unsafe { write_string(out_json, &schema::schema_json().to_string()) }
    })
}

/// Validates a chain (a JSON array of filters) and returns `{"ok":bool,"errors":[{path,code,
/// message}],"warnings":[...]}`. Returns 0 even when the chain is invalid; a negative code means the
/// call itself failed (null, bad `kind`). Malformed JSON is reported as an error with code `json`.
/// Never touches the file system. `ok: true` guarantees that the chain deserializes into the real
/// `VideoFilters` / `AudioFilters`.
///
/// # Safety
/// Pointers must be valid; free `out_json` with `ferrous_filters_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_validate_json(
    kind: *const c_char,
    filters_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let text = match unsafe { input_str(filters_json) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        text_op(kind, out_json, |media| {
            let report = match chain::parse_json(text, "the chain") {
                Ok(v) => {
                    let r = validate::validate_chain(Table::get(), media, &v);
                    if r.errors.is_empty() {
                        // The guarantee, checked rather than assumed.
                        chain::typed_check(media, &v)
                            .map_err(|e| chain::invalid(format!("{e:#}")))?;
                    }
                    r
                }
                Err((FERROUS_FILTERS_E_TOO_LARGE, m)) => {
                    return Err((FERROUS_FILTERS_E_TOO_LARGE, m))
                }
                Err((_, message)) => validate::Report {
                    errors: vec![validate::Issue {
                        path: String::new(),
                        code: "json",
                        message,
                    }],
                    warnings: Vec::new(),
                },
            };
            Ok(report.to_json().to_string())
        })
    })
}

/// The only call that looks at the file system: like `ferrous_filters_validate_json`, plus a
/// `missing_file` error for every path setting (LUT file, VST3 bundle) that does not exist.
///
/// # Safety
/// As `ferrous_filters_validate_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_check_paths_json(
    kind: *const c_char,
    filters_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let text = match unsafe { input_str(filters_json) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        text_op(kind, out_json, |media| {
            let v = chain::parse_json(text, "the chain")?;
            let mut report = validate::validate_chain(Table::get(), media, &v);
            report
                .errors
                .extend(validate::check_paths(Table::get(), media, &v));
            Ok(report.to_json().to_string())
        })
    })
}

/// Appends a filter and returns the new chain. Missing settings take the schema default and a
/// missing `enabled` is true, so `{"kind":"scroll"}` is a complete request. An incomplete filter
/// (a LUT with no file) is accepted; every other problem is `FERROUS_FILTERS_E_INVALID`.
///
/// # Safety
/// Pointers must be valid; free `out_chain` with `ferrous_filters_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_add(
    kind: *const c_char,
    chain_json: *const c_char,
    filter_json: *const c_char,
    out_chain: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let (c, f) = match (unsafe { input_str(chain_json) }, unsafe {
            input_str(filter_json)
        }) {
            (Ok(c), Ok(f)) => (c, f),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        text_op(kind, out_chain, |media| {
            chain::add(Table::get(), media, c, f)
        })
    })
}

/// Removes the filter at `index`. `FERROUS_FILTERS_E_RANGE` when it is outside the chain.
///
/// # Safety
/// As `ferrous_filters_add`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_remove(
    kind: *const c_char,
    chain_json: *const c_char,
    index: u32,
    out_chain: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let c = match unsafe { input_str(chain_json) } {
            Ok(c) => c,
            Err(code) => return code,
        };
        text_op(kind, out_chain, |media| {
            chain::remove(Table::get(), media, c, index)
        })
    })
}

/// Moves the filter at `from` so it ends up at index `to` (both must be inside the chain).
/// `from == to` returns the chain unchanged.
///
/// # Safety
/// As `ferrous_filters_add`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_move(
    kind: *const c_char,
    chain_json: *const c_char,
    from: u32,
    to: u32,
    out_chain: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let c = match unsafe { input_str(chain_json) } {
            Ok(c) => c,
            Err(code) => return code,
        };
        text_op(kind, out_chain, |media| {
            chain::move_to(Table::get(), media, c, from, to)
        })
    })
}

/// Turns the filter at `index` on or off.
///
/// # Safety
/// As `ferrous_filters_add`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_set_enabled(
    kind: *const c_char,
    chain_json: *const c_char,
    index: u32,
    enabled: bool,
    out_chain: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let c = match unsafe { input_str(chain_json) } {
            Ok(c) => c,
            Err(code) => return code,
        };
        text_op(kind, out_chain, |media| {
            chain::set_enabled(Table::get(), media, c, index, enabled)
        })
    })
}

/// Shallow merge of `patch_json` (an object of settings, and optionally `enabled`) into the filter
/// at `index`. A setting the filter does not have, or a changed `kind`, is refused.
///
/// # Safety
/// As `ferrous_filters_add`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_patch(
    kind: *const c_char,
    chain_json: *const c_char,
    index: u32,
    patch_json: *const c_char,
    out_chain: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let (c, p) = match (unsafe { input_str(chain_json) }, unsafe {
            input_str(patch_json)
        }) {
            (Ok(c), Ok(p)) => (c, p),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        text_op(kind, out_chain, |media| {
            chain::patch(Table::get(), media, c, index, p)
        })
    })
}

/// One row per filter for the list UI: `{"schema":"ferrous.filters.rows/1","rows":[{index, id,
/// label, enabled, summary, incomplete, valid, error}]}`. `summary` is a human line such as
/// `Chroma Key · similarity 400`. Lenient: an invalid filter still gets a row.
///
/// # Safety
/// As `ferrous_filters_add`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_describe_json(
    kind: *const c_char,
    chain_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let c = match unsafe { input_str(chain_json) } {
            Ok(c) => c,
            Err(code) => return code,
        };
        text_op(kind, out_json, |media| {
            chain::describe(Table::get(), media, c).map(|v| v.to_string())
        })
    })
}

/// Lists presets: `{"schema","path","presets":[{name,kind,count,created_unix_secs,bytes}]}`.
///
/// # Safety
/// `out_json` must be writable; free it with `ferrous_filters_string_free`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_presets_json(
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        if out_json.is_null() {
            return fail(FERROUS_FILTERS_E_INVALID, "null output string pointer");
        }
        match presets::list(Table::get(), &store_dir()) {
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(f) => from_fail(f),
        }
    })
}

/// Saves `chain_json` as a new preset for `kind`. `FERROUS_FILTERS_E_EXISTS` if the name is taken
/// (case-insensitive).
///
/// # Safety
/// Pointers must be valid NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_preset_save(
    name: *const c_char,
    kind: *const c_char,
    chain_json: *const c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let (n, k, c) = match (
            unsafe { input_str(name) },
            unsafe { input_str(kind) },
            unsafe { input_str(chain_json) },
        ) {
            (Ok(n), Ok(k), Ok(c)) => (n, k, c),
            (Err(code), _, _) | (_, Err(code), _) | (_, _, Err(code)) => return code,
        };
        let media = match chain::parse_media(k) {
            Ok(m) => m,
            Err(f) => return from_fail(f),
        };
        match presets::save(Table::get(), &store_dir(), n, media, c) {
            Ok(()) => FERROUS_FILTERS_OK,
            Err(f) => from_fail(f),
        }
    })
}

/// Returns a preset as `{"name","kind","filters":[...]}`. Check `kind` before applying it.
///
/// # Safety
/// As `ferrous_filters_presets_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_preset_load(
    name: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        if out_json.is_null() {
            return fail(FERROUS_FILTERS_E_INVALID, "null output string pointer");
        }
        let n = match unsafe { input_str(name) } {
            Ok(n) => n,
            Err(c) => return c,
        };
        match presets::load(Table::get(), &store_dir(), n) {
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(f) => from_fail(f),
        }
    })
}

/// Deletes a preset.
///
/// # Safety
/// `name` must be a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_preset_delete(name: *const c_char) -> FerrousFiltersCode {
    guard(|| {
        let n = match unsafe { input_str(name) } {
            Ok(n) => n,
            Err(c) => return c,
        };
        match presets::delete(Table::get(), &store_dir(), n) {
            Ok(()) => FERROUS_FILTERS_OK,
            Err(f) => from_fail(f),
        }
    })
}

/// Imports an exported preset file (at most 1 MiB). All or nothing. `out_json` receives the JSON
/// array of imported names.
///
/// # Safety
/// As `ferrous_filters_presets_json`; `path` must be a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_preset_import(
    path: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousFiltersCode {
    guard(|| {
        if out_json.is_null() {
            return fail(FERROUS_FILTERS_E_INVALID, "null output string pointer");
        }
        let p = match unsafe { input_str(path) } {
            Ok(p) => p,
            Err(c) => return c,
        };
        match presets::import(Table::get(), &store_dir(), Path::new(p)) {
            Ok(names) => unsafe {
                write_string(
                    out_json,
                    &serde_json::to_string(&names).unwrap_or_else(|_| "[]".into()),
                )
            },
            Err(f) => from_fail(f),
        }
    })
}

/// Writes one preset to `path` as a standalone file other installs can import.
///
/// # Safety
/// Pointers must be valid NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn ferrous_filters_preset_export(
    path: *const c_char,
    name: *const c_char,
) -> FerrousFiltersCode {
    guard(|| {
        let (p, n) = match (unsafe { input_str(path) }, unsafe { input_str(name) }) {
            (Ok(p), Ok(n)) => (p, n),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        match presets::export(Table::get(), &store_dir(), Path::new(p), n) {
            Ok(()) => FERROUS_FILTERS_OK,
            Err(f) => from_fail(f),
        }
    })
}

#[cfg(test)]
mod tests;
