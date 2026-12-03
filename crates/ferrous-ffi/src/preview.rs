//! Preview configuration, the A0 CPU pull path, and the shared D3D12 preview.
//!
//! The production preview is a shareable D3D12 texture ring owned by the engine compositor. Qt
//! opens the NT handles on its own D3D11 device, waits on the shared fence, samples the texture in
//! a `QSGSimpleTextureNode`, and signals the slot free from `afterFrameEnd`. The full protocol and
//! the C struct are documented in `README.md` and `include/ferrous.h`.
//!
//! The shared path is opt-in: until [`ferrous_preview_shared_enable`] (or the
//! `FERROUS_SHARED_CANVAS=1` engine env var) is used, the compositor keeps using its private
//! canvas exactly as before.

use std::ffi::c_void;

use ferrous_engine::{PreviewConfig, SharedPreview, SharedPreviewConfig, SharedPreviewFormat};

use crate::engine::{as_ref, remember_error, FerrousEngine};
use crate::error::{
    begin, guard, FerrousCode, FERROUS_E_AGAIN, FERROUS_E_INVALID, FERROUS_E_UNSUPPORTED,
    FERROUS_OK,
};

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

/// Request for the shared preview ring. Set `struct_size` to
/// `sizeof(FerrousSharedPreviewConfig)` and `format` to 0 or
/// [`FERROUS_PREVIEW_FORMAT_BGRA8`].
///
/// `width`/`height` are hints; the ring is allocated at the compositor canvas size
/// (`video.base_width` x `video.base_height`) and the real size is reported by
/// [`ferrous_preview_shared_acquire`]. Enabling a different format or size creates a new
/// generation once the compositor can render it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousSharedPreviewConfig {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    /// `0`/`FERROUS_PREVIEW_FORMAT_BGRA8`; `FERROUS_PREVIEW_FORMAT_RGBA16F` is reserved and
    /// currently returns `FERROUS_E_UNSUPPORTED`.
    pub format: u32,
}

/// BGRA8 (`DXGI_FORMAT_B8G8R8A8_UNORM`), the engine's compositor canvas format.
pub const FERROUS_PREVIEW_FORMAT_BGRA8: u32 = 1;
/// RGBA16F (`DXGI_FORMAT_R16G16B16A16_FLOAT`), reserved for a future HDR canvas.
pub const FERROUS_PREVIEW_FORMAT_RGBA16F: u32 = 2;

