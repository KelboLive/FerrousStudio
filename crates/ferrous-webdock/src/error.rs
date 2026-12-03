//! Result codes, the thread-local error message and panic containment.
//!
//! Every fallible entry point returns a [`FerrousWebdockCode`] (`int32_t`). On failure the message
//! is available from [`crate::ferrous_webdock_last_error`] on the same thread. No Rust panic may
//! unwind into C or C++: every entry point runs inside `catch_unwind` and turns a panic into
//! [`FERROUS_WEBDOCK_E_PANIC`].

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

/// Returned when a call succeeded.
pub const FERROUS_WEBDOCK_OK: FerrousWebdockCode = 0;
/// Null pointer, non-UTF-8 string, zero HWND, invalid geometry or DPR. Nothing was changed.
pub const FERROUS_WEBDOCK_E_INVALID: FerrousWebdockCode = -1;
/// WebView2 or wry refused the operation; see the message.
pub const FERROUS_WEBDOCK_E_FAILED: FerrousWebdockCode = -4;
/// A Rust panic was caught at the ABI boundary. The call had no effect.
pub const FERROUS_WEBDOCK_E_PANIC: FerrousWebdockCode = -5;
/// Not available in this build.
pub const FERROUS_WEBDOCK_E_UNSUPPORTED: FerrousWebdockCode = -6;
/// Accepted but not applied yet (the first navigation has not completed, or the paint gate is
/// still running). Keep polling; no retry is required unless the caller wants confirmation.
pub const FERROUS_WEBDOCK_E_AGAIN: FerrousWebdockCode = -8;

/// An ABI result code. Negative values are errors, [`FERROUS_WEBDOCK_OK`] is success.
pub type FerrousWebdockCode = i32;

/// ABI generation. Bumped on incompatible layout or signature changes.
///
/// Encoding: `major << 16 | minor`. The shell refuses to load a DLL whose
/// [`crate::ferrous_webdock_abi_version`] is not this value.
pub const FERROUS_WEBDOCK_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    /// Last error on this thread. `RefCell` because the ABI has no thread-local destructor hook.
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Forgets the previous error. Called at the start of every fallible entry point.
pub fn begin() {
    LAST_ERROR.with(|slot| *slot.borrow_mut() = None);
}

/// Records an error for the current thread and for the log.
pub(crate) fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-webdock: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub(crate) fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// A human-readable description of a caught panic payload.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn report_panic(payload: &(dyn Any + Send)) -> FerrousWebdockCode {
    let message = format!(
        "panic caught at the Ferrous webdock ABI: {}",
        panic_message(payload)
    );
    log::error!("ferrous-webdock: {message}");
    set_last_error(message);
    FERROUS_WEBDOCK_E_PANIC
}

/// Runs `f`, converting a panic into [`FERROUS_WEBDOCK_E_PANIC`] and an error message.
pub(crate) fn guard<F: FnOnce() -> FerrousWebdockCode>(f: F) -> FerrousWebdockCode {
    install_panic_hook();
    begin();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => report_panic(payload.as_ref()),
    }
}

/// Like [`guard`] for entry points that return a pointer (null on panic).
pub(crate) fn guard_ptr<T, F: FnOnce() -> *mut T>(f: F) -> *mut T {
    install_panic_hook();
    begin();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(pointer) => pointer,
        Err(payload) => {
            report_panic(payload.as_ref());
            std::ptr::null_mut()
        }
    }
}

/// Like [`guard`] for void entry points (free functions).
pub(crate) fn guard_void<F: FnOnce()>(f: F) {
    install_panic_hook();
    begin();
    if let Err(payload) = catch_unwind(AssertUnwindSafe(f)) {
        report_panic(payload.as_ref());
    }
}

/// Installs a panic hook once, so a panic is logged even when it is later caught by [`guard`].
///
/// The hook chains to the previously installed hook (usually the default one), so the host's
/// behaviour is unchanged.
pub(crate) fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log::error!("ferrous-webdock: panic: {info}");
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panics_become_error_codes() {
        begin();
        let code = guard(|| panic!("boom"));
        assert_eq!(code, FERROUS_WEBDOCK_E_PANIC);
        let message = last_error_message().expect("message");
        assert!(message.contains("boom"));
    }

    #[test]
    fn begin_clears_the_message() {
        set_last_error("old");
        assert!(last_error_message().is_some());
        begin();
        assert!(last_error_message().is_none());
    }

    #[test]
    fn guard_ptr_returns_null_on_panic() {
        let pointer: *mut u8 = guard_ptr(|| panic!("boom"));
        assert!(pointer.is_null());
        assert!(last_error_message().is_some());
    }
}
