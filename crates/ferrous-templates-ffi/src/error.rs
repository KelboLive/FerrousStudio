//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_TEMPLATES_OK` is success; failures are negative.
pub type FerrousTemplatesCode = i32;

/// The call succeeded.
pub const FERROUS_TEMPLATES_OK: FerrousTemplatesCode = 0;
/// Null, empty or non-UTF-8 argument, or an option of the wrong type. Nothing was done.
pub const FERROUS_TEMPLATES_E_INVALID: FerrousTemplatesCode = -1;
/// A document is not JSON of the expected shape (a collection without `scenes`, a template that
/// is not an object).
pub const FERROUS_TEMPLATES_E_MALFORMED: FerrousTemplatesCode = -2;
/// The template's `schema` is not `ferrous.template/1`.
pub const FERROUS_TEMPLATES_E_SCHEMA: FerrousTemplatesCode = -3;
/// The template (or the scene being turned into one) has errors; `validate_json` lists them.
pub const FERROUS_TEMPLATES_E_VALIDATION: FerrousTemplatesCode = -4;
/// A name is already taken: the scene name with `derive_name` off, or a store entry.
pub const FERROUS_TEMPLATES_E_CONFLICT: FerrousTemplatesCode = -5;
/// No such scene, or no such store entry.
pub const FERROUS_TEMPLATES_E_NOT_FOUND: FerrousTemplatesCode = -6;
/// An input is over its size limit (template 8 MiB, collection 64 MiB, options 64 KiB, store of
/// 1000 templates).
pub const FERROUS_TEMPLATES_E_TOO_LARGE: FerrousTemplatesCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_TEMPLATES_E_PANIC: FerrousTemplatesCode = -8;
/// A file could not be read or written.
pub const FERROUS_TEMPLATES_E_IO: FerrousTemplatesCode = -9;
/// A store name is not allowed (empty, too long, path separators, reserved device names...).
pub const FERROUS_TEMPLATES_E_UNSAFE_NAME: FerrousTemplatesCode = -10;
/// A store file exists but is not a usable template.
pub const FERROUS_TEMPLATES_E_CORRUPT: FerrousTemplatesCode = -11;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_TEMPLATES_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_templates_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-templates-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousTemplatesCode, message: impl Into<String>) -> FerrousTemplatesCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_TEMPLATES_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousTemplatesCode>(f: F) -> FerrousTemplatesCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-templates ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-templates-ffi: {message}");
            set_last_error(message);
            FERROUS_TEMPLATES_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-templates ABI: {}",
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
        assert_eq!(code, FERROUS_TEMPLATES_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_TEMPLATES_OK), FERROUS_TEMPLATES_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
