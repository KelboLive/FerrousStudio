//! `ferrous-multiview-ffi`: configuration and geometry of the multiview grid and projector
//! targets.
//!
//! Pure data and integer math: no GPU, no engine, no window system, so it builds and tests on any
//! OS. It is the contract the Qt multiview/projector panels use now and the P1-6 auxiliary
//! renderer will use later: both take the **same JSON** and the **same rectangles**, so the UI
//! preview and the rendered output cannot disagree. **It does not reimplement the compositor's
//! transform math**; it computes UI/auxiliary geometry only (see `geometry.rs`). It opens no
//! window and composes no picture: projectors are configuration here, not a renderer.
//!
//! Documents: `ferrous.multiview/1` (grid + tile-targeted projectors) and `ferrous.multiview/2`
//! (the same grid, a flattened-grid `output`, and projector windows that show a set of tiles on a
//! display). The version is the document's `schema`; absent means `/1`, so a `/1`-only client
//! keeps working. `upgrade` turns a `/1` document into `/2` (same grid, no projectors). Validation
//! reports every problem with the path of the field. Geometry
//! (`ferrous.multiview.geometry/1`) is deterministic: the same config and canvas always give the
//! same bytes.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_MULTIVIEW_E_*` code
//! with the reason in `ferrous_multiview_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_multiview_string_free`. Strings in are NUL-terminated
//! UTF-8, at most 1 MiB. No panic crosses the ABI.

#![allow(clippy::missing_safety_doc)]

mod config;
mod error;
mod geometry;
mod sheet;
mod strings;
mod validate;

#[cfg(test)]
mod tests;

use std::ffi::c_char;

use error::*;
use serde_json::json;
use strings::{input_str, write_string};

pub use error::{
    FerrousMultiviewCode, FERROUS_MULTIVIEW_ABI_VERSION, FERROUS_MULTIVIEW_E_CONFIG,
    FERROUS_MULTIVIEW_E_INVALID, FERROUS_MULTIVIEW_E_PANIC, FERROUS_MULTIVIEW_E_RANGE,
    FERROUS_MULTIVIEW_E_TOO_LARGE, FERROUS_MULTIVIEW_OK,
};

static VERSION_STRING: &str = concat!("ferrous-multiview-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousMultiviewCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_MULTIVIEW_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_multiview_abi_version() -> u32 {
    guard_value(0, || FERROUS_MULTIVIEW_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_multiview_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_multiview_last_error() -> *const c_char {
    thread_local! {
        static HOLD: std::cell::RefCell<Option<std::ffi::CString>> = const { std::cell::RefCell::new(None) };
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
pub unsafe extern "C" fn ferrous_multiview_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

/// The default `ferrous.multiview/1` config as JSON. It validates. Kept unchanged for `/1`-only
/// clients; use `ferrous_multiview_config_v2_json` for the `/2` shape.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_config_json(
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let text = serde_json::to_string_pretty(&config::Document::default().to_json())
            .unwrap_or_default();
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &text) }
    })
}

/// The default `ferrous.multiview/2` config as JSON: the default grid, the default `output`
/// (1920x1080, 30 fps, grid background) and no projectors. It validates.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_config_v2_json(
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let doc = config::Document::V2 {
            grid: config::Grid::default(),
            output: config::Output::default(),
            projectors: Vec::new(),
        };
        let text = serde_json::to_string_pretty(&doc.to_json()).unwrap_or_default();
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &text) }
    })
}

fn validation_json(
    doc: &config::Document,
    issues: &[validate::Issue],
    displays: Option<u32>,
) -> serde_json::Value {
    let errors: Vec<_> = issues
        .iter()
        .map(|i| json!({ "path": i.path, "code": i.code, "message": i.message }))
        .collect();
    let mut v = json!({
        "ok": issues.is_empty(),
        "schema": doc.version(),
        "errors": errors,
    });
    if let Some(n) = displays {
        v["displays"] = json!((0..n).collect::<Vec<u32>>());
    }
    v
}

