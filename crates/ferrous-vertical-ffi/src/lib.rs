//! `ferrous-vertical-ffi`: the data and geometry the Qt vertical-canvas editor needs.
//!
//! No GPU, no engine: it suggests placements and refuses invalid ones; the shell stores them in the
//! scene's `vertical` list and the engine renders from that same list. **The engine is the
//! renderer, this crate is the opinion**: it only chooses `x`, `y`, `scale_x`, `scale_y` of the
//! engine's own `Transform` (everything else is carried over untouched) and never computes pixels.
//! What it writes is checked against `ferrous_core::scene::VerticalPlacement` in the tests.
//!
//! Documents: `ferrous.vertical.presets/1`, `.defaults/1`, `.plan/1` (see the README). Output is
//! deterministic: the same scene and canvas give the same bytes.
//!
//! Conventions: functions returning `int32_t` return 0 or a negative `FERROUS_VERTICAL_E_*` code
//! with the reason in `ferrous_vertical_last_error()` (a later success does not clear it). Strings
//! out are Rust-owned and freed with `ferrous_vertical_string_free`. Strings in are NUL-terminated
//! UTF-8, at most 1 MiB. No panic crosses the ABI.

#![allow(clippy::missing_safety_doc)]

mod error;
mod model;
mod output;
mod plan;
mod presets;
mod strings;
mod validate;

#[cfg(test)]
mod tests;

use std::ffi::c_char;

use error::*;
use strings::{input_str, write_string};

pub use error::{
    FerrousVerticalCode, FERROUS_VERTICAL_ABI_VERSION, FERROUS_VERTICAL_E_INVALID,
    FERROUS_VERTICAL_E_MODE, FERROUS_VERTICAL_E_PANIC, FERROUS_VERTICAL_E_RANGE,
    FERROUS_VERTICAL_E_SCENE, FERROUS_VERTICAL_E_TOO_LARGE, FERROUS_VERTICAL_OK,
};

static VERSION_STRING: &str = concat!("ferrous-vertical-ffi ", env!("CARGO_PKG_VERSION"), "\0");

fn out_ptr(out: *mut *mut c_char) -> Result<(), FerrousVerticalCode> {
    if out.is_null() {
        return Err(fail(
            FERROUS_VERTICAL_E_INVALID,
            "null output string pointer",
        ));
    }
    // SAFETY: non-null, writable per the contract.
    unsafe { *out = std::ptr::null_mut() };
    Ok(())
}

/// The ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_vertical_abi_version() -> u32 {
    guard_value(0, || FERROUS_VERTICAL_ABI_VERSION)
}

/// A static, NUL-terminated version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_vertical_version_string() -> *const c_char {
    VERSION_STRING.as_ptr().cast()
}

/// The calling thread's last error message, or null if there has been none. Valid until the next
/// failing call on the same thread; do not free it. A later success does not clear it.
#[no_mangle]
pub extern "C" fn ferrous_vertical_last_error() -> *const c_char {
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
pub unsafe extern "C" fn ferrous_vertical_string_free(s: *mut c_char) {
    if !s.is_null() {
        let _ = std::panic::catch_unwind(|| {
            // SAFETY: the pointer came from CString::into_raw in write_string.
            drop(unsafe { std::ffi::CString::from_raw(s) });
        });
    }
}

fn canvas_check(w: u32, h: u32) -> Result<(u32, u32), FerrousVerticalCode> {
    if model::canvas_ok(w, h) {
        Ok((w, h))
    } else {
        Err(fail(
            FERROUS_VERTICAL_E_RANGE,
            format!(
                "canvas {w}x{h} is outside {0}x{0} to {1}x{1}",
                model::MIN_CANVAS,
                model::MAX_CANVAS
            ),
        ))
    }
}

fn load(scene_json: *const c_char) -> Result<model::Input, FerrousVerticalCode> {
    // SAFETY: caller contract.
    let text = unsafe { input_str(scene_json, "scene_json", model::MAX_SCENE_BYTES) }?;
    model::parse(text).map_err(|m| fail(FERROUS_VERTICAL_E_SCENE, m))
}

/// The canvas presets as JSON (`ferrous.vertical.presets/1`): 9:16 at 1080x1920 and 720x1280, 1:1,
/// 4:5 and a portrait custom entry, each with `width`, `height`, `label` and an ADVISORY
/// `safe_area` (`top`/`bottom` pixels of platform chrome). The source of the numbers is in
/// `safe_area_source`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vertical_presets_json(
    out_json: *mut *mut c_char,
) -> FerrousVerticalCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &presets::presets().to_string()) }
    })
}

