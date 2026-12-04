//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_STREAM_OK` is success; failures are negative.
pub type FerrousStreamCode = i32;

/// The call succeeded.
pub const FERROUS_STREAM_OK: FerrousStreamCode = 0;
/// Null, empty or non-UTF-8 argument, or an argument outside its documented range (a width, height
/// or frame rate of zero, an unknown quality name). Nothing was evaluated.
pub const FERROUS_STREAM_E_INVALID: FerrousStreamCode = -1;
/// `service_id` is not in the catalog.
pub const FERROUS_STREAM_E_UNKNOWN_SERVICE: FerrousStreamCode = -2;
/// The service is a managed hand-off (TikTok): it has no manual server or key. Route the user to
/// the TikTok dock.
pub const FERROUS_STREAM_E_MANAGED: FerrousStreamCode = -3;
/// The service has no default ingest (Kick issues one per channel; Custom is "any URL") and no
/// `server_override` was given.
pub const FERROUS_STREAM_E_NEEDS_SERVER: FerrousStreamCode = -4;
/// The server/key pair has errors (`ferrous_stream_validate_json` lists them). Nothing was built.
pub const FERROUS_STREAM_E_VALIDATION: FerrousStreamCode = -5;
/// An argument is over its size limit (service id 64 B, server 2 KiB, key 4 KiB).
pub const FERROUS_STREAM_E_TOO_LARGE: FerrousStreamCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_STREAM_E_PANIC: FerrousStreamCode = -8;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_STREAM_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_stream_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-streamservices-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousStreamCode, message: impl Into<String>) -> FerrousStreamCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_STREAM_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousStreamCode>(f: F) -> FerrousStreamCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-streamservices ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-streamservices-ffi: {message}");
            set_last_error(message);
            FERROUS_STREAM_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-streamservices ABI: {}",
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
        assert_eq!(code, FERROUS_STREAM_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_STREAM_OK), FERROUS_STREAM_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