/// Validates a config of either version. Returns 0 with
/// `{"ok": bool, "schema": "ferrous.multiview/1"|"ferrous.multiview/2", "errors": [{"path","code","message"}]}`
/// whether or not the config is valid; the error codes are `E_INVALID` (null/non-UTF-8 argument)
/// and `E_TOO_LARGE` only. Text that is not JSON is a result (`invalid_json`), not an API error.
/// A `/2` projector's `display` is checked to be a bounded integer here; whether that display
/// exists needs `ferrous_multiview_validate_displays_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_validate_json(
    config_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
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
        let (doc, issues) = validate::parse(text);
        let v = validation_json(&doc, &issues, None);
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Validates a config against the shell's `display_count` connected displays (1..). `/2`
/// projectors must name an existing display, so a bad index is `display_missing` on
/// `projectors[i].display` and the result carries `"displays": [0, 1, ...]`. `/1` projectors name
/// displays by string id, so the count does not apply to them. `E_INVALID` for a display count of
/// 0 or a bad argument.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_validate_displays_json(
    config_json: *const c_char,
    display_count: u32,
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        if display_count == 0 {
            return fail(
                FERROUS_MULTIVIEW_E_INVALID,
                "display_count must be at least 1",
            );
        }
        // SAFETY: caller contract.
        let text = match unsafe { input_str(config_json, "config_json", config::MAX_CONFIG_BYTES) }
        {
            Ok(t) => t,
            Err(c) => return c,
        };
        let (doc, issues) = validate::parse_with_displays(text, display_count);
        let v = validation_json(&doc, &issues, Some(display_count));
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Upgrades a config of either version to `ferrous.multiview/2`. The grid, tiles, labels and safe
/// area are carried unchanged; a `/1` document's projectors are **not** carried (a `/1` projector
/// named a `target` and a display string id, which `/2` does not have), and `output` takes the
/// defaults. A `/2` document is returned unchanged. `E_CONFIG` if the input does not validate
/// (the first failing path is in the last error); the input is not modified.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_upgrade_json(
    config_json: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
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
        let (doc, issues) = validate::parse(text);
        if let Some(first) = issues.first() {
            let more = if issues.len() > 1 {
                format!(" (and {} more)", issues.len() - 1)
            } else {
                String::new()
            };
            return fail(
                FERROUS_MULTIVIEW_E_CONFIG,
                format!(
                    "config does not validate: {}: {}{more}",
                    first.path, first.message
                ),
            );
        }
        let v = doc.upgraded().to_json();
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Computes the grid and every tile's rectangles for a canvas of `canvas_width` x `canvas_height`
/// pixels (64 x 36 to 16384 x 16384), from a `/1` or `/2` config (the grid and tiles are identical
/// in both). For a `/2` config, pass its `output.width`/`output.height` when laying out the
/// flattened grid. `E_CONFIG` if the config does not validate (the first failing path is in the
/// last error), `E_RANGE` for a canvas outside the limits.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_geometry_json(
    config_json: *const c_char,
    canvas_width: u32,
    canvas_height: u32,
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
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
        let in_range = (config::MIN_CANVAS_W..=config::MAX_CANVAS).contains(&canvas_width)
            && (config::MIN_CANVAS_H..=config::MAX_CANVAS).contains(&canvas_height);
        if !in_range {
            return fail(
                FERROUS_MULTIVIEW_E_RANGE,
                format!(
                    "canvas {canvas_width}x{canvas_height} is outside {}x{} to {}x{}",
                    config::MIN_CANVAS_W,
                    config::MIN_CANVAS_H,
                    config::MAX_CANVAS,
                    config::MAX_CANVAS
                ),
            );
        }
        let (doc, issues) = validate::parse(text);
        if let Some(first) = issues.first() {
            let more = if issues.len() > 1 {
                format!(" (and {} more)", issues.len() - 1)
            } else {
                String::new()
            };
            return fail(
                FERROUS_MULTIVIEW_E_CONFIG,
                format!(
                    "config does not validate: {}: {}{more}",
                    first.path, first.message
                ),
            );
        }
        let v = geometry::compute(doc.grid(), canvas_width, canvas_height);
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Computes the tile-sized picture a live multiview grid draws and every tile's placement in the
/// sheet, with the integer cost block (`ferrous.multiview.sheet/1`).
///
/// `sheet_width` x `sheet_height` is the canvas the grid is laid out in (the dock's 16:9 preview);
/// `tile_width` is the width of the one picture the engine composes (`16..=4096`), and its height
/// is derived from the sheet's aspect so the picture is a scaled copy of the canvas rather than a
/// crop. The rectangles are the same ones `ferrous_multiview_geometry_json` returns for that
/// sheet; this call only adds the tile size and the cost. `E_CONFIG` if the config does not
/// validate (the first failing path is in the last error), `E_RANGE` for a sheet size or tile
/// width outside the limits.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_sheet_json(
    config_json: *const c_char,
    sheet_width: u32,
    sheet_height: u32,
    tile_width: u32,
    out_json: *mut *mut c_char,
) -> FerrousMultiviewCode {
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
        let (doc, issues) = validate::parse(text);
        if let Some(first) = issues.first() {
            let more = if issues.len() > 1 {
                format!(" (and {} more)", issues.len() - 1)
            } else {
                String::new()
            };
            return fail(
                FERROUS_MULTIVIEW_E_CONFIG,
                format!(
                    "config does not validate: {}: {}{more}",
                    first.path, first.message
                ),
            );
        }
        match sheet::compute(doc.grid(), sheet_width, sheet_height, tile_width) {
            // SAFETY: out_json checked above.
            Ok(v) => unsafe { write_string(out_json, &v.to_string()) },
            Err(error) => fail(FERROUS_MULTIVIEW_E_RANGE, error.to_string()),
        }
    })
}
