//! Result codes, the thread-local error message and panic containment.
//!
//! Every fallible entry point returns a [`FtCode`] (`int32_t`). On failure the message is
//! available from [`crate::ft_tiktok_last_error`] on the same thread. No Rust panic is allowed
//! to unwind into C or C++: each entry point runs inside `catch_unwind` and turns a panic into
//! [`FT_E_PANIC`].

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

/// Returned when a call succeeded.
pub const FT_OK: FtCode = 0;
/// Null pointer, malformed UTF-8, bad JSON or a value out of range. Nothing was changed.
pub const FT_E_INVALID: FtCode = -1;
/// The service reported an error; see the message (or the event's `text`).
pub const FT_E_ENGINE: FtCode = -4;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FT_E_PANIC: FtCode = -5;
/// The shutdown wait elapsed before Streamlabs confirmed the room ended.
pub const FT_E_TIMEOUT: FtCode = -7;

/// An FFI result code. Negative values are errors, `FT_OK` is success.
pub type FtCode = i32;

/// ABI generation. Bumped on incompatible layout or signature changes.
///
/// Encoding: `major << 16 | minor`. The shell refuses to load a handle whose
/// [`crate::ft_tiktok_abi_version`] is not this value.
pub const FT_TIKTOK_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    /// Last error on this thread. `RefCell` because the ABI has no thread-local destructor hook.
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Forgets the previous error. Called at the start of every fallible entry point.
pub fn begin() {
    LAST_ERROR.with(|slot| *slot.borrow_mut() = None);
}

/// Records an error for the current thread and for the log.
pub(crate) fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-tiktok-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub(crate) fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// A human-readable description of a caught panic payload.
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Runs `f`, converting a panic into [`FT_E_PANIC`] and an error message.
pub(crate) fn guard<F: FnOnce() -> FtCode>(f: F) -> FtCode {
    install_panic_hook();
    begin();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the Ferrous TikTok ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-tiktok-ffi: {message}");
            set_last_error(message);
            FT_E_PANIC
        }
    }
}

/// Like [`guard`] for void entry points (free functions).
pub(crate) fn guard_void<F: FnOnce()>(f: F) {
    install_panic_hook();
    begin();
    if let Err(payload) = catch_unwind(AssertUnwindSafe(f)) {
        let message = format!(
            "panic caught at the Ferrous TikTok ABI: {}",
            panic_message(payload.as_ref())
        );
        log::error!("ferrous-tiktok-ffi: {message}");
        set_last_error(message);
    }
}

/// Installs a panic hook once, so a panic is logged even when it is later caught by [`guard`].
///
/// The hook chains to the previously installed hook (usually the default one), so the host's
/// behaviour is unchanged.
pub(crate) fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log::error!("ferrous-tiktok-ffi: panic: {info}");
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
        assert_eq!(code, FT_E_PANIC);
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
