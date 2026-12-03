//! Preview configuration and the A0 CPU pull path.
//!
//! Phase 1 exposes the configuration struct and pull signatures. `ferrous_preview_copy_rgba`
//! returns `FERROUS_E_AGAIN` (no frame) until the engine's `PreviewFrame` is wired in Phase 2;
//! it intentionally does not log, because the shell calls it every frame.

use std::ffi::c_void;

use crate::engine::{stub, FerrousEngine};
use crate::error::{begin, guard, FerrousCode, FERROUS_E_AGAIN, FERROUS_E_INVALID};

/// Preview sizing for the main and vertical canvases. Set `struct_size` to
/// `sizeof(FerrousPreviewConfig)`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousPreviewConfig {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    /// Draw the program canvas (non-zero = yes).
    pub main: u8,
    /// Draw the vertical canvas (non-zero = yes).
    pub vertical: u8,
    /// Preview frame cap; 0 = engine default.
    pub max_fps: u32,
    /// Program preview width in pixels, rounded to 64 by the engine.
    pub width_px: u32,
    /// Vertical preview width in pixels.
    pub vertical_width_px: u32,
}

/// Applies a preview configuration.
///
/// # Safety
/// `handle` must be live; `config` must point to a valid `FerrousPreviewConfig`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_set_config(
    handle: *mut FerrousEngine,
    config: *const FerrousPreviewConfig,
) -> FerrousCode {
    begin();
    guard(|| {
        if config.is_null() {
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller guarantees a valid struct pointer.
        let config = unsafe { &*config };
        if config.struct_size != 0
            && (config.struct_size as usize) < std::mem::size_of::<FerrousPreviewConfig>()
        {
            return FERROUS_E_INVALID;
        }
        stub(handle, "ferrous_preview_set_config")
    })
}

/// Copies the newest RGBA8 preview frame into `dst`.
///
/// On success `*width`/`*height` describe the frame and `*serial` is its increasing serial.
/// Phase 1 validates the pointers, zeroes the outputs and always returns
/// `FERROUS_E_AGAIN` (no frame is produced yet); `dst`/`capacity` are not written. Returning
/// "again" rather than "unsupported" keeps the per-frame caller quiet.
///
/// # Safety
/// `dst` must be writable for `capacity` bytes; `width`/`height`/`serial` must be writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_copy_rgba(
    handle: *mut FerrousEngine,
    dst: *mut u8,
    capacity: usize,
    width: *mut u32,
    height: *mut u32,
    serial: *mut u64,
) -> FerrousCode {
    begin();
    guard(|| {
        if handle.is_null()
            || dst.is_null()
            || width.is_null()
            || height.is_null()
            || serial.is_null()
        {
            return FERROUS_E_INVALID;
        }
        let _ = capacity;
        // SAFETY: writable per the contract.
        unsafe {
            *width = 0;
            *height = 0;
            *serial = 0;
        }
        // TODO(Phase 2): lock the engine, clone `Engine::preview()`'s Arc, unlock, then copy
        // `width * height * 4` bytes into `dst` and return the frame's serial.
        FERROUS_E_AGAIN
    })
}

/// Creates/attaches a native child HWND for the GPU preview (plan A).
///
/// # Safety
/// `handle` must be live; `child_hwnd` must be a valid HWND owned by the caller.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_attach_hwnd(
    handle: *mut FerrousEngine,
    child_hwnd: *mut c_void,
    width: u32,
    height: u32,
    vsync: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        if child_hwnd.is_null() {
            return FERROUS_E_INVALID;
        }
        let _ = (width, height, vsync);
        stub(handle, "ferrous_preview_attach_hwnd")
    })
}

/// Resizes the attached preview surface (physical pixels).
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_resize(
    handle: *mut FerrousEngine,
    width: u32,
    height: u32,
) -> FerrousCode {
    begin();
    guard(|| {
        let _ = (width, height);
        stub(handle, "ferrous_preview_resize")
    })
}

/// Shows or hides the attached preview.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_set_visible(
    handle: *mut FerrousEngine,
    visible: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        let _ = visible;
        stub(handle, "ferrous_preview_set_visible")
    })
}

/// Detaches and destroys the preview surface. Never touches the caller's HWND.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_detach(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| stub(handle, "ferrous_preview_detach"));
}
