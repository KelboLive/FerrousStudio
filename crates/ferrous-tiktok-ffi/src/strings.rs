//! UTF-8 `char*` and byte-buffer helpers.
//!
//! Ownership rules (also in `include/ferrous_tiktok.h` and `README.md`):
//! - Every string the ABI *returns* is allocated by Rust with the Rust allocator (via
//!   `CString`). Free it with [`ft_tiktok_string_free`] and nothing else. Never call `free()`
//!   on it from C/C++, and never pass a Rust-owned string back to Rust to be freed twice.
//! - Every string the ABI *accepts* is borrowed for the duration of the call and must be a
//!   NUL-terminated UTF-8 buffer owned by the caller. Rust never retains the pointer.
//! - [`ft_tiktok_string_free`] zeroes the bytes before releasing them, so an RTMP key copied
//!   out of [`crate::ft_tiktok_take_start_result`] is wiped the moment the shell is done with
//!   it.
//! - [`ft_tiktok_bytes_free`] releases a Rust-owned [`crate::FtTikTokBytes`] buffer the same
//!   way; no current call returns one.

use std::ffi::{c_char, CStr, CString};
use std::ptr;

use crate::dto::FtTikTokBytes;
use crate::error::{set_last_error, FtCode, FT_E_INVALID};

/// Borrows a caller-owned, NUL-terminated UTF-8 string.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated byte sequence valid for the call.
pub(crate) unsafe fn input_str<'a>(ptr: *const c_char) -> Result<&'a str, FtCode> {
    if ptr.is_null() {
        set_last_error("null string pointer");
        return Err(FT_E_INVALID);
    }
    // SAFETY: the caller guarantees a NUL-terminated string for the duration of the call.
    match unsafe { CStr::from_ptr(ptr) }.to_str() {
        Ok(s) => Ok(s),
        Err(_) => {
            set_last_error("string is not valid UTF-8");
            Err(FT_E_INVALID)
        }
    }
}

/// Allocates a Rust-owned NUL-terminated copy of `value`.
///
/// Interior NUL bytes cannot exist in a C string; they are replaced with a space. The result is
/// never null (an allocation failure aborts, as everywhere else in Rust).
pub(crate) fn owned_c_string(value: &str) -> *mut c_char {
    match CString::new(value) {
        Ok(c_string) => c_string.into_raw(),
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
    // Wipe before returning the allocation, so a stream key does not linger in freed memory.
    unsafe { ptr::write_bytes(text.cast::<u8>(), 0, len) };
    // SAFETY: same allocation, now zeroed; `CString::from_raw` takes back ownership.
    drop(unsafe { CString::from_raw(text) });
}

/// Zeroes and frees a byte buffer returned by this ABI.
///
/// # Safety
/// `data` must be null or a Rust-owned allocation of `len` bytes that has not been freed yet.
pub(crate) unsafe fn free_rust_bytes(data: *mut u8, len: usize) {
    if data.is_null() {
        return;
    }
    // SAFETY: `data`/`len` came from `Vec<u8>::into_raw_parts`-equivalent code in this ABI.
    unsafe { ptr::write_bytes(data, 0, len) };
    // SAFETY: reconstructs the exact allocation: `len` capacity, length `len`.
    drop(unsafe { Vec::from_raw_parts(data, len, len) });
}

/// Frees a UTF-8 string returned by this ABI. Null is a no-op. The bytes are zeroed first.
///
/// # Safety
/// `text` must be null or a pointer returned by this ABI that has not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_string_free(text: *mut c_char) {
    crate::error::guard_void(|| {
        // SAFETY: forwarded from the caller's contract.
        unsafe { free_rust_string(text) };
    });
}

/// Frees an [`FtTikTokBytes`] buffer returned by this ABI. Null is a no-op.
///
/// # Safety
/// `bytes` must be null or a pointer to a value returned by this ABI that has not been freed.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_bytes_free(bytes: *mut FtTikTokBytes) {
    crate::error::guard_void(|| {
        if bytes.is_null() {
            return;
        }
        // SAFETY: non-null and valid for the call per the caller's contract.
        let bytes = unsafe { &mut *bytes };
        // SAFETY: the buffer belongs to this ABI and is freed once.
        unsafe { free_rust_bytes(bytes.data, bytes.len) };
        bytes.data = ptr::null_mut();
        bytes.len = 0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{begin, last_error_message};

    #[test]
    fn null_input_is_rejected() {
        begin();
        let result = unsafe { input_str(ptr::null()) };
        assert!(result.is_err());
        assert!(last_error_message().is_some());
    }

    #[test]
    fn interior_nul_is_replaced() {
        let text = owned_c_string("a\0b");
        assert!(!text.is_null());
        // SAFETY: freshly allocated by `owned_c_string`.
        let value = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned();
        assert_eq!(value, "a b");
        unsafe { free_rust_string(text) };
    }

    #[test]
    fn bytes_round_trip_and_free() {
        // `free_rust_bytes` reconstructs a `Vec` with `len == capacity`, so the test allocation
        // must have exactly that capacity, like an ABI buffer would.
        let mut buffer = Vec::with_capacity(3);
        buffer.extend_from_slice(&[1u8, 2, 3]);
        assert_eq!(buffer.capacity(), 3);
        let mut bytes = FtTikTokBytes {
            struct_size: std::mem::size_of::<FtTikTokBytes>() as u32,
            _reserved: 0,
            len: buffer.len(),
            data: buffer.as_mut_ptr(),
        };
        // Simulate ABI ownership: the ABI owns the allocation, so forget the Vec first.
        std::mem::forget(buffer);
        unsafe { ft_tiktok_bytes_free(&mut bytes) };
        assert!(bytes.data.is_null());
        assert_eq!(bytes.len, 0);
    }
}
