//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_LOUDNESS_OK` is success; failures are negative.
pub type FerrousLoudnessCode = i32;

/// The call succeeded.
pub const FERROUS_LOUDNESS_OK: FerrousLoudnessCode = 0;
/// Null handle, null sample pointer, or an argument that is not a finite number.
pub const FERROUS_LOUDNESS_E_INVALID: FerrousLoudnessCode = -1;
/// A value outside its documented range: sample rate (8000 to 192000 Hz), channel count (1 to 8),
/// a loudness target (-70 to 0 LUFS) or a true-peak ceiling (-40 to +6 dBTP).
pub const FERROUS_LOUDNESS_E_RANGE: FerrousLoudnessCode = -3;
/// A push of more than one second of frames. Nothing was analysed.
pub const FERROUS_LOUDNESS_E_TOO_LARGE: FerrousLoudnessCode = -7;
/// A Rust panic was caught at the FFI boundary. The analyzer that panicked refuses further calls
/// until `ferrous_loudness_reset`.
pub const FERROUS_LOUDNESS_E_PANIC: FerrousLoudnessCode = -8;
/// Nothing measurable yet: advice needs at least one gated 400 ms block (the signal is shorter
/// than 400 ms, or quieter than -70 LUFS throughout).
pub const FERROUS_LOUDNESS_E_NO_DATA: FerrousLoudnessCode = -9;
/// The analyzer's history is full (about 58 hours of audio). Read the result and reset.
pub const FERROUS_LOUDNESS_E_LIMIT: FerrousLoudnessCode = -10;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_LOUDNESS_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_loudness_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-loudness-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousLoudnessCode, message: impl Into<String>) -> FerrousLoudnessCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_LOUDNESS_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousLoudnessCode>(f: F) -> FerrousLoudnessCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-loudness ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-loudness-ffi: {message}");
            set_last_error(message);
            FERROUS_LOUDNESS_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-loudness ABI: {}",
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
        assert_eq!(code, FERROUS_LOUDNESS_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_LOUDNESS_OK), FERROUS_LOUDNESS_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
