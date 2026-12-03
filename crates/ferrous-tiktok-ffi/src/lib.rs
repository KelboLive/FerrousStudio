//! C ABI for the Ferrous TikTok LIVE service, used by the Qt shell.
//!
//! This is the Qt-side counterpart of the headless `ferrous_tiktok::TikTokService`: an opaque
//! [`FtTikTok`] handle, one entry point per command, a bounded event poll, flat `#[repr(C)]`
//! state/event structs and Rust-owned strings. The C header lives in
//! `include/ferrous_tiktok.h`; regenerate it with the command in `README.md`.
//!
//! # Threading
//! Each handle owns a dedicated thread running a two-worker Tokio runtime. The service receives
//! that runtime's [`tokio::runtime::Handle`]; all HTTP, login and WebSocket work stays there.
//!
//! - Cheap calls (`ft_tiktok_set_*`, `ft_tiktok_poll_events`, `ft_tiktok_snapshot`,
//!   `ft_tiktok_take_start_result`, the free helpers) may run on the Qt GUI thread. They never
//!   block on network work.
//! - `ft_tiktok_shutdown` waits up to `wait_ms` for Streamlabs to confirm the room ended, and
//!   `ft_tiktok_free` performs the same bounded wait before joining the runtime thread. Call
//!   both from a worker thread (or accept the wait at app exit). Do not call either from the
//!   notify callback: that callback runs on a runtime thread.
//! - The notify callback is invoked from whichever thread queued the event (a service worker or
//!   the caller of a command). In Qt it must only emit a queued signal / post a queued
//!   invocation; it must not touch widgets or call back into the ABI.
//! - No command may run concurrently with `ft_tiktok_free` on the same handle.
//!
//! # Ownership
//! - `FtTikTok*` is created by [`ft_tiktok_new`] and destroyed exactly once by
//!   [`ft_tiktok_free`]. Null is accepted by `free` (and by every free helper).
//! - Every `char*` returned by this ABI is allocated by Rust and released with
//!   [`ft_tiktok_string_free`] (or by the matching `*_free` helper). The string free zeroes the
//!   bytes first, so a stream key does not linger.
//! - Every `const char*` passed in is borrowed for the call only; Rust never retains it. It must
//!   be NUL-terminated UTF-8.
//! - `FtTikTokEvent`, `FtTikTokSnapshot` and `FtTikTokStartResult` are values the caller owns.
//!   Their nested strings/arrays are Rust-owned and must be released with the matching helper.
//!
//! # Security
//! `FtTikTokStartResult.key` is the RTMP stream key. Copy it straight into the encoder, then
//! call [`ft_tiktok_start_result_free`] immediately. Never log it, show it, or keep it in a Qt
//! model. Events deliberately carry only the room id, never the key. The Streamlabs token lives
//! in Windows Credential Manager by default; [`ft_tiktok_new`]'s `store.token` exists only for
//! tests and embedded hosts.
//!
//! No Rust panic crosses the boundary: every entry point runs inside `catch_unwind` and turns a
//! panic into `FT_E_PANIC` plus a log line.

#![deny(unsafe_op_in_unsafe_fn)]

mod commands;
mod dto;
mod error;
mod events;
mod handle;
mod strings;

use std::ffi::c_char;

pub use commands::{
    ft_tiktok_cancel_start, ft_tiktok_check_account, ft_tiktok_connect_chat,
    ft_tiktok_disconnect_chat, ft_tiktok_end_live, ft_tiktok_go_live, ft_tiktok_retry,
    ft_tiktok_search_categories, ft_tiktok_set_category, ft_tiktok_set_category_query,
    ft_tiktok_set_enabled, ft_tiktok_set_mature, ft_tiktok_set_title, ft_tiktok_shutdown,
    ft_tiktok_sign_in, ft_tiktok_sign_out, ft_tiktok_stream_stopped,
};
pub use dto::*;
pub use error::{
    FtCode, FT_E_ENGINE, FT_E_INVALID, FT_E_PANIC, FT_E_TIMEOUT, FT_OK, FT_TIKTOK_ABI_VERSION,
};
pub use events::{
    ft_tiktok_event_free, ft_tiktok_poll_events, ft_tiktok_snapshot, ft_tiktok_snapshot_free,
    ft_tiktok_start_result_free, ft_tiktok_take_start_result,
};
pub use handle::{ft_tiktok_free, ft_tiktok_new, ft_tiktok_set_notify, FtTikTok};
pub use strings::{ft_tiktok_bytes_free, ft_tiktok_string_free};

/// ABI generation, `0x00010000` for this header. Compare it at startup and refuse a mismatch.
#[no_mangle]
pub extern "C" fn ft_tiktok_abi_version() -> u32 {
    // Pure, but contained like every other entry point so nothing can unwind into C.
    std::panic::catch_unwind(|| FT_TIKTOK_ABI_VERSION).unwrap_or_default()
}

/// Copies the calling thread's last error message into `out` (NUL-terminated) and returns its
/// byte length, or 0 when there is none.
///
/// The message is recorded by the last fallible call on this thread and cleared at the start of
/// the next one, so read it immediately after a failure. When `out` is null or `cap` is too
/// small the message is truncated to `cap - 1` bytes (always NUL-terminated); the full required
/// length (excluding the NUL) is still returned, so callers can retry with a larger buffer.
///
/// # Safety
/// `out` must be null or point to `cap` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_last_error(out: *mut c_char, cap: usize) -> i32 {
    // This one must not call `begin()`: reading the message is the point.
    crate::error::install_panic_hook();
    let read = || -> i32 {
        let Some(message) = error::last_error_message() else {
            return 0;
        };
        let bytes = message.as_bytes();
        if !out.is_null() && cap > 0 {
            let copied = bytes.len().min(cap - 1);
            // SAFETY: the caller provides `cap` writable bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), copied);
                *out.add(copied) = 0;
            }
        }
        bytes.len() as i32
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)) {
        Ok(length) => length,
        Err(_) => error::FT_E_PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_version_is_one_zero() {
        assert_eq!(ft_tiktok_abi_version(), 0x0001_0000);
        assert_eq!(ft_tiktok_abi_version(), FT_TIKTOK_ABI_VERSION);
    }

    #[test]
    fn last_error_truncates_but_reports_the_length() {
        error::begin();
        error::set_last_error("a long message");
        let mut buffer = [0u8; 4];
        // SAFETY: the buffer is writable for `cap` bytes.
        let needed = unsafe { ft_tiktok_last_error(buffer.as_mut_ptr().cast(), buffer.len()) };
        assert_eq!(needed, 14);
        assert_eq!(&buffer[..3], b"a l");
        assert_eq!(buffer[3], 0);
        error::begin();
        // SAFETY: null/0 is explicitly allowed.
        assert_eq!(unsafe { ft_tiktok_last_error(std::ptr::null_mut(), 0) }, 0);
    }
}
