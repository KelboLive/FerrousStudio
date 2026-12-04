//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_FILTERS_OK` is success; failures are negative.
pub type FerrousFiltersCode = i32;

/// The call succeeded.
pub const FERROUS_FILTERS_OK: FerrousFiltersCode = 0;
/// Null, empty or non-UTF-8 argument, an unknown kind (not "video" or "audio"), malformed JSON, a
/// filter or chain that fails validation, a bad preset name or a value out of range. Nothing was
/// changed.
pub const FERROUS_FILTERS_E_INVALID: FerrousFiltersCode = -1;
/// No such preset or file.
pub const FERROUS_FILTERS_E_NOT_FOUND: FerrousFiltersCode = -2;
/// A preset with that name (compared case-insensitively) already exists.
pub const FERROUS_FILTERS_E_EXISTS: FerrousFiltersCode = -3;
/// A file could not be read or written.
pub const FERROUS_FILTERS_E_IO: FerrousFiltersCode = -4;
/// The preset store or an import file is damaged. Nothing was changed or deleted.
pub const FERROUS_FILTERS_E_CORRUPT: FerrousFiltersCode = -5;
/// The preset store or an import file is from an unknown schema version. Nothing was changed.
pub const FERROUS_FILTERS_E_VERSION: FerrousFiltersCode = -6;
/// The input, the chain or the store is over its size bound.
pub const FERROUS_FILTERS_E_TOO_LARGE: FerrousFiltersCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_FILTERS_E_PANIC: FerrousFiltersCode = -8;
/// A filter index is outside the chain. Nothing was changed.
pub const FERROUS_FILTERS_E_RANGE: FerrousFiltersCode = -9;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_FILTERS_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_filters_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-filters-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousFiltersCode, message: impl Into<String>) -> FerrousFiltersCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_FILTERS_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousFiltersCode>(f: F) -> FerrousFiltersCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-filters ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-filters-ffi: {message}");
            set_last_error(message);
            FERROUS_FILTERS_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-filters ABI: {}",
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
        assert_eq!(code, FERROUS_FILTERS_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_FILTERS_OK), FERROUS_FILTERS_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
