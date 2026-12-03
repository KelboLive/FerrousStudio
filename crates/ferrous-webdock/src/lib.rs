//! C ABI for the Ferrous browser-dock host: a WebView2 child HWND parented to a caller-provided
//! Win32 window, for the Qt shell (`docs/QT-DECISIONS.md`, "Browser docks: keep `wry`").
//!
//! The crate wraps `wry` 0.58 (the same WebView2 integration the shipping egui shell uses) behind
//! an opaque [`FerrousWebdock`] handle. The C header lives in `include/ferrous_webdock.h`;
//! regenerate it with the command in `README.md`.
//!
//! # Threading and affinity
//! **Every entry point must run on the Qt GUI thread**, which is the thread that created the
//! parent HWND. `wry::WebView` is not `Send`, WebView2 requires an STA apartment and a running
//! message pump, and the event queue is a plain `RefCell`. `ferrous_webdock_create` calls
//! `CoInitializeEx(COINIT_APARTMENTTHREADED)` and `ferrous_webdock_destroy` balances it; a thread
//! already initialised as MTA is rejected with a clear error.
//!
//! Do not create the dock on an engine/worker thread. Qt should create it on the GUI thread
//! (after `QGuiApplication`), and call [`ferrous_webdock_poll_event`] from a 60 Hz `QTimer`.
//! Destroy the dock before Qt destroys the parent top-level window.
//!
//! # Geometry and visibility
//! Bounds are **physical pixels relative to the parent's client area**:
//! `QQuickItem::mapRectToScene(...)` multiplied by `QQuickWindow::effectiveDevicePixelRatio()`.
//! The child is an ordinary native window and always composites above QML (airspace); Qt must
//! hide it when an in-scene popup overlaps it, and may clip it with `SetWindowRgn` on
//! [`ferrous_webdock_hwnd`].
//!
//! The child starts hidden. WebView2 paints the host surface white for roughly 120-180 ms after
//! navigation even with a dark default background (`qt-webview-spike/README.md`), so the first
//! show is gated on `NavigationCompleted` plus a short paint delay (default 180 ms, override with
//! `FERROUS_WEBDOCK_SHOW_DELAY_MS`). The caller still decides when to show it by calling
//! [`ferrous_webdock_set_visible`]; an early call is remembered and returns
//! [`FERROUS_WEBDOCK_E_AGAIN`].
//!
//! # Ownership
//! - `FerrousWebdock*` is created by [`ferrous_webdock_create`] and destroyed exactly once with
//!   [`ferrous_webdock_destroy`]. Null is accepted by destroy and by every free helper.
//! - Every `char*` returned by this ABI is allocated by Rust and released with
//!   [`ferrous_webdock_string_free`] or [`ferrous_webdock_event_free`].
//! - Every `const char*` passed in is borrowed for the call only; Rust never retains it. It must
//!   be NUL-terminated UTF-8.
//! - `FerrousWebdockEvent` values are caller-owned copies; their `url`/`text` strings are
//!   Rust-owned and must be freed with [`ferrous_webdock_event_free`] before the storage is reused.
//!
//! No Rust panic crosses the boundary: every entry point runs inside `catch_unwind` and turns a
//! panic into [`FERROUS_WEBDOCK_E_PANIC`] plus a log line.

#![deny(unsafe_op_in_unsafe_fn)]

mod error;
mod events;
mod host;
mod strings;

use std::ffi::c_char;
use std::mem::size_of;

