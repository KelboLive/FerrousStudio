//! Flat `#[repr(C)]` values crossing the ABI.
//!
//! Layout rules:
//! - Every struct starts with `uint32_t struct_size`. On input the caller may leave it 0
//!   ("any version") or set it to `sizeof(TheStruct)`; a non-zero value smaller than the
//!   version this header was built against is rejected with [`crate::FT_E_INVALID`].
//! - All `char*` members are UTF-8, NUL-terminated and owned by Rust. Release them with
//!   [`crate::ft_tiktok_string_free`] (the whole event/snapshot/result helpers do this for
//!   their nested strings). Null means "not present".
//! - `FtTikTokCategory*` arrays are Rust-owned too; the matching `*_free` helper releases the
//!   array and every string in it.
//! - Integers are little-endian host values; the ABI is MSVC x86_64 only.

use std::ffi::{c_char, c_void};

// ---------------------------------------------------------------------------------------------
// Event kinds (one per `ferrous_tiktok::ServiceEvent` variant).
// ---------------------------------------------------------------------------------------------

/// Account, room status, settings, categories or chat state changed. `state` is filled in.
pub const FT_TIKTOK_EVENT_STATE: u32 = 0;
/// Open `text` (a URL) in the user's browser: the Streamlabs sign-in page.
pub const FT_TIKTOK_EVENT_LOGIN_URL: u32 = 1;
/// A category search finished. `text` is the query; `categories` is set on success, `detail`
/// holds the error on failure.
pub const FT_TIKTOK_EVENT_CATEGORIES: u32 = 2;
/// A room was created. `detail` is the Streamlabs room id. Fetch the RTMP credentials with
/// [`crate::ft_tiktok_take_start_result`] (the key is deliberately **not** carried in events).
pub const FT_TIKTOK_EVENT_LIVE_STARTED: u32 = 3;
/// Starting the room failed; `text` is the message, also returned by `take_start_result`.
pub const FT_TIKTOK_EVENT_LIVE_START_FAILED: u32 = 4;
/// A superseded/cancelled start finished; no credentials will be published.
pub const FT_TIKTOK_EVENT_START_CANCELLED: u32 = 5;
/// The room ended. `text` is null on success, the error otherwise.
pub const FT_TIKTOK_EVENT_LIVE_ENDED: u32 = 6;
/// A room left open by a previous run was cleaned up (`FT_TIKTOK_EVENT_FLAG_ENDED_ORPHAN`).
pub const FT_TIKTOK_EVENT_RECOVERED: u32 = 7;
/// One room-feed event; `room_kind` says which and the `user_*`/`gift_*`/`count` fields carry
/// its payload.
pub const FT_TIKTOK_EVENT_ROOM: u32 = 8;

// ---------------------------------------------------------------------------------------------
// Event flags.
// ---------------------------------------------------------------------------------------------

/// A gift combo finished; its count and diamonds are final (`FT_TIKTOK_EVENT_ROOM` + GIFT).
pub const FT_TIKTOK_EVENT_FLAG_STREAK_DONE: u32 = 1;
/// `FT_TIKTOK_EVENT_RECOVERED`: an orphaned room was actually ended.
pub const FT_TIKTOK_EVENT_FLAG_ENDED_ORPHAN: u32 = 2;

// ---------------------------------------------------------------------------------------------
// Account state (`FtTikTokSnapshot.account_state`).
// ---------------------------------------------------------------------------------------------

/// No stored token, or the person signed out.
pub const FT_TIKTOK_ACCOUNT_SIGNED_OUT: u32 = 0;
/// The browser sign-in is open; `login_url` is set once known.
pub const FT_TIKTOK_ACCOUNT_SIGNING_IN: u32 = 1;
/// A token exists and the account is being checked.
pub const FT_TIKTOK_ACCOUNT_CHECKING: u32 = 2;
/// Signed in; `username` is set. Check `FT_TIKTOK_FLAG_CAN_BE_LIVE`.
pub const FT_TIKTOK_ACCOUNT_READY: u32 = 3;
/// The check failed; `account_error` says why.
pub const FT_TIKTOK_ACCOUNT_FAILED: u32 = 4;
/// The stored token was rejected; ask the person to sign in again (`account_error` has the
/// human-readable reason).
pub const FT_TIKTOK_ACCOUNT_EXPIRED: u32 = 5;

