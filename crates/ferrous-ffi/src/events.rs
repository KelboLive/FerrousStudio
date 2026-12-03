//! Event polling.
//!
//! Phase 1 keeps the ABI shape but deliberately returns "no event": the render thread can emit
//! `EngineEvent::{Info, Error}` (for example "GPU compositor unavailable, using CPU"), which
//! would make a fresh engine's first poll non-deterministic. Draining the real queue is a
//! small Phase 2 change and does not alter this layout.

use std::ffi::c_char;
use std::os::raw::c_int;
use std::ptr;

use crate::error::{begin, guard, set_last_error, FerrousCode, FERROUS_E_INVALID, FERROUS_OK};

/// Event severity/kind. Mirrors the design note; no event kinds are emitted yet.
pub type FerrousEventKind = c_int;
/// Informational message.
pub const FERROUS_EV_INFO: FerrousEventKind = 0;
/// Recoverable or fatal engine error.
pub const FERROUS_EV_ERROR: FerrousEventKind = 1;
/// An output started.
pub const FERROUS_EV_OUTPUT_STARTED: FerrousEventKind = 2;
/// An output stopped.
pub const FERROUS_EV_OUTPUT_STOPPED: FerrousEventKind = 3;
/// A source failed (the subject is its item id).
pub const FERROUS_EV_SOURCE_ERROR: FerrousEventKind = 4;
/// A new preview frame is ready (not used by the A0 pull path).
pub const FERROUS_EV_PREVIEW_READY: FerrousEventKind = 5;
/// The GPU device was lost; stop and restart the engine.
pub const FERROUS_EV_DEVICE_LOST: FerrousEventKind = 6;

/// One event, copied by value into the caller's storage.
///
/// `payload_json` is UTF-8 JSON owned by Rust; free it with [`crate::ferrous_string_free`].
/// The string is independent of the struct, so the caller may keep it after the next poll.
#[repr(C)]
pub struct FerrousEvent {
    /// Set by the ABI to `sizeof(FerrousEvent)`. Set it to 0 on input to accept any version.
    pub struct_size: u32,
    /// A `FERROUS_EV_*` value.
    pub kind: FerrousEventKind,
    /// A `FERROUS_*` error code for error events, otherwise 0.
    pub code: FerrousCode,
    /// Item/output/scene id the event refers to, or 0.
    pub subject_id: u64,
    /// Payload for `kind`, as UTF-8 JSON; null when there is none.
    pub payload_json: *mut c_char,
}

/// Polls at most one event into `out`.
///
/// Returns 1 when an event was written, 0 when the queue is empty (Phase 1 always returns 0),
/// and -1 on invalid arguments. Call it from a timer on the GUI thread; it never blocks.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `FerrousEvent`. If
/// `out.struct_size` is non-zero it must be at least `sizeof(FerrousEvent)`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_poll_event(
    handle: *mut crate::engine::FerrousEngine,
    out: *mut FerrousEvent,
) -> std::os::raw::c_int {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null FerrousEvent output");
            return FERROUS_E_INVALID;
        }
        // SAFETY: out is writable per the caller's contract.
        let event = unsafe { &mut *out };
        if event.struct_size != 0
            && (event.struct_size as usize) < std::mem::size_of::<FerrousEvent>()
        {
            set_last_error("FerrousEvent.struct_size is smaller than this ABI expects");
            return FERROUS_E_INVALID;
        }
        if handle.is_null() {
            set_last_error("null FerrousEngine handle");
            return FERROUS_E_INVALID;
        }
        // TODO(Phase 2): drain `Engine::drain_events()` into a queue owned by the handle and pop
        // one here, filling `kind`/`payload_json`. The layout already matches that design.
        event.struct_size = std::mem::size_of::<FerrousEvent>() as u32;
        event.kind = FERROUS_EV_INFO;
        event.code = FERROUS_OK;
        event.subject_id = 0;
        event.payload_json = ptr::null_mut();
        0
    })
}

/// Reads the calling thread's last ABI error into `buf` as UTF-8.
///
/// Returns the number of bytes written (excluding the NUL), 0 when there was no error, or
/// `FERROUS_E_INVALID` for a null buffer / zero capacity. The message is truncated on a UTF-8
/// boundary if `cap` is too small. `buf` is caller-owned; Rust never frees it.
///
/// # Safety
/// `buf` must be null or writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn ferrous_last_error(buf: *mut c_char, cap: usize) -> i32 {
    crate::error::guard(|| {
        if buf.is_null() || cap == 0 {
            return FERROUS_E_INVALID;
        }
        // SAFETY: buf is writable for cap bytes per the contract.
        unsafe { *buf = 0 };
        let Some(message) = crate::error::last_error_message() else {
            return 0;
        };
        let bytes = message.as_bytes();
        let mut take = bytes.len().min(cap - 1);
        while take > 0 && !message.is_char_boundary(take) {
            take -= 1;
        }
        // SAFETY: take <= cap - 1 and both pointers are valid for `take` bytes.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), take);
            *buf.add(take) = 0;
        }
        take as i32
    })
}

/// Frees a string returned by this ABI with `ferrous_string_free`.
///
/// Passing null is a no-op. Never call this on `ferrous_version_string`, on a caller-owned
/// buffer, or twice on the same pointer.
///
/// # Safety
/// `s` must be null or a pointer returned by this ABI that has not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    // SAFETY: the pointer came from CString::into_raw inside this crate (documented contract).
    let _ = std::panic::catch_unwind(|| unsafe {
        drop(std::ffi::CString::from_raw(s));
    });
}