pub use error::{
    FerrousWebdockCode, FERROUS_WEBDOCK_ABI_VERSION, FERROUS_WEBDOCK_E_AGAIN,
    FERROUS_WEBDOCK_E_FAILED, FERROUS_WEBDOCK_E_INVALID, FERROUS_WEBDOCK_E_PANIC,
    FERROUS_WEBDOCK_E_UNSUPPORTED, FERROUS_WEBDOCK_OK,
};
pub use events::{
    ferrous_webdock_event_free, FerrousWebdockEvent, FERROUS_WEBDOCK_EV_EVENTS_DROPPED,
    FERROUS_WEBDOCK_EV_FOCUS_GAINED, FERROUS_WEBDOCK_EV_FOCUS_LOST,
    FERROUS_WEBDOCK_EV_NAV_COMPLETED, FERROUS_WEBDOCK_EV_NAV_STARTED,
    FERROUS_WEBDOCK_EV_NEW_WINDOW, FERROUS_WEBDOCK_EV_PROCESS_FAILED,
    FERROUS_WEBDOCK_EV_TITLE_CHANGED, FERROUS_WEBDOCK_EV_URL_CHANGED,
};
pub use host::FerrousWebdock;
pub use strings::ferrous_webdock_string_free;

/// ABI generation, `0x00010000` for this header. Compare it at startup and refuse a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_webdock_abi_version() -> u32 {
    // Pure, but contained like every other entry point so nothing can unwind into C.
    std::panic::catch_unwind(|| FERROUS_WEBDOCK_ABI_VERSION).unwrap_or_default()
}

/// Creates a browser dock parented to `parent_hwnd`.
///
/// `parent_hwnd` is the Qt top-level window's `winId()` (or a host child), as a
/// pointer-sized signed integer (`ptrdiff_t` in the header).
/// `url` may be null or empty to create the dock without navigating. `profile_dir` is required
/// and is passed to WebView2 as its user-data folder; use one folder for all docks so sign-ins
/// persist. `background_rgb` is `0xRRGGBB` (the alpha is forced to 255); WebView2 still paints a
/// white surface before the first frame, which is why the child starts hidden.
///
/// Returns null on failure; read [`ferrous_webdock_last_error`] on the same thread. The returned
/// handle must be destroyed on this same thread, before the parent HWND is destroyed.
///
/// # Safety
/// `url` and `profile_dir` must be null or NUL-terminated UTF-8 strings valid for the call.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_create(
    parent_hwnd: isize,
    url: *const c_char,
    profile_dir: *const c_char,
    background_rgb: u32,
) -> *mut FerrousWebdock {
    error::guard_ptr(|| {
        // SAFETY: forwarded from the caller's contract.
        unsafe { host::create(parent_hwnd, url, profile_dir, background_rgb) }
    })
}

/// Destroys a dock and closes the WebView2 controller. Null is a no-op.
///
/// Call this on the creating GUI thread and **before** the parent HWND is destroyed. Destroying
/// from another thread is refused (the handle is leaked) rather than tearing down COM objects in
/// the wrong apartment.
///
/// # Safety
/// `handle` must be null or a live handle from [`ferrous_webdock_create`] that has not been
/// destroyed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_destroy(handle: *mut FerrousWebdock) {
    error::guard_void(|| {
        // SAFETY: forwarded from the caller's contract.
        unsafe { host::destroy(handle) };
    });
}

/// The native child HWND that hosts the page as a pointer-sized signed integer (`ptrdiff_t`), or
/// 0 when it could not be identified.
///
/// Apply `SetWindowRgn` to this window to clip the page to the dock's rounded corners. The region
/// is in the child's own client coordinates (its upper-left is the dock's upper-left). Nested
/// WebView2 windows are children of this host, so the parent region clips them too. Edges are
/// aliased; there is no per-pixel alpha.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_hwnd(handle: *const FerrousWebdock) -> isize {
    let mut result = 0isize;
    error::guard_void(|| {
        // SAFETY: forwarded from the caller's contract.
        if let Some(handle) = unsafe { host::as_ref(handle) } {
            result = handle.hwnd();
        }
    });
    result
}