/// Default placements for every item of a scene on a `canvas_width` x `canvas_height` vertical
/// canvas (`ferrous.vertical.defaults/1`). `scene_json` is a scene object, or an envelope
/// `{"scene", "main_canvas", "sizes"}` (see the README). `mode` is "fit", "fill", "stretch" or
/// "centre". `placements` holds exactly the scene's `vertical` entries; `items`, `cropped`,
/// `hidden`, `skipped` and `notes` explain them. Existing placements in the scene are ignored.
/// `E_SCENE` if the scene does not load as the engine's scene type, `E_MODE` for another mode,
/// `E_RANGE` for a canvas outside 144..=16384.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vertical_defaults_json(
    scene_json: *const c_char,
    canvas_width: u32,
    canvas_height: u32,
    mode: *const c_char,
    out_json: *mut *mut c_char,
) -> FerrousVerticalCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let mode_text = match unsafe { input_str(mode, "mode", 32) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let Some(mode) = model::Mode::parse(mode_text) else {
            return fail(
                FERROUS_VERTICAL_E_MODE,
                format!("mode \"{mode_text}\" is not one of fit, fill, stretch, centre"),
            );
        };
        let canvas = match canvas_check(canvas_width, canvas_height) {
            Ok(c) => c,
            Err(c) => return c,
        };
        let input = match load(scene_json) {
            Ok(i) => i,
            Err(c) => return c,
        };
        let plan = plan::build(&input, mode, canvas, false);
        let v = output::render("ferrous.vertical.defaults/1", &input, mode, canvas, &plan);
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}

/// Validates a scene's vertical layout for a canvas. Returns 0 with
/// `{"ok", "errors": [{"path","code","message"}], "warnings": [... "source"]}` whether or not the
/// layout is valid; the API errors are `E_INVALID` (null/non-UTF-8 argument) and `E_TOO_LARGE`
/// only. Text that is not JSON, a zero canvas and a placement that does not load into the engine's
/// types are results, not API errors.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vertical_validate_json(
    scene_json: *const c_char,
    canvas_width: u32,
    canvas_height: u32,
    out_json: *mut *mut c_char,
) -> FerrousVerticalCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        // SAFETY: caller contract.
        let text = match unsafe { input_str(scene_json, "scene_json", model::MAX_SCENE_BYTES) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let r = validate::validate(text, (canvas_width, canvas_height));
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &r.to_json().to_string()) }
    })
}

/// The editor's starting point (`ferrous.vertical.plan/1`): a placement for every item with a
/// picture, keeping the scene's existing placements (`origin` "existing") and filling the rest
/// with the defaults of the envelope's `mode` ("fit" if absent), plus `cropped` (partly off the
/// canvas), `hidden` (and why) and `skipped` lists. Errors as `ferrous_vertical_defaults_json`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vertical_plan_json(
    scene_json: *const c_char,
    canvas_width: u32,
    canvas_height: u32,
    out_json: *mut *mut c_char,
) -> FerrousVerticalCode {
    guard(|| {
        if let Err(c) = out_ptr(out_json) {
            return c;
        }
        let canvas = match canvas_check(canvas_width, canvas_height) {
            Ok(c) => c,
            Err(c) => return c,
        };
        let input = match load(scene_json) {
            Ok(i) => i,
            Err(c) => return c,
        };
        let mode_text = input.mode.clone().unwrap_or_else(|| "fit".to_string());
        let Some(mode) = model::Mode::parse(&mode_text) else {
            return fail(
                FERROUS_VERTICAL_E_MODE,
                format!("mode \"{mode_text}\" is not one of fit, fill, stretch, centre"),
            );
        };
        let plan = plan::build(&input, mode, canvas, true);
        let v = output::render("ferrous.vertical.plan/1", &input, mode, canvas, &plan);
        // SAFETY: out_json checked above.
        unsafe { write_string(out_json, &v.to_string()) }
    })
}