/// One submitted slot of the shared preview ring.
///
/// All handles are borrowed from the engine and stay valid while the generation is acquired; the
/// caller must duplicate an NT handle with `DuplicateHandle` before keeping it past
/// [`ferrous_preview_shared_release`], and must never `CloseHandle` the values returned here. The
/// pointers are `HANDLE` values (`void*`), not owned allocations.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousSharedPreview {
    /// Set by the ABI to `sizeof(FerrousSharedPreview)`.
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    /// [`FERROUS_PREVIEW_FORMAT_BGRA8`] or [`FERROUS_PREVIEW_FORMAT_RGBA16F`] (the DXGI format
    /// is `B8G8R8A8_UNORM` / `R16G16B16A16_FLOAT`; the raw `DXGI_FORMAT` value is not exported).
    pub format: u32,
    /// Ring depth (3).
    pub ring_size: u32,
    /// Ring slot index in `0..ring_size`.
    pub slot: u32,
    /// Changes when the ring is recreated (resize, format switch, re-enable).
    pub generation: u64,
    /// NT texture handle (`ID3D12Device::CreateSharedHandle`); open with
    /// `ID3D11Device1::OpenSharedResource1` on the adapter whose LUID is `adapter_luid`.
    pub texture_handle: *mut c_void,
    /// NT fence handle for this slot; open with `ID3D11Device5::OpenSharedFence`.
    pub fence_handle: *mut c_void,
    /// The producing adapter's LUID. If the Qt device's LUID differs, opening the handles fails;
    /// fall back to the CPU preview instead of guessing.
    pub adapter_luid: i64,
    /// Wait for the shared fence to reach this value before sampling the texture.
    pub signal_value: u64,
    /// Signal the shared fence with this value after the sampling commands have been submitted
    /// (from `afterFrameEnd`, not `afterRendering`). Always `signal_value + 1`; the producer waits
    /// for it before reusing the slot.
    pub free_value: u64,
    /// Producer frame counter, for diagnostics only.
    pub serial: u64,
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
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let cfg = PreviewConfig {
            enabled: config.main != 0 || config.vertical != 0,
            main: config.main != 0,
            vertical: config.vertical != 0,
            max_fps: config.max_fps,
            width: config.width_px.max(16),
            vertical_width: config.vertical_width_px.max(16),
        };
        match handle.inner.try_with_running(|engine| {
            engine.set_preview_config(cfg);
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Copies the newest RGBA8 preview frame into `dst` (the A0 CPU fallback).
///
/// Phase 1 validates the pointers, zeroes the outputs and always returns
/// `FERROUS_E_AGAIN` (the engine's CPU `PreviewFrame` is not wired into the FFI yet);
/// `dst`/`capacity` are not written. Returning "again" rather than "unsupported" keeps the
/// per-frame caller quiet. The shared path does not use this call.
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

/// Enables (or reconfigures) the shareable D3D12 preview ring.
///
/// Returns `FERROUS_OK` when the request was queued, `FERROUS_E_UNSUPPORTED` when the renderer is
/// known not to be Direct3D 12 (or the format is not implemented), and `FERROUS_E_INVALID` for
/// bad pointers/struct sizes. The render thread creates the ring on its next frame; poll
/// [`ferrous_preview_shared_acquire`] until it returns `FERROUS_OK`.
///
/// Enabling/reconfiguring while previous generations are acquired is safe: the engine keeps the
/// old ring alive until those generations are released.
///
/// # Safety
/// `handle` must be live; `config` must point to a valid `FerrousSharedPreviewConfig`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_shared_enable(
    handle: *mut FerrousEngine,
    config: *const FerrousSharedPreviewConfig,
) -> FerrousCode {
    begin();
    guard(|| {
        if config.is_null() {
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller guarantees a valid struct pointer.
        let config = unsafe { &*config };
        if config.struct_size != 0
            && (config.struct_size as usize) < std::mem::size_of::<FerrousSharedPreviewConfig>()
        {
            return FERROUS_E_INVALID;
        }
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let format = match config.format {
            0 | FERROUS_PREVIEW_FORMAT_BGRA8 => SharedPreviewFormat::Bgra8,
            FERROUS_PREVIEW_FORMAT_RGBA16F => {
                remember_error(
                    handle,
                    "RGBA16F shared preview is reserved for a future HDR compositor".to_string(),
                );
                return FERROUS_E_UNSUPPORTED;
            }
            _ => return FERROUS_E_INVALID,
        };
        // If the renderer cannot share a texture — or has not reported support yet — fail
        // cleanly. Calling into the render thread without a compositor can crash.
        match handle
            .inner
            .try_with_running(|engine| engine.shared_preview_support())
        {
            Ok(support) if !support.supported => {
                remember_error(
                    handle,
                    format!(
                        "the shared preview is unavailable: {}",
                        support
                            .reason
                            .unwrap_or_else(|| "the renderer is not ready".to_string())
                    ),
                );
                return FERROUS_E_UNSUPPORTED;
            }
            Ok(_) => {}
            Err(code) => return code,
        }
        let cfg = SharedPreviewConfig {
            width: config.width,
            height: config.height,
            format,
        };
        match handle.inner.try_with_running(|engine| {
            engine.set_shared_preview(Some(cfg));
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Turns the shared preview off. The private window/CPU preview paths are unchanged.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_shared_disable(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle.inner.try_with_running(|engine| {
            engine.set_shared_preview(None);
        }) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Acquires the newest shared slot.
///
/// On success `out` is filled and one reference is added to `generation`; pair it with
/// [`ferrous_preview_shared_release`]. Returns `FERROUS_E_AGAIN` before the first frame is ready,
/// `FERROUS_E_UNSUPPORTED` when the renderer cannot share a texture, and `FERROUS_E_INVALID` for
/// bad pointers/struct sizes. The handles are borrowed; do not close them.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `FerrousSharedPreview`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_shared_acquire(
    handle: *mut FerrousEngine,
    out: *mut FerrousSharedPreview,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        let out = unsafe { &mut *out };
        if out.struct_size != 0
            && (out.struct_size as usize) < std::mem::size_of::<FerrousSharedPreview>()
        {
            return FERROUS_E_INVALID;
        }
        reset_preview(out);
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let (preview, support) = match handle.inner.try_with_running(|engine| {
            (
                engine.acquire_shared_preview(),
                engine.shared_preview_support(),
            )
        }) {
            Ok(pair) => pair,
            Err(code) => return code,
        };
        let Some(preview) = preview else {
            if !support.supported && support.reason.is_some() {
                return FERROUS_E_UNSUPPORTED;
            }
            return FERROUS_E_AGAIN;
        };
        fill_preview(out, &preview);
        FERROUS_OK
    })
}

/// Releases one acquire of `generation` (see [`ferrous_preview_shared_acquire`]).
///
/// Returns `FERROUS_E_INVALID` when that generation was never acquired or has already been fully
/// released. This is a CPU-side lease only: the consumer must also signal `free_value` on the
/// shared fence after its sampling commands have been submitted.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_shared_release(
    handle: *mut FerrousEngine,
    generation: u64,
) -> FerrousCode {
    begin();
    guard(|| {
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.release_shared_preview(generation))
        {
            Ok(true) => FERROUS_OK,
            Ok(false) => {
                remember_error(
                    handle,
                    format!("shared preview generation {generation} was not acquired"),
                );
                FERROUS_E_INVALID
            }
            Err(code) => code,
        }
    })
}

/// Returns 1 when the active renderer can host the shared preview, 0 when it cannot, and a
/// negative `FERROUS_E_*` code for a null/busy/failed handle. Call it once at startup to decide
/// whether to use the shared path or the CPU fallback.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preview_shared_supported(
    handle: *mut FerrousEngine,
) -> FerrousCode {
    begin();
    guard(|| {
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.shared_preview_support())
        {
            Ok(support) => i32::from(support.supported),
            Err(code) => code,
        }
    })
}

fn reset_preview(out: &mut FerrousSharedPreview) {
    *out = FerrousSharedPreview {
        struct_size: std::mem::size_of::<FerrousSharedPreview>() as u32,
        width: 0,
        height: 0,
        format: 0,
        ring_size: 0,
        slot: 0,
        generation: 0,
        texture_handle: std::ptr::null_mut(),
        fence_handle: std::ptr::null_mut(),
        adapter_luid: 0,
        signal_value: 0,
        free_value: 0,
        serial: 0,
    };
}

fn fill_preview(out: &mut FerrousSharedPreview, preview: &SharedPreview) {
    out.struct_size = std::mem::size_of::<FerrousSharedPreview>() as u32;
    out.width = preview.width;
    out.height = preview.height;
    out.format = preview.format.code();
    out.ring_size = preview.ring_size;
    out.slot = preview.slot;
    out.generation = preview.generation;
    out.texture_handle = preview.handle as *mut c_void;
    out.fence_handle = preview.fence_handle as *mut c_void;
    out.adapter_luid = preview.luid;
    out.signal_value = preview.signal_value;
    out.free_value = preview.free_value;
    out.serial = preview.serial;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_structs_have_stable_layout() {
        assert_eq!(
            std::mem::size_of::<FerrousSharedPreviewConfig>(),
            std::mem::size_of::<u32>() * 4
        );
        assert_eq!(FERROUS_PREVIEW_FORMAT_BGRA8, 1);
        assert_eq!(FERROUS_PREVIEW_FORMAT_RGBA16F, 2);
    }
}