/// Places the page at a physical-pixel rectangle relative to the parent client area.
///
/// `x`/`y` may be negative (partially off the parent). `width`/`height` must be positive.
/// `dpr` must be finite and positive; it is the caller's device pixel ratio and is validated for
/// the shell's benefit. The rectangle is already physical, so it is applied verbatim; WebView2
/// derives its CSS rasterization scale from the parent HWND's monitor DPI, which Qt keeps in
/// sync. Call this from the QML geometry signals and a short watchdog timer.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_set_bounds(
    handle: *mut FerrousWebdock,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    dpr: f64,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.set_bounds(x, y, width, height, dpr)
    })
}

/// Shows or hides the native child.
///
/// Hiding is immediate. Showing before the first navigation completes is remembered but returns
/// [`FERROUS_WEBDOCK_E_AGAIN`]; the child is revealed by a later
/// [`ferrous_webdock_poll_event`] once the paint gate expires. After completion, a show within
/// the paint gate is accepted (`FERROUS_WEBDOCK_OK`) and applied by a later poll.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_set_visible(
    handle: *mut FerrousWebdock,
    visible: bool,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.set_visible(visible)
    })
}

/// Moves Windows keyboard focus into the page (focus bridge, Qt -> web).
///
/// Qt and Win32 keep independent focus state. Call this when the QML dock receives a click or
/// when the user asks to focus the page. The next poll reports
/// [`FERROUS_WEBDOCK_EV_FOCUS_GAINED`].
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_focus(handle: *mut FerrousWebdock) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.focus()
    })
}

/// Returns Windows keyboard focus to the Qt top-level (focus bridge, web -> Qt).
///
/// Call this when a QML control gains focus while the page still owns the OS focus; otherwise
/// typed keys continue to reach the page while the QML field shows a focus ring.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_clear_focus(
    handle: *mut FerrousWebdock,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.clear_focus()
    })
}

/// Navigates the page to `url`. The URL must be absolute (`https://`, `file://`, `data:`, ...).
///
/// # Safety
/// `handle` must be null or a live webdock handle; `url` must be null or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_load_url(
    handle: *mut FerrousWebdock,
    url: *const c_char,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        // SAFETY: forwarded from the caller's contract.
        let url = match unsafe { strings::input_str(url) } {
            Ok(url) => url,
            Err(code) => return code,
        };
        handle.load_url(url)
    })
}

/// Reloads the current page.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_reload(handle: *mut FerrousWebdock) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.reload()
    })
}

/// Navigates one entry back in the page history.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_go_back(
    handle: *mut FerrousWebdock,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.go_back()
    })
}

/// Navigates one entry forward in the page history.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_go_forward(
    handle: *mut FerrousWebdock,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.go_forward()
    })
}

/// Returns `1` when a back-history entry exists, `0` when it does not, or a negative code.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_can_go_back(
    handle: *mut FerrousWebdock,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.can_go_back()
    })
}

/// Returns `1` when a forward-history entry exists, `0` when it does not, or a negative code.
///
/// # Safety
/// `handle` must be null or a live webdock handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_can_go_forward(
    handle: *mut FerrousWebdock,
) -> FerrousWebdockCode {
    error::guard(|| {
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        handle.can_go_forward()
    })
}

