//! Command entry points: one function per `ferrous_tiktok::Command`.
//!
//! All of these except [`ft_tiktok_shutdown`] are non-blocking: they update the service (or
//! queue work on its runtime) and return immediately. State changes come back as
//! `FT_TIKTOK_EVENT_STATE` events; the go-live outcome is read with
//! [`crate::ft_tiktok_take_start_result`].
//!
//! Individual functions are used instead of a tagged command struct because the Qt side calls
//! them from typed slots; adding a command later is an additive change.

use std::time::Duration;

use ferrous_tiktok::{Command, LiveStatus};

use crate::error::{guard, set_last_error, FtCode, FT_E_INVALID, FT_E_TIMEOUT, FT_OK};
use crate::handle::FtTikTok;
use crate::strings::input_str;

/// Shared null check for every command.
///
/// # Safety
/// `handle` must be null or a live handle from [`crate::ft_tiktok_new`].
unsafe fn service<'a>(handle: *mut FtTikTok) -> Result<&'a FtTikTok, FtCode> {
    // SAFETY: the caller promises a live handle or null; null is rejected below.
    match unsafe { handle.as_ref() } {
        Some(handle) => Ok(handle),
        None => {
            set_last_error("null TikTok handle");
            Err(FT_E_INVALID)
        }
    }
}

/// Applies a command that takes no argument.
///
/// # Safety
/// `handle` must be null or a live handle from [`crate::ft_tiktok_new`].
unsafe fn apply(handle: *mut FtTikTok, command: Command) -> FtCode {
    // SAFETY: the caller promises a live handle.
    let handle = match unsafe { service(handle) } {
        Ok(handle) => handle,
        Err(code) => return code,
    };
    handle.service().execute(command);
    FT_OK
}

/// Begins the browser sign-in. `FT_TIKTOK_EVENT_LOGIN_URL` follows, then state changes.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_sign_in(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::SignIn) })
}

/// Forgets the stored token and drops the in-memory client.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_sign_out(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::SignOut) })
}

/// Re-reads the stored token and checks the account.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_retry(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::Retry) })
}

/// Asks Streamlabs for the signed-in account again.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_check_account(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::CheckAccount) })
}

/// Creates the room from the current settings. Non-blocking; watch the events and
/// [`crate::ft_tiktok_take_start_result`].
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_go_live(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::GoLive) })
}

/// Abandons an in-flight start; any room it created is ended.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_cancel_start(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::CancelStart) })
}

/// The output stopped or failed to connect: end the room. Non-blocking.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_stream_stopped(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::StreamStopped) })
}

/// Ends the room without waiting for the output. Non-blocking.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_end_live(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::EndLive) })
}

/// Stops watching the room feed.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_disconnect_chat(handle: *mut FtTikTok) -> FtCode {
    // SAFETY: the caller promises a live handle.
    guard(|| unsafe { apply(handle, Command::DisconnectChat) })
}

/// Turns "Use TikTok for the next stream" on or off.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_enabled(handle: *mut FtTikTok, enabled: bool) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        handle.service().execute(Command::SetEnabled(enabled));
        FT_OK
    })
}

/// Sets the room title.
///
/// # Safety
/// `handle` must be live; `title` must be null or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_title(
    handle: *mut FtTikTok,
    title: *const std::ffi::c_char,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: the caller promises a valid or null string.
        let title = match unsafe { input_str(title) } {
            Ok(title) => title,
            Err(code) => return code,
        };
        handle
            .service()
            .execute(Command::SetTitle(title.to_owned()));
        FT_OK
    })
}

/// Picks a category. An empty `id` means "Other".
///
/// # Safety
/// `handle` must be live; `name`/`id` must be null or NUL-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_category(
    handle: *mut FtTikTok,
    name: *const std::ffi::c_char,
    id: *const std::ffi::c_char,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: the caller promises valid or null strings.
        let (name, id) = unsafe { (input_str(name), input_str(id)) };
        let (name, id) = match (name, id) {
            (Ok(name), Ok(id)) => (name, id),
            (Err(code), _) | (_, Err(code)) => return code,
        };
        handle.service().execute(Command::SetCategory {
            name: name.to_owned(),
            id: id.to_owned(),
        });
        FT_OK
    })
}

/// The person typed a category name; clears any previously picked id.
///
/// # Safety
/// `handle` must be live; `query` must be null or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_category_query(
    handle: *mut FtTikTok,
    query: *const std::ffi::c_char,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: the caller promises a valid or null string.
        let query = match unsafe { input_str(query) } {
            Ok(query) => query,
            Err(code) => return code,
        };
        handle
            .service()
            .execute(Command::SetCategoryQuery(query.to_owned()));
        FT_OK
    })
}

/// Marks the room mature (18+).
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_set_mature(handle: *mut FtTikTok, mature: bool) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        handle.service().execute(Command::SetMature(mature));
        FT_OK
    })
}

/// Searches categories. Debounce keystrokes before calling. The result arrives as
/// `FT_TIKTOK_EVENT_CATEGORIES` (also reflected in the next snapshot).
///
/// # Safety
/// `handle` must be live; `query` must be null or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_search_categories(
    handle: *mut FtTikTok,
    query: *const std::ffi::c_char,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: the caller promises a valid or null string.
        let query = match unsafe { input_str(query) } {
            Ok(query) => query,
            Err(code) => return code,
        };
        handle.service().search_categories(query);
        FT_OK
    })
}

/// Starts watching `user`'s public room feed (chat, gifts, likes, follows, viewers).
///
/// # Safety
/// `handle` must be live; `user` must be null or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_connect_chat(
    handle: *mut FtTikTok,
    user: *const std::ffi::c_char,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: the caller promises a valid or null string.
        let user = match unsafe { input_str(user) } {
            Ok(user) => user,
            Err(code) => return code,
        };
        handle.service().connect_chat(user);
        FT_OK
    })
}

/// Ends the room, waiting at most `wait_ms` for Streamlabs to confirm. **Blocks the calling
/// thread**; call it on a worker thread, never from the notify callback (which runs on a
/// runtime thread) and never from inside an async runtime.
///
/// Returns `FT_OK` when the room is confirmed ended (or there was none) and `FT_E_TIMEOUT` when
/// the wait elapsed. On timeout the room may still be open; the durable session id makes the
/// next launch clean it up.
///
/// # Safety
/// `handle` must be a live handle returned by [`crate::ft_tiktok_new`].
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_shutdown(handle: *mut FtTikTok, wait_ms: u32) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle.
        let handle = match unsafe { service(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        if handle
            .service()
            .end_blocking_within(Duration::from_millis(u64::from(wait_ms)))
        {
            return FT_OK;
        }
        // `end_blocking_within` also reports false when there is no room to end (signed out, or
        // no client yet). That is success: nothing is left open.
        if handle.service().snapshot().status == LiveStatus::Idle {
            return FT_OK;
        }
        set_last_error("the TikTok room was not confirmed ended before the timeout");
        FT_E_TIMEOUT
    })
}
