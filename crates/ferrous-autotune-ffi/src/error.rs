//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_AUTOTUNE_OK` is success; failures are negative.
pub type FerrousAutotuneCode = i32;

/// The call succeeded.
pub const FERROUS_AUTOTUNE_OK: FerrousAutotuneCode = 0;
/// Null pointer, malformed UTF-8 or JSON, or a value out of range. Nothing was changed.
pub const FERROUS_AUTOTUNE_E_INVALID: FerrousAutotuneCode = -1;
/// Wrong state for the call: the result is not available (running, failed or cancelled), or an
/// auto-tune is already running in this process.
pub const FERROUS_AUTOTUNE_E_STATE: FerrousAutotuneCode = -2;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_AUTOTUNE_E_PANIC: FerrousAutotuneCode = -3;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_AUTOTUNE_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Forgets the previous error. Called at the start of every fallible entry point.
pub fn begin() {
    LAST_ERROR.with(|slot| *slot.borrow_mut() = None);
}

/// Records an error for the current thread and the log.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-autotune-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousAutotuneCode, message: impl Into<String>) -> FerrousAutotuneCode {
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

/// Runs `f` as one fallible entry point: clears the last error, and turns a panic into
/// `FERROUS_AUTOTUNE_E_PANIC`. No panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousAutotuneCode>(f: F) -> FerrousAutotuneCode {
    begin();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-autotune ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-autotune-ffi: {message}");
            set_last_error(message);
            FERROUS_AUTOTUNE_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-autotune ABI: {}",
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
        assert_eq!(code, FERROUS_AUTOTUNE_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn begin_clears_the_message() {
        set_last_error("old");
        begin();
        assert!(last_error_message().is_none());
    }
}