// ---------------------------------------------------------------------------------------------
// Room lifecycle (`FtTikTokSnapshot.live_status`).
// ---------------------------------------------------------------------------------------------

/// No room.
pub const FT_TIKTOK_LIVE_IDLE: u32 = 0;
/// `go_live` is in flight.
pub const FT_TIKTOK_LIVE_STARTING: u32 = 1;
/// The room exists.
pub const FT_TIKTOK_LIVE_LIVE: u32 = 2;
/// The room is being ended.
pub const FT_TIKTOK_LIVE_ENDING: u32 = 3;
/// The last room operation failed; `live_error` says why.
pub const FT_TIKTOK_LIVE_ERROR: u32 = 4;

// ---------------------------------------------------------------------------------------------
// Chat/room-feed state (`FtTikTokSnapshot.chat_status`).
// ---------------------------------------------------------------------------------------------

/// Not watching a room.
pub const FT_TIKTOK_CHAT_OFF: u32 = 0;
/// Watching, but the account is not live yet; the client retries.
pub const FT_TIKTOK_CHAT_WAITING: u32 = 1;
/// Connecting to the room feed.
pub const FT_TIKTOK_CHAT_CONNECTING: u32 = 2;
/// Connected; `live_elapsed_ms` counts since the join.
pub const FT_TIKTOK_CHAT_LIVE: u32 = 3;
/// The connection dropped; `chat_attempt` and `chat_delay_secs` describe the retry.
pub const FT_TIKTOK_CHAT_RECONNECTING: u32 = 4;
/// The feed stopped with an error; `chat_problem` says why.
pub const FT_TIKTOK_CHAT_PROBLEM: u32 = 5;

// ---------------------------------------------------------------------------------------------
// Snapshot flags (`FtTikTokSnapshot.flags`).
// ---------------------------------------------------------------------------------------------

/// "Use TikTok for the next stream" is on.
pub const FT_TIKTOK_FLAG_ENABLED: u32 = 1;
/// The room is marked mature.
pub const FT_TIKTOK_FLAG_MATURE: u32 = 2;
/// `go_live` is in flight (same as `live_status == FT_TIKTOK_LIVE_STARTING`).
pub const FT_TIKTOK_FLAG_START_PENDING: u32 = 4;
/// The signed-in account may create a LIVE room.
pub const FT_TIKTOK_FLAG_CAN_BE_LIVE: u32 = 8;

// ---------------------------------------------------------------------------------------------
// Start-result status.
// ---------------------------------------------------------------------------------------------

/// Credentials were created; `server` and `key` are set.
pub const FT_TIKTOK_START_OK: u32 = 1;
/// The start failed; `error` is set.
pub const FT_TIKTOK_START_FAILED: u32 = 2;

// ---------------------------------------------------------------------------------------------
// Room-feed kinds (`FtTikTokEvent.room_kind`).
// ---------------------------------------------------------------------------------------------

/// Joined the room; `detail` is the room id.
pub const FT_TIKTOK_ROOM_CONNECTED: u32 = 1;
/// The account is not live yet; checking again shortly.
pub const FT_TIKTOK_ROOM_WAITING: u32 = 2;
/// The connection dropped. `count` is the attempt, `total` the delay in seconds.
pub const FT_TIKTOK_ROOM_RECONNECTING: u32 = 3;
/// TikTok refused the connection; `text` says why.
pub const FT_TIKTOK_ROOM_BLOCKED: u32 = 4;
/// This attempt ended with an error; `text` says why.
pub const FT_TIKTOK_ROOM_ERROR: u32 = 5;
/// A chat message: `user_*` and `text`.
pub const FT_TIKTOK_ROOM_CHAT: u32 = 6;
/// A gift: `user_*`, `gift_*`, `count`, `group_id` and `FT_TIKTOK_EVENT_FLAG_STREAK_DONE`.
pub const FT_TIKTOK_ROOM_GIFT: u32 = 7;
/// Likes: `user_*`, `count` (this tap batch) and `total` (the room total, 0 if not sent).
pub const FT_TIKTOK_ROOM_LIKE: u32 = 8;
/// A viewer joined: `user_*`.
pub const FT_TIKTOK_ROOM_JOIN: u32 = 9;
/// A viewer followed: `user_*`.
pub const FT_TIKTOK_ROOM_FOLLOW: u32 = 10;
/// A viewer shared the room: `user_*`.
pub const FT_TIKTOK_ROOM_SHARE: u32 = 11;
/// Viewer counts: `count` is the current count, `total` the cumulative total.
pub const FT_TIKTOK_ROOM_VIEWERS: u32 = 12;
/// TikTok ended the LIVE.
pub const FT_TIKTOK_ROOM_LIVE_ENDED: u32 = 13;

