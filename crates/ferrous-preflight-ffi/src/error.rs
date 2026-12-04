//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_PREFLIGHT_OK` is success; failures are negative.
pub type FerrousPreflightCode = i32;

/// The call succeeded.
pub const FERROUS_PREFLIGHT_OK: FerrousPreflightCode = 0;
/// Null, empty or non-UTF-8 argument, bad or out-of-range config, unknown or freed handle, or a
/// wrong `struct_size`. Nothing was changed.
pub const FERROUS_PREFLIGHT_E_INVALID: FerrousPreflightCode = -1;
/// The run has not finished (or ended without a result): `ferrous_preflight_result_json` is only
/// available after DONE.
pub const FERROUS_PREFLIGHT_E_STATE: FerrousPreflightCode = -2;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_PREFLIGHT_E_PANIC: FerrousPreflightCode = -3;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_PREFLIGHT_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_preflight_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-preflight-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousPreflightCode, message: impl Into<String>) -> FerrousPreflightCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_PREFLIGHT_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousPreflightCode>(f: F) -> FerrousPreflightCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-preflight ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-preflight-ffi: {message}");
            set_last_error(message);
            FERROUS_PREFLIGHT_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-preflight ABI: {}",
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
        assert_eq!(code, FERROUS_PREFLIGHT_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_PREFLIGHT_OK), FERROUS_PREFLIGHT_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
