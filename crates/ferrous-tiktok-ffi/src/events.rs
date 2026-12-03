//! Event polling, snapshot publication and the one-shot start result.
//!
//! The service keeps its own bounded (1024) queue. [`ft_tiktok_poll_events`] drains up to the
//! caller's capacity and converts each event into a flat [`FtTikTokEvent`]; anything that does
//! not fit stays queued for the next call. If the consumer stalls, the service drops *new*
//! events and counts them in `FtTikTokSnapshot.dropped_events` — the queue never grows without
//! bound.

use std::mem::size_of;
use std::ptr;

use ferrous_tiktok::live::{Event as RoomEvent, Viewer};
use ferrous_tiktok::{
    AccountState, Category, ChatStatus, LiveStatus, ServiceEvent, ServiceSnapshot, REAUTH,
};

use crate::dto::*;
use crate::error::{guard, guard_void, set_last_error, FtCode, FT_E_INVALID, FT_OK};
use crate::handle::FtTikTok;
use crate::strings::{free_rust_string, optional_c_string, owned_c_string};

/// Matches `ferrous_tiktok`'s queue capacity; nothing beyond it can be pending.
const MAX_EVENTS: usize = 1024;

// ---------------------------------------------------------------------------------------------
// Constructors and free helpers
// ---------------------------------------------------------------------------------------------

impl FtTikTokChatStats {
    fn empty() -> Self {
        Self {
            viewers: 0,
            peak: 0,
            likes: 0,
            diamonds: 0,
            follows: 0,
            shares: 0,
            gifts: 0,
            _reserved: 0,
        }
    }
}

impl FtTikTokSnapshot {
    fn empty() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            account_state: FT_TIKTOK_ACCOUNT_SIGNED_OUT,
            live_status: FT_TIKTOK_LIVE_IDLE,
            chat_status: FT_TIKTOK_CHAT_OFF,
            flags: 0,
            chat_attempt: 0,
            dropped_events: 0,
            chat_delay_secs: 0,
            live_elapsed_ms: 0,
            chat: FtTikTokChatStats::empty(),
            title: ptr::null_mut(),
            category_name: ptr::null_mut(),
            category_id: ptr::null_mut(),
            username: ptr::null_mut(),
            account_error: ptr::null_mut(),
            live_error: ptr::null_mut(),
            chat_problem: ptr::null_mut(),
            watching: ptr::null_mut(),
            login_url: ptr::null_mut(),
            categories: ptr::null_mut(),
            category_count: 0,
            _reserved: 0,
        }
    }
}

impl FtTikTokEvent {
    fn empty() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            kind: FT_TIKTOK_EVENT_STATE,
            room_kind: 0,
            flags: 0,
            state: FtTikTokSnapshot::empty(),
            text: ptr::null_mut(),
            detail: ptr::null_mut(),
            user_handle: ptr::null_mut(),
            user_nickname: ptr::null_mut(),
            gift_name: ptr::null_mut(),
            gift_image_url: ptr::null_mut(),
            count: 0,
            total: 0,
            group_id: 0,
            gift_id: 0,
            gift_diamonds: 0,
            categories: ptr::null_mut(),
            category_count: 0,
            _reserved: 0,
        }
    }
}

impl FtTikTokStartResult {
    fn empty() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            status: FT_TIKTOK_START_FAILED,
            _reserved: 0,
            server: ptr::null_mut(),
            key: ptr::null_mut(),
            error: ptr::null_mut(),
        }
    }
}

/// Copies `categories` into a Rust-owned array. Empty input yields null/0.
fn leak_categories(categories: &[Category]) -> (*mut FtTikTokCategory, u32) {
    if categories.is_empty() {
        return (ptr::null_mut(), 0);
    }
    let items: Vec<FtTikTokCategory> = categories
        .iter()
        .map(|category| FtTikTokCategory {
            name: owned_c_string(&category.full_name),
            id: owned_c_string(&category.game_mask_id),
        })
        .collect();
    let len = items.len() as u32;
    let boxed = items.into_boxed_slice();
    (Box::into_raw(boxed) as *mut FtTikTokCategory, len)
}

