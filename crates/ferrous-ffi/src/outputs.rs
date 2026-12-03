//! Recording, streaming, replay and virtual-camera controls.
//!
//! These are Phase 2 stubs with their final signatures. `ferrous-engine` already implements
//! every operation through `Engine`/`Control`; wiring them is a body swap, not an ABI change.
//! Output starts block (FFmpeg spawn, GPU encoder) and must be called from a worker thread;
//! stops return immediately. See `docs/QT-ENGINE-ABI.md` §2.

use std::ffi::c_char;
use std::ptr;

use crate::engine::{stub, FerrousEngine};
use crate::error::{begin, guard, FerrousCode, FERROUS_E_INVALID};
use crate::strings::input_str;

/// Starts recording. `*out_path` receives the recording path on success (Rust-owned string).
///
/// # Safety
/// `handle` must be live; `out_path` writable for one `char*` or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_record_start(
    handle: *mut FerrousEngine,
    out_path: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_path.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_path = ptr::null_mut() };
        }
        stub(handle, "ferrous_record_start")
    })
}

/// Stops recording; the file is finalised asynchronously.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_record_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| stub(handle, "ferrous_record_stop"));
}

/// Starts streaming. `session_json` is `{"main":[...],"destinations":{...}}`.
///
/// # Safety
/// `handle` must be live; `session_json` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_start(
    handle: *mut FerrousEngine,
    session_json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the pointer contract is the caller's.
        if unsafe { input_str(session_json) }.is_err() {
            return FERROUS_E_INVALID;
        }
        stub(handle, "ferrous_stream_start")
    })
}

/// Stops streaming immediately.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| stub(handle, "ferrous_stream_stop"));
}

/// Starts the replay buffer.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_start(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| stub(handle, "ferrous_replay_start"))
}

/// Stops and discards the replay buffer.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| stub(handle, "ferrous_replay_stop"));
}

/// Saves the replay buffer. `*out_path` receives the saved clip path (Rust-owned string).
///
/// # Safety
/// `handle` must be live; `out_path` writable for one `char*` or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_save(
    handle: *mut FerrousEngine,
    out_path: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_path.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_path = ptr::null_mut() };
        }
        stub(handle, "ferrous_replay_save")
    })
}

/// Starts the virtual camera.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vcam_start(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| stub(handle, "ferrous_vcam_start"))
}

/// Stops the virtual camera.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vcam_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| stub(handle, "ferrous_vcam_stop"));
}

/// Copies the output state (recording/streaming/replay/vcam/Link) to `*out_json`.
///
/// # Safety
/// `handle` must be live; `out_json` writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_outputs_get_json(
    handle: *mut FerrousEngine,
    out_json: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if out_json.is_null() {
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable per the contract.
        unsafe { *out_json = ptr::null_mut() };
        stub(handle, "ferrous_outputs_get_json")
    })
}