/// Notification hook invoked after an event is queued; null clears the hook. Called from a
/// background thread; it must only signal/wake the GUI (for Qt: emit a queued signal). `user_data`
/// is the pointer passed to [`crate::ft_tiktok_set_notify`] and stays owned by the caller.
pub type FtTikTokNotifyFn = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

/// One category result. Both strings are UTF-8, Rust-owned.
#[repr(C)]
pub struct FtTikTokCategory {
    /// Display name, e.g. `"Software"` or `"Other"`.
    pub name: *mut c_char,
    /// Streamlabs/TikTok category id; empty for "Other".
    pub id: *mut c_char,
}

/// Live numbers folded from the room feed.
#[repr(C)]
pub struct FtTikTokChatStats {
    /// Viewers right now.
    pub viewers: u64,
    /// Highest viewer count seen.
    pub peak: u64,
    /// Likes (the room total when TikTok sends it).
    pub likes: u64,
    /// Diamonds received from completed gift streaks.
    pub diamonds: u64,
    /// Follows.
    pub follows: u32,
    /// Shares.
    pub shares: u32,
    /// Gifts sent (completed streaks).
    pub gifts: u32,
    /// Reserved; always 0.
    pub _reserved: u32,
}

/// The full state behind `FT_TIKTOK_EVENT_STATE` and [`crate::ft_tiktok_snapshot`].
///
/// All string members are Rust-owned; [`crate::ft_tiktok_snapshot_free`] releases them and the
/// `categories` array.
#[repr(C)]
pub struct FtTikTokSnapshot {
    /// `sizeof(FtTikTokSnapshot)`.
    pub struct_size: u32,
    /// One of `FT_TIKTOK_ACCOUNT_*`.
    pub account_state: u32,
    /// One of `FT_TIKTOK_LIVE_*`.
    pub live_status: u32,
    /// One of `FT_TIKTOK_CHAT_*`.
    pub chat_status: u32,
    /// `FT_TIKTOK_FLAG_*` bits.
    pub flags: u32,
    /// `FT_TIKTOK_CHAT_RECONNECTING`: the retry attempt.
    pub chat_attempt: u32,
    /// Events dropped because the consumer was not polling fast enough.
    pub dropped_events: u64,
    /// `FT_TIKTOK_CHAT_RECONNECTING`: the retry delay in seconds.
    pub chat_delay_secs: u64,
    /// Milliseconds since the room feed joined, 0 when not connected.
    pub live_elapsed_ms: u64,
    /// Folded room-feed numbers.
    pub chat: FtTikTokChatStats,
    /// Room title.
    pub title: *mut c_char,
    /// Picked category's display name.
    pub category_name: *mut c_char,
    /// Picked category's id; empty means "Other".
    pub category_id: *mut c_char,
    /// Signed-in TikTok @handle (without `@`), when known.
    pub username: *mut c_char,
    /// `FT_TIKTOK_ACCOUNT_FAILED` / `_EXPIRED` message.
    pub account_error: *mut c_char,
    /// `FT_TIKTOK_LIVE_ERROR` message.
    pub live_error: *mut c_char,
    /// `FT_TIKTOK_CHAT_PROBLEM` message.
    pub chat_problem: *mut c_char,
    /// Account whose room feed is watched, when chat is on.
    pub watching: *mut c_char,
    /// Streamlabs sign-in URL while `account_state == FT_TIKTOK_ACCOUNT_SIGNING_IN`.
    pub login_url: *mut c_char,
    /// Latest category search results (also carried by `FT_TIKTOK_EVENT_CATEGORIES`).
    pub categories: *mut FtTikTokCategory,
    /// Number of entries in `categories`.
    pub category_count: u32,
    /// Reserved; always 0.
    pub _reserved: u32,
}