/// # Safety
/// `ptr`/`len` must come from [`leak_categories`] and be freed once.
unsafe fn free_categories(ptr: *mut FtTikTokCategory, len: u32) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: reconstructs the `Box<[FtTikTokCategory]>` produced by `leak_categories`.
    let slice = ptr::slice_from_raw_parts_mut(ptr, len as usize);
    let boxed: Box<[FtTikTokCategory]> = unsafe { Box::from_raw(slice) };
    for category in boxed.iter() {
        // SAFETY: both strings came from `owned_c_string` and are freed once.
        unsafe {
            free_rust_string(category.name);
            free_rust_string(category.id);
        }
    }
    drop(boxed);
}

fn snapshot_to_dto(snapshot: &ServiceSnapshot) -> FtTikTokSnapshot {
    let (account_state, username, account_error, login_url, can_be_live) = match &snapshot.account {
        AccountState::SignedOut => (FT_TIKTOK_ACCOUNT_SIGNED_OUT, None, None, None, false),
        AccountState::SigningIn { url } => {
            (FT_TIKTOK_ACCOUNT_SIGNING_IN, None, None, url.clone(), false)
        }
        AccountState::Checking => (FT_TIKTOK_ACCOUNT_CHECKING, None, None, None, false),
        AccountState::Ready(info) => (
            FT_TIKTOK_ACCOUNT_READY,
            snapshot.account.username(),
            None,
            None,
            info.can_be_live,
        ),
        AccountState::Failed(message) => (
            FT_TIKTOK_ACCOUNT_FAILED,
            None,
            Some(message.clone()),
            None,
            false,
        ),
        AccountState::Expired => (
            FT_TIKTOK_ACCOUNT_EXPIRED,
            None,
            Some(REAUTH.to_owned()),
            None,
            false,
        ),
    };

    let (live_status, live_error) = match &snapshot.status {
        LiveStatus::Idle => (FT_TIKTOK_LIVE_IDLE, None),
        LiveStatus::Starting => (FT_TIKTOK_LIVE_STARTING, None),
        LiveStatus::Live => (FT_TIKTOK_LIVE_LIVE, None),
        LiveStatus::Ending => (FT_TIKTOK_LIVE_ENDING, None),
        LiveStatus::Error(message) => (FT_TIKTOK_LIVE_ERROR, Some(message.clone())),
    };

    let (chat_status, chat_problem, chat_attempt, chat_delay_secs) = match &snapshot.chat.status {
        ChatStatus::Off => (FT_TIKTOK_CHAT_OFF, None, 0, 0),
        ChatStatus::Waiting => (FT_TIKTOK_CHAT_WAITING, None, 0, 0),
        ChatStatus::Connecting => (FT_TIKTOK_CHAT_CONNECTING, None, 0, 0),
        ChatStatus::Live => (FT_TIKTOK_CHAT_LIVE, None, 0, 0),
        ChatStatus::Reconnecting {
            attempt,
            delay_secs,
        } => (FT_TIKTOK_CHAT_RECONNECTING, None, *attempt, *delay_secs),
        ChatStatus::Problem(message) => (FT_TIKTOK_CHAT_PROBLEM, Some(message.clone()), 0, 0),
    };

    let mut flags = 0;
    if snapshot.settings.enabled {
        flags |= FT_TIKTOK_FLAG_ENABLED;
    }
    if snapshot.settings.mature {
        flags |= FT_TIKTOK_FLAG_MATURE;
    }
    if snapshot.start_pending {
        flags |= FT_TIKTOK_FLAG_START_PENDING;
    }
    if can_be_live {
        flags |= FT_TIKTOK_FLAG_CAN_BE_LIVE;
    }

    let (categories, category_count) = leak_categories(&snapshot.categories);
    let stats = &snapshot.chat.stats;

    FtTikTokSnapshot {
        struct_size: size_of::<FtTikTokSnapshot>() as u32,
        account_state,
        live_status,
        chat_status,
        flags,
        chat_attempt,
        dropped_events: snapshot.dropped_events,
        chat_delay_secs,
        live_elapsed_ms: snapshot
            .chat
            .live_since
            .map(|since| since.elapsed().as_millis() as u64)
            .unwrap_or(0),
        chat: FtTikTokChatStats {
            viewers: stats.viewers,
            peak: stats.peak,
            likes: stats.likes,
            diamonds: stats.diamonds,
            follows: stats.follows,
            shares: stats.shares,
            gifts: stats.gifts,
            _reserved: 0,
        },
        title: owned_c_string(&snapshot.settings.title),
        category_name: owned_c_string(&snapshot.settings.category_name),
        category_id: owned_c_string(&snapshot.settings.category_id),
        username: optional_c_string(username.as_deref()),
        account_error: optional_c_string(account_error.as_deref()),
        live_error: optional_c_string(live_error.as_deref()),
        chat_problem: optional_c_string(chat_problem.as_deref()),
        watching: optional_c_string(
            Some(snapshot.chat.watching.as_str()).filter(|s| !s.is_empty()),
        ),
        login_url: optional_c_string(login_url.as_deref()),
        categories,
        category_count,
        _reserved: 0,
    }
}

