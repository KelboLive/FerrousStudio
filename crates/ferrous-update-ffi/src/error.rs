//! Error codes, the thread-local error message and panic containment.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// An FFI result code. `FERROUS_UPDATE_OK` is success; failures are negative.
pub type FerrousUpdateCode = i32;

/// The call succeeded.
pub const FERROUS_UPDATE_OK: FerrousUpdateCode = 0;
/// Null, empty or non-UTF-8 argument, or an argument that cannot be what it must be (a version that
/// is not semver, an unknown channel, an expected hash that is not 64 hex characters). Nothing was read.
pub const FERROUS_UPDATE_E_INVALID: FerrousUpdateCode = -1;
/// A file the caller named does not exist.
pub const FERROUS_UPDATE_E_NOT_FOUND: FerrousUpdateCode = -2;
/// A file could not be read.
pub const FERROUS_UPDATE_E_IO: FerrousUpdateCode = -4;
/// The manifest is not UTF-8 JSON in the `ferrous.update/1` shape. Only reported for a manifest
/// whose signature already verified: unsigned bytes are never parsed.
pub const FERROUS_UPDATE_E_MALFORMED: FerrousUpdateCode = -5;
/// The manifest's `schema` is not `ferrous.update/1`.
pub const FERROUS_UPDATE_E_SCHEMA: FerrousUpdateCode = -6;
/// The manifest is over 1 MiB, or the signature file is over 4 KiB.
pub const FERROUS_UPDATE_E_TOO_LARGE: FerrousUpdateCode = -7;
/// A Rust panic was caught at the FFI boundary. The call had no effect.
pub const FERROUS_UPDATE_E_PANIC: FerrousUpdateCode = -8;
/// The signature does not verify over the manifest bytes with this key.
pub const FERROUS_UPDATE_E_BAD_SIGNATURE: FerrousUpdateCode = -9;
/// The signature file is not base64 of a 64-byte Ed25519 signature.
pub const FERROUS_UPDATE_E_SIGNATURE_FORMAT: FerrousUpdateCode = -10;
/// The public key is not 64 hex characters (32 bytes).
pub const FERROUS_UPDATE_E_KEY_LENGTH: FerrousUpdateCode = -11;
/// The public key has the right length but is not hex or not a valid Ed25519 point.
pub const FERROUS_UPDATE_E_KEY_FORMAT: FerrousUpdateCode = -12;
/// The file's SHA-256 is not the expected one.
pub const FERROUS_UPDATE_E_HASH_MISMATCH: FerrousUpdateCode = -13;
/// The file's size is not the expected one.
pub const FERROUS_UPDATE_E_SIZE_MISMATCH: FerrousUpdateCode = -14;

/// ABI generation, `major << 16 | minor`. The shell refuses a mismatch.
pub const FERROUS_UPDATE_ABI_VERSION: u32 = 0x0001_0000;

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Records an error for the current thread and the log. A later success does not clear it:
/// `ferrous_update_last_error` keeps the most recent failure until the next one replaces it.
pub fn set_last_error(message: impl Into<String>) {
    let message = message.into();
    log::warn!("ferrous-update-ffi: {message}");
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(message));
}

/// The current thread's last error, if any.
pub fn last_error_message() -> Option<String> {
    LAST_ERROR.with(|slot| slot.borrow().clone())
}

/// Records `message` and returns `code`.
pub fn fail(code: FerrousUpdateCode, message: impl Into<String>) -> FerrousUpdateCode {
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

/// Runs `f` as one fallible entry point and turns a panic into `FERROUS_UPDATE_E_PANIC`. No
/// panic may unwind into C or C++.
pub fn guard<F: FnOnce() -> FerrousUpdateCode>(f: F) -> FerrousUpdateCode {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(code) => code,
        Err(payload) => {
            let message = format!(
                "panic caught at the ferrous-update ABI: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-update-ffi: {message}");
            set_last_error(message);
            FERROUS_UPDATE_E_PANIC
        }
    }
}

/// Like [`guard`] for entry points that return a value and cannot report an error.
pub fn guard_value<T, F: FnOnce() -> T>(default: T, f: F) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => v,
        Err(payload) => {
            set_last_error(format!(
                "panic caught at the ferrous-update ABI: {}",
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
        assert_eq!(code, FERROUS_UPDATE_E_PANIC);
        assert!(last_error_message().unwrap().contains("boom"));
    }

    #[test]
    fn success_does_not_clear_the_message() {
        set_last_error("old");
        assert_eq!(guard(|| FERROUS_UPDATE_OK), FERROUS_UPDATE_OK);
        assert_eq!(last_error_message().as_deref(), Some("old"));
    }
}
