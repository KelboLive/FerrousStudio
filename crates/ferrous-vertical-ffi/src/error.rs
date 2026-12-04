//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_VERTICAL_OK` is success; failures are negative.
pub type FerrousVerticalCode = i32;

/// The call succeeded.
pub const FERROUS_VERTICAL_OK: FerrousVerticalCode = 0;
/// Null or non-UTF-8 argument, or text over the size limit. Nothing was computed.
pub const FERROUS_VERTICAL_E_INVALID: FerrousVerticalCode = -1;
/// The canvas size is outside the supported range (144x144 up to 16384x16384).
pub const FERROUS_VERTICAL_E_RANGE: FerrousVerticalCode = -3;
/// The mode is not one of "fit", "fill", "stretch", "centre".
pub const FERROUS_VERTICAL_E_MODE: FerrousVerticalCode = -4;
/// The scene is not JSON, or does not load as the engine's scene type
/// (`ferrous_core::scene::Scene`). `ferrous_vertical_validate_json` reports every problem with its
/// path.
pub const FERROUS_VERTICAL_E_SCENE: FerrousVerticalCode = -5;
/// The scene text is over 8 MiB.
pub const FERROUS_VERTICAL_E_TOO_LARGE: FerrousVerticalCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_VERTICAL_E_PANIC: FerrousVerticalCode = -8;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_VERTICAL_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_vertical_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-vertical-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousVerticalCode, message: impl Into<String>) -> FerrousVerticalCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_VERTICAL_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousVerticalCode>(f: F) -> FerrousVerticalCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-vertical ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-vertical-ffi: {message}");
            set_last_error(message);
            FERROUS_VERTICAL_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-vertical ABI: {}",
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
        assert_eq!(code, FERROUS_VERTICAL_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_VERTICAL_OK), FERROUS_VERTICAL_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