fn set_viewer(event: &mut FtTikTokEvent, viewer: &Viewer) {
    event.user_handle = owned_c_string(&viewer.handle);
    event.user_nickname = owned_c_string(&viewer.nickname);
}

fn apply_room_event(event: &mut FtTikTokEvent, room: &RoomEvent) {
    event.kind = FT_TIKTOK_EVENT_ROOM;
    match room {
        RoomEvent::Connected { room_id } => {
            event.room_kind = FT_TIKTOK_ROOM_CONNECTED;
            event.detail = owned_c_string(room_id);
        }
        RoomEvent::Waiting => event.room_kind = FT_TIKTOK_ROOM_WAITING,
        RoomEvent::Reconnecting {
            attempt,
            delay_secs,
        } => {
            event.room_kind = FT_TIKTOK_ROOM_RECONNECTING;
            event.count = u64::from(*attempt);
            event.total = *delay_secs;
        }
        RoomEvent::Blocked(reason) => {
            event.room_kind = FT_TIKTOK_ROOM_BLOCKED;
            event.text = owned_c_string(reason);
        }
        RoomEvent::Error(reason) => {
            event.room_kind = FT_TIKTOK_ROOM_ERROR;
            event.text = owned_c_string(reason);
        }
        RoomEvent::Chat { viewer, text } => {
            event.room_kind = FT_TIKTOK_ROOM_CHAT;
            set_viewer(event, viewer);
            event.text = owned_c_string(text);
        }
        RoomEvent::Gift {
            viewer,
            gift,
            count,
            streak_done,
            group_id,
        } => {
            event.room_kind = FT_TIKTOK_ROOM_GIFT;
            set_viewer(event, viewer);
            event.gift_name = owned_c_string(&gift.name);
            event.gift_image_url =
                optional_c_string(Some(gift.image_url.as_str()).filter(|u| !u.is_empty()));
            event.gift_id = gift.id.max(0) as u32;
            event.gift_diamonds = gift.diamonds;
            event.count = u64::from(*count);
            event.group_id = *group_id;
            if *streak_done {
                event.flags |= FT_TIKTOK_EVENT_FLAG_STREAK_DONE;
            }
        }
        RoomEvent::Like {
            viewer,
            count,
            room_total,
        } => {
            event.room_kind = FT_TIKTOK_ROOM_LIKE;
            set_viewer(event, viewer);
            event.count = u64::from(*count);
            event.total = *room_total;
        }
        RoomEvent::Join { viewer } => {
            event.room_kind = FT_TIKTOK_ROOM_JOIN;
            set_viewer(event, viewer);
        }
        RoomEvent::Follow { viewer } => {
            event.room_kind = FT_TIKTOK_ROOM_FOLLOW;
            set_viewer(event, viewer);
        }
        RoomEvent::Share { viewer } => {
            event.room_kind = FT_TIKTOK_ROOM_SHARE;
            set_viewer(event, viewer);
        }
        RoomEvent::Viewers { now, total } => {
            event.room_kind = FT_TIKTOK_ROOM_VIEWERS;
            event.count = *now;
            event.total = *total;
        }
        RoomEvent::LiveEnded => event.room_kind = FT_TIKTOK_ROOM_LIVE_ENDED,
    }
}

