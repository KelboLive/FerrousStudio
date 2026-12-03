//! UTF-8 `char*` helpers.
//!
//! Ownership rules (also documented in `include/ferrous.h` and `README.md`):
//! - Every string the ABI *returns* is allocated by Rust with the Rust allocator (via
//!   `CString`). Free it with [`crate::ferrous_string_free`] and nothing else. Never call
//!   `free()` on it from C/C++, and never pass a Rust-owned string back to Rust to be freed
//!   twice.
//! - Every string the ABI *accepts* is borrowed for the duration of the call and must be a
//!   NUL-terminated UTF-8 buffer owned by the caller. Rust never retains the pointer.
//! - The version string from [`crate::ferrous_version_string`] is a `'static` C literal and
//!   must **not** be freed.

use std::ffi::{c_char, CStr, CString};

use crate::error::{set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_E_INVALID};

/// Borrows a caller-owned, NUL-terminated UTF-8 string.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated byte sequence valid for the call.
pub unsafe fn input_str<'a>(ptr: *const c_char) -> Result<&'a str, FerrousCode> {
    if ptr.is_null() {
        set_last_error("null string pointer");
        return Err(FERROUS_E_INVALID);
    }
    // SAFETY: the caller guarantees a NUL-terminated string for the duration of the call.
    match unsafe { CStr::from_ptr(ptr) }.to_str() {
        Ok(s) => Ok(s),
        Err(_) => {
            set_last_error("string is not valid UTF-8");
            Err(FERROUS_E_INVALID)
        }
    }
}

/// Writes a Rust-owned copy of `value` to `*out`.
///
/// On success `*out` must be released with [`crate::ferrous_string_free`]. On failure `*out`
/// is left null and nothing is leaked.
///
/// # Safety
/// `out` must be null or point to writable storage for one `char*`.
pub unsafe fn write_string(out: *mut *mut c_char, value: &str) -> FerrousCode {
    if out.is_null() {
        set_last_error("null output string pointer");
        return FERROUS_E_INVALID;
    }
    // SAFETY: out is non-null and writable per the caller's contract.
    unsafe { *out = std::ptr::null_mut() };
    match CString::new(value) {
        Ok(c_string) => {
            // SAFETY: out is non-null and writable.
            unsafe { *out = c_string.into_raw() };
            crate::error::FERROUS_OK
        }
        Err(_) => {
            // A NUL inside a Rust string cannot be represented in C. JSON from serde_json
            // escapes NUL, so this only hits a malformed panic message.
            set_last_error("string contains an interior NUL byte");
            FERROUS_E_ENGINE
        }
    }
}

/// Writes a possibly-absent message to `*out`; returns 1 when a message was written, 0 when
/// there was none.
///
/// # Safety
/// `out` must be null or point to writable storage for one `char*`.
pub unsafe fn write_optional_string(out: *mut *mut c_char, value: Option<&str>) -> i32 {
    if out.is_null() {
        set_last_error("null output string pointer");
        return FERROUS_E_INVALID;
    }
    // SAFETY: out is non-null and writable.
    unsafe { *out = std::ptr::null_mut() };
    let Some(value) = value else { return 0 };
    match unsafe { write_string(out, value) } {
        crate::error::FERROUS_OK => 1,
        code => code,
    }
}