/// One queued service event, flattened.
///
/// `state` is filled only for `FT_TIKTOK_EVENT_STATE`; every other kind uses the event-specific
/// fields documented on the `FT_TIKTOK_EVENT_*` constants. [`crate::ft_tiktok_event_free`]
/// releases every owned member (including the nested snapshot and categories).
#[repr(C)]
pub struct FtTikTokEvent {
    /// `sizeof(FtTikTokEvent)`.
    pub struct_size: u32,
    /// One of `FT_TIKTOK_EVENT_*`.
    pub kind: u32,
    /// One of `FT_TIKTOK_ROOM_*` when `kind == FT_TIKTOK_EVENT_ROOM`, otherwise 0.
    pub room_kind: u32,
    /// `FT_TIKTOK_EVENT_FLAG_*` bits.
    pub flags: u32,
    /// Full state; valid for `FT_TIKTOK_EVENT_STATE` only.
    pub state: FtTikTokSnapshot,
    /// Primary text (login URL, category query, error message, chat text, block reason).
    pub text: *mut c_char,
    /// Secondary text (room id for connected/started, category-search error).
    pub detail: *mut c_char,
    /// Room-feed viewer @handle (without `@`).
    pub user_handle: *mut c_char,
    /// Room-feed viewer nickname.
    pub user_nickname: *mut c_char,
    /// Gift name.
    pub gift_name: *mut c_char,
    /// Gift picture URL, when TikTok sent one.
    pub gift_image_url: *mut c_char,
    /// Gift count / like count / current viewers / reconnect attempt.
    pub count: u64,
    /// Like room total / viewer total / reconnect delay in seconds.
    pub total: u64,
    /// Gift combo group id.
    pub group_id: u64,
    /// Gift id.
    pub gift_id: u32,
    /// Diamonds per gift.
    pub gift_diamonds: u32,
    /// Category results for `FT_TIKTOK_EVENT_CATEGORIES`.
    pub categories: *mut FtTikTokCategory,
    /// Number of entries in `categories`.
    pub category_count: u32,
    /// Reserved; always 0.
    pub _reserved: u32,
}

/// The one-shot outcome of `ft_tiktok_go_live`, from [`crate::ft_tiktok_take_start_result`].
///
/// `key` is a **secret**: copy it straight into the encoder, then call
/// [`crate::ft_tiktok_start_result_free`] (or `ft_tiktok_string_free`) immediately. Never log it,
/// show it, or keep it in a UI model.
#[repr(C)]
pub struct FtTikTokStartResult {
    /// `sizeof(FtTikTokStartResult)`.
    pub struct_size: u32,
    /// `FT_TIKTOK_START_OK` or `FT_TIKTOK_START_FAILED`.
    pub status: u32,
    /// Reserved; always 0.
    pub _reserved: u32,
    /// RTMP ingest URL (not secret).
    pub server: *mut c_char,
    /// RTMP stream key (**secret**).
    pub key: *mut c_char,
    /// Failure message when `status == FT_TIKTOK_START_FAILED`.
    pub error: *mut c_char,
}

/// An owned byte buffer. Reserved for future binary payloads (for example decoded gift art);
/// release it with [`crate::ft_tiktok_bytes_free`]. No current call returns one.
#[repr(C)]
pub struct FtTikTokBytes {
    /// `sizeof(FtTikTokBytes)`.
    pub struct_size: u32,
    /// Reserved; always 0.
    pub _reserved: u32,
    /// Number of bytes in `data`.
    pub len: usize,
    /// Rust-owned bytes; the caller must not free this with `free()`.
    pub data: *mut u8,
}

/// True when the caller's `struct_size` can be written by this header's layout.
pub(crate) fn caller_size_ok(size: u32, expected: usize) -> bool {
    size == 0 || size as usize >= expected
}