fn service_event_to_dto(event: ServiceEvent) -> FtTikTokEvent {
    let mut dto = FtTikTokEvent::empty();
    match event {
        ServiceEvent::State(snapshot) => {
            dto.kind = FT_TIKTOK_EVENT_STATE;
            dto.state = snapshot_to_dto(&snapshot);
        }
        ServiceEvent::LoginUrl(url) => {
            dto.kind = FT_TIKTOK_EVENT_LOGIN_URL;
            dto.text = owned_c_string(&url);
        }
        ServiceEvent::Categories { query, result } => {
            dto.kind = FT_TIKTOK_EVENT_CATEGORIES;
            dto.text = owned_c_string(&query);
            match result {
                Ok(categories) => {
                    let (items, count) = leak_categories(&categories);
                    dto.categories = items;
                    dto.category_count = count;
                }
                Err(error) => dto.detail = owned_c_string(&error),
            }
        }
        ServiceEvent::LiveStarted(started) => {
            dto.kind = FT_TIKTOK_EVENT_LIVE_STARTED;
            dto.detail = owned_c_string(&started.room_id);
        }
        ServiceEvent::LiveStartFailed { error } => {
            dto.kind = FT_TIKTOK_EVENT_LIVE_START_FAILED;
            dto.text = owned_c_string(&error);
        }
        ServiceEvent::StartCancelled => dto.kind = FT_TIKTOK_EVENT_START_CANCELLED,
        ServiceEvent::LiveEnded { error } => {
            dto.kind = FT_TIKTOK_EVENT_LIVE_ENDED;
            dto.text = optional_c_string(error.as_deref());
        }
        ServiceEvent::Recovered { ended_orphan } => {
            dto.kind = FT_TIKTOK_EVENT_RECOVERED;
            if ended_orphan {
                dto.flags |= FT_TIKTOK_EVENT_FLAG_ENDED_ORPHAN;
            }
        }
        ServiceEvent::Room(room) => apply_room_event(&mut dto, &room),
    }
    dto
}

/// # Safety
/// `snapshot` must be a value written by this ABI whose members have not been freed.
unsafe fn free_snapshot(snapshot: &mut FtTikTokSnapshot) {
    // SAFETY: every pointer is Rust-owned and freed exactly once here.
    unsafe {
        free_rust_string(snapshot.title);
        free_rust_string(snapshot.category_name);
        free_rust_string(snapshot.category_id);
        free_rust_string(snapshot.username);
        free_rust_string(snapshot.account_error);
        free_rust_string(snapshot.live_error);
        free_rust_string(snapshot.chat_problem);
        free_rust_string(snapshot.watching);
        free_rust_string(snapshot.login_url);
        free_categories(snapshot.categories, snapshot.category_count);
    }
    *snapshot = FtTikTokSnapshot::empty();
}

/// # Safety
/// `event` must be a value written by this ABI whose members have not been freed.
unsafe fn free_event(event: &mut FtTikTokEvent) {
    // SAFETY: the nested snapshot and all pointers are Rust-owned and freed once.
    unsafe {
        free_snapshot(&mut event.state);
        free_rust_string(event.text);
        free_rust_string(event.detail);
        free_rust_string(event.user_handle);
        free_rust_string(event.user_nickname);
        free_rust_string(event.gift_name);
        free_rust_string(event.gift_image_url);
        free_categories(event.categories, event.category_count);
    }
    *event = FtTikTokEvent::empty();
}

// ---------------------------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------------------------

/// Drains up to `max` queued events into `events`, and returns how many were written.
///
/// Each element of the caller's array must be initialised (for example `memset` to zero);
/// `struct_size` may be 0 or `sizeof(FtTikTokEvent)`. On return each written element carries
/// `struct_size == sizeof(FtTikTokEvent)` and must be released with
/// [`ft_tiktok_event_free`] before it is reused or overwritten.
///
/// Returns a non-negative count, or a negative `FT_E_*` code (nothing written on validation
/// errors). The call never blocks and is meant for a GUI timer.
///
/// # Safety
/// `handle` must be a live handle; `events` must be null or point to `max` writable, initialised
/// `FtTikTokEvent` values.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_poll_events(
    handle: *mut FtTikTok,
    events: *mut FtTikTokEvent,
    max: u32,
) -> i32 {
    guard(|| {
        // SAFETY: the caller promises a live handle or null.
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            set_last_error("null TikTok handle");
            return FT_E_INVALID;
        };
        if max == 0 {
            return 0;
        }
        if events.is_null() {
            set_last_error("null event array");
            return FT_E_INVALID;
        }
        let want = (max as usize).min(MAX_EVENTS);
        for index in 0..want {
            // SAFETY: the caller promises `max` initialised elements.
            let size = unsafe { (*events.add(index)).struct_size };
            if !caller_size_ok(size, size_of::<FtTikTokEvent>()) {
                set_last_error("FtTikTokEvent.struct_size is smaller than this header's layout");
                return FT_E_INVALID;
            }
        }

        let queued = handle.service().poll_events(want);
        let count = queued.len();
        for (index, service_event) in queued.into_iter().enumerate() {
            let dto = service_event_to_dto(service_event);
            // SAFETY: `index < count <= want <= max`, and the element is initialised.
            unsafe { ptr::write(events.add(index), dto) };
        }
        count as i32
    })
}