/// Drains up to `max` queued events into `events` and returns how many were written.
///
/// Each element must be initialised; `struct_size` may be 0 or
/// `sizeof(FerrousWebdockEvent)`. On return each written element carries
/// `struct_size == sizeof(FerrousWebdockEvent)` and must be released with
/// [`ferrous_webdock_event_free`] before the storage is reused.
///
/// Call this from a 60 Hz GUI timer. It never blocks, and it also applies deferred visibility,
/// samples the focus bridge and checks the browser surface. Returns a non-negative count or a
/// negative [`FerrousWebdockCode`].
///
/// # Safety
/// `handle` must be null or a live webdock handle; `events` must be null or point to `max`
/// writable, initialised [`FerrousWebdockEvent`] values.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_poll_event(
    handle: *mut FerrousWebdock,
    events: *mut FerrousWebdockEvent,
    max: u32,
) -> FerrousWebdockCode {
    error::guard(|| {
        if events.is_null() || max == 0 {
            error::set_last_error("null event array or zero capacity");
            return FERROUS_WEBDOCK_E_INVALID;
        }
        let expected = size_of::<FerrousWebdockEvent>() as u32;
        for index in 0..max {
            // SAFETY: `events` points to `max` initialised values per the caller's contract.
            let slot = unsafe { &*events.add(index as usize) };
            if slot.struct_size != 0 && slot.struct_size < expected {
                error::set_last_error(
                    "FerrousWebdockEvent.struct_size is smaller than this ABI expects",
                );
                return FERROUS_WEBDOCK_E_INVALID;
            }
        }
        // SAFETY: forwarded from the caller's contract.
        let Some(handle) = (unsafe { host::as_ref(handle) }) else {
            return FERROUS_WEBDOCK_E_INVALID;
        };
        // SAFETY: forwarded from the caller's contract.
        unsafe { handle.poll(events, max) }
    })
}

/// Copies the calling thread's last error into `out` as NUL-terminated UTF-8 and returns its
/// length in bytes (excluding the NUL), or 0 when there is none.
///
/// The message is recorded by the last fallible call on this thread and cleared at the start of
/// the next one, so read it immediately after a failure. When `out` is null or `cap` is too small
/// the message is truncated to `cap - 1` bytes (always NUL-terminated); the full required length
/// is still returned, so callers can retry with a larger buffer. The buffer is caller-owned; Rust
/// never frees it.
///
/// # Safety
/// `out` must be null or writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_last_error(out: *mut c_char, cap: usize) -> i32 {
    // This one must not call `begin()`: reading the message is the point.
    error::install_panic_hook();
    let read = || -> i32 {
        let Some(message) = error::last_error_message() else {
            return 0;
        };
        let bytes = message.as_bytes();
        if !out.is_null() && cap > 0 {
            let copied = bytes.len().min(cap - 1);
            // SAFETY: the caller provides `cap` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), copied);
                *out.add(copied) = 0;
            }
        }
        bytes.len() as i32
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)) {
        Ok(length) => length,
        Err(_) => FERROUS_WEBDOCK_E_PANIC,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CStr;

    use super::*;

    #[test]
    fn abi_version_is_one_zero() {
        assert_eq!(ferrous_webdock_abi_version(), 0x0001_0000);
        assert_eq!(ferrous_webdock_abi_version(), FERROUS_WEBDOCK_ABI_VERSION);
    }

    #[test]
    fn last_error_reports_and_clears() {
        let mut buffer = [0i8; 256];
        // SAFETY: the buffer is writable for its length.
        let written = unsafe { ferrous_webdock_set_visible(std::ptr::null_mut(), true) };
        assert_eq!(written, FERROUS_WEBDOCK_E_INVALID);
        // SAFETY: the buffer is writable for its length.
        let needed = unsafe { ferrous_webdock_last_error(buffer.as_mut_ptr(), buffer.len()) };
        assert!(needed > 0);
        // SAFETY: the ABI wrote a NUL-terminated string.
        let message = unsafe { CStr::from_ptr(buffer.as_ptr()) };
        assert!(message.to_str().unwrap().contains("null"));
    }

    #[test]
    fn poll_rejects_null_and_zero_capacity() {
        // SAFETY: null is explicitly exercised.
        let code =
            unsafe { ferrous_webdock_poll_event(std::ptr::null_mut(), std::ptr::null_mut(), 1) };
        assert_eq!(code, FERROUS_WEBDOCK_E_INVALID);
        let mut event: FerrousWebdockEvent = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is null; the call must reject it without touching `event`.
        let code = unsafe { ferrous_webdock_poll_event(std::ptr::null_mut(), &mut event, 0) };
        assert_eq!(code, FERROUS_WEBDOCK_E_INVALID);
    }
}
