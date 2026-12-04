//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_WATCHDOG_OK` is success; failures are negative.
pub type FerrousWatchdogCode = i32;

/// The call succeeded.
pub const FERROUS_WATCHDOG_OK: FerrousWatchdogCode = 0;
/// A null handle, a null or non-UTF-8 string, or an argument that cannot be what it must be. Nothing
/// changed.
pub const FERROUS_WATCHDOG_E_INVALID: FerrousWatchdogCode = -1;
/// The sample (or config) is not JSON of the expected shape. For `push_json` the sample was not
/// applied; for `validate_json` a malformed document is a *result*, not this code.
pub const FERROUS_WATCHDOG_E_MALFORMED: FerrousWatchdogCode = -2;
/// An argument is over its size limit (config 64 KiB, sample 16 KiB).
pub const FERROUS_WATCHDOG_E_TOO_LARGE: FerrousWatchdogCode = -3;
/// A Rust panic was caught at the FFI boundary. The handle that panicked refuses further calls
/// until `ferrous_watchdog_reset`.
pub const FERROUS_WATCHDOG_E_PANIC: FerrousWatchdogCode = -4;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_WATCHDOG_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_watchdog_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-watchdog-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousWatchdogCode, message: impl Into<String>) -> FerrousWatchdogCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_WATCHDOG_E_PANIC`. No panic
/// may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousWatchdogCode>(f: F) -> FerrousWatchdogCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-watchdog ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-watchdog-ffi: {message}");
            set_last_error(message);
            FERROUS_WATCHDOG_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-watchdog ABI: {}",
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
        assert_eq!(code, FERROUS_WATCHDOG_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_WATCHDOG_OK), FERROUS_WATCHDOG_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
