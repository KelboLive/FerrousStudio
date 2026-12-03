//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_VST3_OK` is success; failures are negative.
pub type FerrousVst3Code = i32;

/// The call succeeded.
pub const FERROUS_VST3_OK: FerrousVst3Code = 0;
/// Null pointer, malformed UTF-8 or JSON, or a value out of range. Nothing was changed.
pub const FERROUS_VST3_E_INVALID: FerrousVst3Code = -1;
/// No such plugin class, parameter or program.
pub const FERROUS_VST3_E_NOT_FOUND: FerrousVst3Code = -2;
/// The plugin could not be loaded or created.
pub const FERROUS_VST3_E_LOAD: FerrousVst3Code = -3;
/// The plugin's editor failed (no editor, wrong platform, attach failed).
pub const FERROUS_VST3_E_EDITOR: FerrousVst3Code = -4;
/// The editor is already open, or is not open, for this plugin.
pub const FERROUS_VST3_E_STATE: FerrousVst3Code = -5;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_VST3_E_PANIC: FerrousVst3Code = -6;
/// Not available on this platform (plugin editors are Windows-only).
pub const FERROUS_VST3_E_UNSUPPORTED: FerrousVst3Code = -7;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_VST3_ABI_VERSION: u32 = 0x0001_0000;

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
    log::warn!("ferrous-vst3-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousVst3Code, message: impl Into<String>) -> FerrousVst3Code {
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
/// `FERROUS_VST3_E_PANIC`. No panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousVst3Code>(f: F) -> FerrousVst3Code {
    begin();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-vst3 ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-vst3-ffi: {message}");
            set_last_error(message);
            FERROUS_VST3_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-vst3 ABI: {}",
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
        assert_eq!(code, FERROUS_VST3_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn begin_clears_the_message() {
        set_last_error("old");
        begin();
        assert!(last_error_message().is_none());
    }
}
