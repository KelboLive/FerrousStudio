//! Error codes, the thread-local error message and panic containment.
//!
//! Fallible entry points return a [`FerrousCode`] (`i32`). On failure the message is available
//! from [`crate::ferrous_engine_last_error`] (per handle, sticky) or
//! [`crate::ferrous_last_error`] (thread-local, cleared by the next fallible call).

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

/// Returned when a call succeeded.
pub const FERROUS_OK: FerrousCode = 0;
/// Null pointer, malformed UTF-8, bad JSON or a value out of range. Nothing was changed.
pub const FERROUS_E_INVALID: FerrousCode = -1;
/// The engine is not running (or has already been destroyed).
pub const FERROUS_E_NOT_RUNNING: FerrousCode = -2;
/// The engine is busy (for example a pipeline change while recording).
pub const FERROUS_E_BUSY: FerrousCode = -3;
/// The engine reported an error; see the message.
pub const FERROUS_E_ENGINE: FerrousCode = -4;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_E_PANIC: FerrousCode = -5;
/// Not implemented in this Phase 1 slice; see the crate README.
pub const FERROUS_E_UNSUPPORTED: FerrousCode = -6;
/// An operation timed out.
pub const FERROUS_E_TIMEOUT: FerrousCode = -7;
/// No data is ready yet (poll again later).
pub const FERROUS_E_AGAIN: FerrousCode = -8;

/// An FFI result code. Negative values are errors, `FERROUS_OK` is success.
pub type FerrousCode = i32;

/// ABI generation. Bumped on incompatible layout or signature changes.
///
/// Encoding: `major << 16 | minor`. The shell refuses to load a handle whose
/// [`crate::ferrous_abi_version`] is not this value.
pub const FERROUS_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    /// Last error on this thread. `RefCell` because the ABI has no thread-local destructor hook.
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Forgets the previous error. Called at the start of every fallible entry point.
pub fn begin() {
    LAST_ERROR.with(|slot| *slot.borrow_mut() = None);
}

/// Records an error for the current thread and for the log.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// A human-readable description of a caught panic payload.
pub(crate) fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Runs `f`, converting a panic into `FERROUS_E_PANIC` and an error message.
///
/// No panic is ever allowed to cross the C boundary: unwinding into C++ is undefined behaviour
/// and would skip C++ destructors. Every entry point uses this (directly or via
/// [`crate::engine::guard_ptr`]).
pub fn guard<F: FnOnce() -> FerrousCode>(f: F) -> FerrousCode {
    install_panic_hook();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the Ferrous ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-ffi: {message}");
            set_last_error(message);
            FERROUS_E_PANIC
        }
    }
}

/// Installs a panic hook once, so a panic is logged even when it is later caught by [`guard`].
///
/// The hook chains to the previously installed hook (usually the default one), so the host's
/// behaviour is unchanged.
pub fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log::error!("ferrous-ffi: panic: {info}");
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panics_become_error_codes() {
        begin();
        let code = guard(|| panic!("boom"));
        assert_eq!(code, FERROUS_E_PANIC);
        let message = last_error_message().expect("message");
        assert!(message.contains("boom"));
    }

    #[test]
    fn begin_clears_the_message() {
        set_last_error("old");
        assert!(last_error_message().is_some());
        begin();
        assert!(last_error_message().is_none());
    }
}