/// Writes the current state into `out`. `out.struct_size` may be 0 or `sizeof(FtTikTokSnapshot)`.
///
/// The written snapshot is flushed with [`ft_tiktok_snapshot_free`]. Calling this while an event
/// array still holds an unconsumed `FT_TIKTOK_EVENT_STATE` is fine, but free the old value first
/// if you reuse the same storage.
///
/// # Safety
/// `handle` must be a live handle; `out` must be null or a writable, initialised snapshot.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_snapshot(
    handle: *mut FtTikTok,
    out: *mut FtTikTokSnapshot,
) -> FtCode {
    guard(|| {
        // SAFETY: the caller promises a live handle or null.
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            set_last_error("null TikTok handle");
            return FT_E_INVALID;
        };
        if out.is_null() {
            set_last_error("null snapshot output");
            return FT_E_INVALID;
        }
        // SAFETY: the caller promises writable, initialised storage.
        let size = unsafe { (*out).struct_size };
        if !caller_size_ok(size, size_of::<FtTikTokSnapshot>()) {
            set_last_error("FtTikTokSnapshot.struct_size is smaller than this header's layout");
            return FT_E_INVALID;
        }
        let dto = snapshot_to_dto(&handle.service().snapshot());
        // SAFETY: non-null and writable; `struct_size` was validated.
        unsafe { ptr::write(out, dto) };
        FT_OK
    })
}

/// Frees the Rust-owned members of a snapshot written by [`ft_tiktok_snapshot`] or read from an
/// event, and resets it to the empty state. Null is a no-op.
///
/// # Safety
/// `snapshot` must be null or a value whose members have not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_snapshot_free(snapshot: *mut FtTikTokSnapshot) {
    guard_void(|| {
        if snapshot.is_null() {
            return;
        }
        // SAFETY: non-null and valid per the caller's contract.
        unsafe { free_snapshot(&mut *snapshot) };
    })
}

/// Frees every Rust-owned member of an event (including its nested snapshot and categories) and
/// resets it to the empty state. Null is a no-op. Safe to call on an already-freed event.
///
/// # Safety
/// `event` must be null or a value written by this ABI whose members have not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_event_free(event: *mut FtTikTokEvent) {
    guard_void(|| {
        if event.is_null() {
            return;
        }
        // SAFETY: non-null and valid per the caller's contract.
        unsafe { free_event(&mut *event) };
    });
}

/// Takes the one-shot result of the last [`crate::ft_tiktok_go_live`].
///
/// Returns `1` when a result was written, `0` when none is ready (still starting, or already
/// taken), or a negative `FT_E_*` code. On `1`, release the result with
/// [`ft_tiktok_start_result_free`] immediately after copying `server`/`key` into the encoder.
/// `key` is a secret: never log, show or store it.
///
/// # Safety
/// `handle` must be a live handle; `out` must be null or writable, initialised storage.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_take_start_result(
    handle: *mut FtTikTok,
    out: *mut FtTikTokStartResult,
) -> i32 {
    guard(|| {
        // SAFETY: the caller promises a live handle or null.
        let Some(handle) = (unsafe { handle.as_ref() }) else {
            set_last_error("null TikTok handle");
            return FT_E_INVALID;
        };
        if out.is_null() {
            set_last_error("null start-result output");
            return FT_E_INVALID;
        }
        // SAFETY: the caller promises writable, initialised storage.
        let size = unsafe { (*out).struct_size };
        if !caller_size_ok(size, size_of::<FtTikTokStartResult>()) {
            set_last_error("FtTikTokStartResult.struct_size is smaller than this header's layout");
            return FT_E_INVALID;
        }
        match handle.service().take_start_result() {
            None => 0,
            Some(Ok(credentials)) => {
                let dto = FtTikTokStartResult {
                    status: FT_TIKTOK_START_OK,
                    server: owned_c_string(&credentials.server),
                    key: owned_c_string(&credentials.key),
                    ..FtTikTokStartResult::empty()
                };
                // SAFETY: non-null and writable; `struct_size` was validated.
                unsafe { ptr::write(out, dto) };
                1
            }
            Some(Err(error)) => {
                let dto = FtTikTokStartResult {
                    status: FT_TIKTOK_START_FAILED,
                    error: owned_c_string(&error.to_string()),
                    ..FtTikTokStartResult::empty()
                };
                // SAFETY: non-null and writable; `struct_size` was validated.
                unsafe { ptr::write(out, dto) };
                1
            }
        }
    })
}

