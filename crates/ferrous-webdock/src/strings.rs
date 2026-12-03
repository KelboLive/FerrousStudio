//! UTF-8 `char*` helpers.
//!
//! Ownership rules (also in `include/ferrous_webdock.h` and `README.md`):
//! - Every string the ABI *returns* is allocated by Rust with the Rust allocator (via
//!   `CString`). Free it with [`ferrous_webdock_string_free`] and nothing else. Never call
//!   `free()` on it from C/C++, and never pass a Rust-owned string back to Rust to be freed twice.
//! - Every string the ABI *accepts* is borrowed for the duration of the call and must be a
//!   NUL-terminated UTF-8 buffer owned by the caller. Rust never retains the pointer.

use std::ffi::{c_char, CStr, CString};
use std::ptr;

use crate::error::{set_last_error, FerrousWebdockCode, FERROUS_WEBDOCK_E_INVALID};

/// Borrows a caller-owned, NUL-terminated UTF-8 string.
///
/// # Safety
/// `pointer` must be null or point to a NUL-terminated byte sequence valid for the call.
pub(crate) unsafe fn input_str<'a>(pointer: *const c_char) -> Result<&'a str, FerrousWebdockCode> {
    if pointer.is_null() {
        set_last_error("null string pointer");
        return Err(FERROUS_WEBDOCK_E_INVALID);
    }
    // SAFETY: the caller guarantees a NUL-terminated string for the duration of the call.
    match unsafe { CStr::from_ptr(pointer) }.to_str() {
        Ok(text) => Ok(text),
        Err(_) => {
            set_last_error("string is not valid UTF-8");
            Err(FERROUS_WEBDOCK_E_INVALID)
        }
    }
}

/// Borrows an optional (null-allowed) caller-owned UTF-8 string.
///
/// # Safety
/// `pointer` must be null or point to a NUL-terminated byte sequence valid for the call.
pub(crate) unsafe fn input_str_opt<'a>(
    pointer: *const c_char,
) -> Result<Option<&'a str>, FerrousWebdockCode> {
    if pointer.is_null() {
        return Ok(None);
    }
    // SAFETY: forwarded from the caller's contract.
    unsafe { input_str(pointer) }.map(Some)
}

/// Allocates a Rust-owned NUL-terminated copy of `value`.
///
/// Interior NUL bytes cannot exist in a C string; they are replaced with a space. The result is
/// never null unless the allocation itself fails.
pub(crate) fn owned_c_string(value: &str) -> *mut c_char {
    match CString::new(value) {
        Ok(string) => string.into_raw(),
        Err(_) => {
            let sanitized = value.replace('\0', " ");
            CString::new(sanitized)
                .map(CString::into_raw)
                .unwrap_or(ptr::null_mut())
        }
    }
}

/// Like [`owned_c_string`], with `None` becoming a null pointer.
pub(crate) fn optional_c_string(value: Option<&str>) -> *mut c_char {
    value.map(owned_c_string).unwrap_or(ptr::null_mut())
}

/// Zeroes and frees a string returned by this ABI.
///
/// # Safety
/// `text` must be null or a pointer returned by this ABI that has not been freed yet.
pub(crate) unsafe fn free_rust_string(text: *mut c_char) {
    if text.is_null() {
        return;
    }
    // SAFETY: the pointer came from `CString::into_raw` in this ABI and is freed exactly once.
    let len = unsafe { CStr::from_ptr(text) }.to_bytes().len();
    unsafe { ptr::write_bytes(text.cast::<u8>(), 0, len) };
    // SAFETY: same allocation, now zeroed; `CString::from_raw` takes back ownership.
    drop(unsafe { CString::from_raw(text) });
}

/// Zeroes and frees a string returned by this ABI. Null is a no-op.
///
/// # Safety
/// `text` must be null or a pointer returned by this ABI that has not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_string_free(text: *mut c_char) {
    crate::error::guard_void(|| {
        // SAFETY: forwarded from the caller's contract.
        unsafe { free_rust_string(text) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{begin, last_error_message};

    #[test]
    fn null_input_is_rejected() {
        begin();
        // SAFETY: null is explicitly allowed by the contract.
        let result = unsafe { input_str(ptr::null()) };
        assert!(result.is_err());
        assert!(last_error_message().is_some());
    }

    #[test]
    fn null_optional_input_is_none() {
        // SAFETY: null is explicitly allowed by the contract.
        let result = unsafe { input_str_opt(ptr::null()) }.expect("null is allowed");
        assert!(result.is_none());
    }

    #[test]
    fn interior_nul_is_replaced() {
        let text = owned_c_string("a\0b");
        assert!(!text.is_null());
        // SAFETY: freshly allocated by `owned_c_string`.
        let value = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned();
        assert_eq!(value, "a b");
        // SAFETY: freshly allocated by `owned_c_string`.
        unsafe { free_rust_string(text) };
    }
}
