//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_REMOTE_OK` is success; failures are negative.
pub type FerrousRemoteCode = i32;

/// The call succeeded.
pub const FERROUS_REMOTE_OK: FerrousRemoteCode = 0;
/// Null, empty or malformed argument (bad UTF-8 or JSON, value out of range, unknown handle).
/// Nothing was changed.
pub const FERROUS_REMOTE_E_INVALID: FerrousRemoteCode = -1;
/// No pending call has this id: it never existed, was already answered, or timed out (5 s).
pub const FERROUS_REMOTE_E_UNKNOWN_CALL: FerrousRemoteCode = -2;
/// The server is not running (still starting, failed, or stopped).
pub const FERROUS_REMOTE_E_NOT_RUNNING: FerrousRemoteCode = -3;
/// An argument is over its size bound.
pub const FERROUS_REMOTE_E_TOO_LARGE: FerrousRemoteCode = -4;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_REMOTE_E_PANIC: FerrousRemoteCode = -5;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_REMOTE_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_remote_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-remote-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousRemoteCode, message: impl Into<String>) -> FerrousRemoteCode {
    set_last_error(message);
    code
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_REMOTE_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousRemoteCode>(f: F) -> FerrousRemoteCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-remote ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-remote-ffi: {message}");
            set_last_error(message);
            FERROUS_REMOTE_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-remote ABI: {}",
                panic_message(payload.as_ref())
            ));
            default
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panics_become_error_codes() {
        let code = guard(|| panic!("boom"));
        assert_eq!(code, FERROUS_REMOTE_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_REMOTE_OK), FERROUS_REMOTE_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