/// Frees the Rust-owned members of a start result and wipes the stream key. Null is a no-op.
///
/// # Safety
/// `result` must be null or a value written by [`ft_tiktok_take_start_result`] whose members
/// have not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ft_tiktok_start_result_free(result: *mut FtTikTokStartResult) {
    guard_void(|| {
        if result.is_null() {
            return;
        }
        // SAFETY: non-null and valid per the caller's contract.
        let result = unsafe { &mut *result };
        // SAFETY: all three strings are Rust-owned and freed once; `key` is zeroed first.
        unsafe {
            free_rust_string(result.server);
            free_rust_string(result.key);
            free_rust_string(result.error);
        }
        *result = FtTikTokStartResult::empty();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_tiktok::api::{AccountInfo, User};
    use ferrous_tiktok::{ChatSnapshot, ChatStats, DockSettings};
    use std::time::Instant;

    fn snapshot() -> ServiceSnapshot {
        ServiceSnapshot {
            account: AccountState::Ready(AccountInfo {
                user: Some(User {
                    username: Some("kel".into()),
                }),
                application_status: None,
                can_be_live: true,
            }),
            status: LiveStatus::Live,
            settings: DockSettings {
                enabled: true,
                title: "Build night".into(),
                category_name: "Software".into(),
                category_id: "42".into(),
                mature: true,
            },
            start_pending: false,
            categories: vec![Category {
                full_name: "Other".into(),
                game_mask_id: String::new(),
            }],
            dropped_events: 7,
            chat: ChatSnapshot {
                status: ChatStatus::Live,
                watching: "kel".into(),
                stats: ChatStats {
                    viewers: 12,
                    peak: 20,
                    likes: 9,
                    follows: 1,
                    shares: 2,
                    diamonds: 30,
                    gifts: 3,
                },
                live_since: Some(Instant::now()),
            },
        }
    }

    #[test]
    fn snapshot_maps_states_and_owns_its_strings() {
        let mut dto = snapshot_to_dto(&snapshot());
        assert_eq!(dto.account_state, FT_TIKTOK_ACCOUNT_READY);
        assert_eq!(dto.live_status, FT_TIKTOK_LIVE_LIVE);
        assert_eq!(dto.chat_status, FT_TIKTOK_CHAT_LIVE);
        assert_eq!(dto.dropped_events, 7);
        assert_eq!(dto.chat.viewers, 12);
        assert_ne!(dto.flags & FT_TIKTOK_FLAG_ENABLED, 0);
        assert_ne!(dto.flags & FT_TIKTOK_FLAG_CAN_BE_LIVE, 0);
        assert_eq!(dto.category_count, 1);
        assert_eq!(
            unsafe { std::ffi::CStr::from_ptr(dto.title) }
                .to_str()
                .unwrap(),
            "Build night"
        );
        unsafe { free_snapshot(&mut dto) };
        assert!(dto.title.is_null());
        assert_eq!(dto.category_count, 0);
    }

    #[test]
    fn room_gift_maps_every_field() {
        let mut dto = FtTikTokEvent::empty();
        apply_room_event(
            &mut dto,
            &RoomEvent::Gift {
                viewer: Viewer {
                    id: 1,
                    handle: "fan".into(),
                    nickname: "Fan".into(),
                    ..Default::default()
                },
                gift: ferrous_tiktok::live::GiftInfo {
                    id: 5,
                    name: "Rose".into(),
                    image_url: "https://example/rose.png".into(),
                    diamonds: 2,
                },
                count: 3,
                streak_done: true,
                group_id: 9,
            },
        );
        assert_eq!(dto.kind, FT_TIKTOK_EVENT_ROOM);
        assert_eq!(dto.room_kind, FT_TIKTOK_ROOM_GIFT);
        assert_eq!(dto.gift_id, 5);
        assert_eq!(dto.gift_diamonds, 2);
        assert_eq!(dto.count, 3);
        assert_eq!(dto.group_id, 9);
        assert_ne!(dto.flags & FT_TIKTOK_EVENT_FLAG_STREAK_DONE, 0);
        unsafe { free_event(&mut dto) };
    }
}
