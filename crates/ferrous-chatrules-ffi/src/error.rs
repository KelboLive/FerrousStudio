//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_CHATRULES_OK` is success; failures are negative.
pub type FerrousChatrulesCode = i32;

/// The call succeeded.
pub const FERROUS_CHATRULES_OK: FerrousChatrulesCode = 0;
/// Null, empty or non-UTF-8 argument, or an argument that cannot be what it must be. Nothing was
/// evaluated.
pub const FERROUS_CHATRULES_E_INVALID: FerrousChatrulesCode = -1;
/// The rules, the event or the state is not JSON of the expected shape (for `evaluate`: the rules
/// are structurally unusable, the event has no usable `kind`/`now_ms`, or the state is damaged).
/// Individual bad rules are *not* an error for `evaluate`: they are skipped and listed in
/// `warnings`.
pub const FERROUS_CHATRULES_E_MALFORMED: FerrousChatrulesCode = -5;
/// The rules' or the state's `schema` is not the one this library reads.
pub const FERROUS_CHATRULES_E_SCHEMA: FerrousChatrulesCode = -6;
/// The rules are over 512 KiB, the event over 16 KiB or the state over 2 MiB.
pub const FERROUS_CHATRULES_E_TOO_LARGE: FerrousChatrulesCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_CHATRULES_E_PANIC: FerrousChatrulesCode = -8;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_CHATRULES_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_chatrules_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-chatrules-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousChatrulesCode, message: impl Into<String>) -> FerrousChatrulesCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_CHATRULES_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousChatrulesCode>(f: F) -> FerrousChatrulesCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-chatrules ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-chatrules-ffi: {message}");
            set_last_error(message);
            FERROUS_CHATRULES_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-chatrules ABI: {}",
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
        assert_eq!(code, FERROUS_CHATRULES_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_CHATRULES_OK), FERROUS_CHATRULES_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
