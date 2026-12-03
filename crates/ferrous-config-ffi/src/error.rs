//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_CONFIG_OK` is success; failures are negative.
pub type FerrousConfigCode = i32;

/// The call succeeded.
pub const FERROUS_CONFIG_OK: FerrousConfigCode = 0;
/// Null or empty pointer, malformed UTF-8 or JSON, a bad name, or a value out of range. Nothing
/// was changed.
pub const FERROUS_CONFIG_E_INVALID: FerrousConfigCode = -1;
/// No such preset or file.
pub const FERROUS_CONFIG_E_NOT_FOUND: FerrousConfigCode = -2;
/// A preset with that name (compared case-insensitively) already exists.
pub const FERROUS_CONFIG_E_EXISTS: FerrousConfigCode = -3;
/// A file could not be read or written.
pub const FERROUS_CONFIG_E_IO: FerrousConfigCode = -4;
/// The preset store or an import file is damaged. Nothing was changed or deleted.
pub const FERROUS_CONFIG_E_CORRUPT: FerrousConfigCode = -5;
/// The preset store or an import file is from an unknown schema version. Nothing was changed.
pub const FERROUS_CONFIG_E_VERSION: FerrousConfigCode = -6;
/// The input or the store is over its size bound.
pub const FERROUS_CONFIG_E_TOO_LARGE: FerrousConfigCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_CONFIG_E_PANIC: FerrousConfigCode = -8;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_CONFIG_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_config_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-config-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousConfigCode, message: impl Into<String>) -> FerrousConfigCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_CONFIG_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousConfigCode>(f: F) -> FerrousConfigCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-config ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-config-ffi: {message}");
            set_last_error(message);
            FERROUS_CONFIG_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-config ABI: {}",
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
        assert_eq!(code, FERROUS_CONFIG_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_CONFIG_OK), FERROUS_CONFIG_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
