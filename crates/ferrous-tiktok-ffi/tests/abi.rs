//! Integration tests for the TikTok C ABI.
//!
//! Every test drives the real `ferrous_tiktok::TikTokService` through the exported functions.
//! Network tests use a `wiremock` server on a separate runtime; the FFI handle owns its own
//! runtime, and the test thread is never inside an async runtime when it calls
//! `ft_tiktok_shutdown`/`ft_tiktok_free` (both of which block the caller).

use std::ffi::{c_char, CStr, CString};
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferrous_tiktok_ffi::*;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

fn abi_string(pointer: *mut c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the ABI returns NUL-terminated UTF-8 strings valid until the free helper runs.
    Some(
        unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .expect("ABI strings are UTF-8")
            .to_owned(),
    )
}

fn last_error() -> String {
    let mut buffer = vec![0u8; 512];
    // SAFETY: the buffer is writable for its length.
    let needed = unsafe { ft_tiktok_last_error(buffer.as_mut_ptr().cast(), buffer.len()) };
    if needed <= 0 {
        return String::new();
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

fn zeroed_event() -> FtTikTokEvent {
    // SAFETY: all-zero is a valid `FtTikTokEvent` (integers and null pointers).
    let mut event: FtTikTokEvent = unsafe { std::mem::zeroed() };
    event.struct_size = size_of::<FtTikTokEvent>() as u32;
    event
}

/// Owns one event and frees its Rust strings on drop.
struct OwnedEvent(FtTikTokEvent);

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        // SAFETY: the event came from the ABI and has not been freed.
        unsafe { ft_tiktok_event_free(&mut self.0) };
    }
}

impl OwnedEvent {
    fn kind(&self) -> u32 {
        self.0.kind
    }

    fn text(&self) -> Option<String> {
        abi_string(self.0.text)
    }

    fn detail(&self) -> Option<String> {
        abi_string(self.0.detail)
    }
}

/// Owns one snapshot and frees its Rust strings on drop.
struct OwnedSnapshot(FtTikTokSnapshot);

impl Drop for OwnedSnapshot {
    fn drop(&mut self) {
        // SAFETY: the snapshot came from the ABI and has not been freed.
        unsafe { ft_tiktok_snapshot_free(&mut self.0) };
    }
}

struct Handle(*mut FtTikTok);

impl Handle {
    /// A handle with an in-memory store and no token: no network traffic at construction.
    fn offline() -> Self {
        let config = CString::new(
            json!({ "store": { "kind": "memory" }, "settings": { "title": "Hello" } }).to_string(),
        )
        .expect("config");
        // SAFETY: `config` is a live NUL-terminated string.
        let handle = unsafe { ft_tiktok_new(config.as_ptr()) };
        assert!(!handle.is_null(), "create failed: {}", last_error());
        Self(handle)
    }

    /// A handle that checks a mock Streamlabs server at construction.
    fn with_mock(api_base: &str) -> Self {
        let config = CString::new(
            json!({
                "settings": { "title": "Hello", "enabled": true },
                "api_base": api_base,
                "store": { "kind": "memory", "token": "test-token" },
            })
            .to_string(),
        )
        .expect("config");
        // SAFETY: `config` is a live NUL-terminated string.
        let handle = unsafe { ft_tiktok_new(config.as_ptr()) };
        assert!(!handle.is_null(), "create failed: {}", last_error());
        Self(handle)
    }

    fn ptr(&self) -> *mut FtTikTok {
        self.0
    }

    fn drain(&self) -> Vec<OwnedEvent> {
        let mut buffer: Vec<FtTikTokEvent> = (0..32).map(|_| zeroed_event()).collect();
        // SAFETY: the handle is live and `buffer` has 32 initialised elements.
        let count =
            unsafe { ft_tiktok_poll_events(self.0, buffer.as_mut_ptr(), buffer.len() as u32) };
        assert!(count >= 0, "poll failed: {}", last_error());
        buffer.truncate(count as usize);
        buffer.into_iter().map(OwnedEvent).collect()
    }

    fn snapshot(&self) -> OwnedSnapshot {
        // SAFETY: all-zero is a valid snapshot with `struct_size` set below.
        let mut snapshot: FtTikTokSnapshot = unsafe { std::mem::zeroed() };
        snapshot.struct_size = size_of::<FtTikTokSnapshot>() as u32;
        // SAFETY: the handle is live and `snapshot` is writable.
        let code = unsafe { ft_tiktok_snapshot(self.0, &mut snapshot) };
        assert_eq!(code, FT_OK, "snapshot failed: {}", last_error());
        OwnedSnapshot(snapshot)
    }

    /// Waits for one event matching `predicate`, draining unrelated events.
    fn wait_event(
        &self,
        timeout: Duration,
        mut predicate: impl FnMut(&FtTikTokEvent) -> bool,
    ) -> Option<OwnedEvent> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(event) = self.drain().into_iter().find(|event| predicate(&event.0)) {
                return Some(event);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_snapshot(
        &self,
        timeout: Duration,
        mut predicate: impl FnMut(&FtTikTokSnapshot) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = self.snapshot();
            if predicate(&snapshot.0) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is live and freed exactly once here. This also ends any open room.
        unsafe { ft_tiktok_free(self.0) };
    }
}

fn mock_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("mock runtime")
}

async fn mount_streamlabs(server: &MockServer) {
    // One body serves both `account_info` and `search_categories`: each parser ignores the
    // other's keys, so a single GET /tiktok/info mock is unambiguous.
    let info = json!({
        "user": { "username": "kel" },
        "can_be_live": true,
        "categories": [{ "full_name": "Software", "game_mask_id": "42" }],
    });
    Mock::given(method("GET"))
        .and(path("/api/v5/slobs/tiktok/info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(info))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v5/slobs/tiktok/stream/start"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "123",
            "rtmp": "rtmp://tiktok.example/live",
            "key": "secret-key",
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v5/slobs/tiktok/stream/123/end"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "success": true })))
        .mount(server)
        .await;
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[test]
fn abi_version_is_one_zero() {
    assert_eq!(ft_tiktok_abi_version(), 0x0001_0000);
    assert_eq!(ft_tiktok_abi_version(), FT_TIKTOK_ABI_VERSION);
}

#[test]
fn null_and_error_paths_are_rejected_without_panicking() {
    let handle = Handle::offline();
    let title = CString::new("x").expect("title");

    // Null handles.
    assert_eq!(
        unsafe { ft_tiktok_set_enabled(ptr::null_mut(), true) },
        FT_E_INVALID
    );
    assert_eq!(
        unsafe { ft_tiktok_set_title(ptr::null_mut(), title.as_ptr()) },
        FT_E_INVALID
    );
    assert!(last_error().contains("null TikTok handle"));

    // Null strings on a live handle.
    assert_eq!(
        unsafe { ft_tiktok_set_title(handle.ptr(), ptr::null()) },
        FT_E_INVALID
    );
    assert_eq!(
        unsafe { ft_tiktok_connect_chat(handle.ptr(), ptr::null()) },
        FT_E_INVALID
    );

    // Null output arrays/structs.
    assert_eq!(
        unsafe { ft_tiktok_poll_events(handle.ptr(), ptr::null_mut(), 4) },
        FT_E_INVALID
    );
    assert_eq!(
        unsafe { ft_tiktok_snapshot(handle.ptr(), ptr::null_mut()) },
        FT_E_INVALID
    );
    assert_eq!(
        unsafe { ft_tiktok_take_start_result(handle.ptr(), ptr::null_mut()) },
        FT_E_INVALID
    );

    // `max == 0` is a valid empty poll even with a null array.
    assert_eq!(
        unsafe { ft_tiktok_poll_events(handle.ptr(), ptr::null_mut(), 0) },
        0
    );

    // A too-small `struct_size` is refused rather than overwritten.
    let mut event = zeroed_event();
    event.struct_size = 4;
    assert_eq!(
        unsafe { ft_tiktok_poll_events(handle.ptr(), &mut event, 1) },
        FT_E_INVALID
    );

    // Invalid config JSON returns null and records the reason.
    let bad = CString::new("{not json").expect("bad config");
    let failed = unsafe { ft_tiktok_new(bad.as_ptr()) };
    assert!(failed.is_null());
    assert!(last_error().contains("invalid config JSON"));

    // Every free helper accepts null.
    unsafe {
        ft_tiktok_string_free(ptr::null_mut());
        ft_tiktok_event_free(ptr::null_mut());
        ft_tiktok_snapshot_free(ptr::null_mut());
        ft_tiktok_start_result_free(ptr::null_mut());
        ft_tiktok_bytes_free(ptr::null_mut());
        ft_tiktok_free(ptr::null_mut());
    }
}

#[test]
fn create_free_and_offline_shutdown() {
    let handle = Handle::offline();
    // Nothing is live and no client exists: shutdown is a no-op success.
    assert_eq!(unsafe { ft_tiktok_shutdown(handle.ptr(), 100) }, FT_OK);

    let snapshot = handle.snapshot();
    assert_eq!(snapshot.0.account_state, FT_TIKTOK_ACCOUNT_SIGNED_OUT);
    assert_eq!(snapshot.0.live_status, FT_TIKTOK_LIVE_IDLE);
    assert_eq!(abi_string(snapshot.0.title).as_deref(), Some("Hello"));
    assert!(snapshot.0.categories.is_null());
    assert_eq!(snapshot.0.category_count, 0);
}

#[test]
fn settings_round_trip_through_commands_and_snapshot() {
    let handle = Handle::offline();
    let title = CString::new("Build night").expect("title");
    let category = CString::new("Software").expect("category");
    let category_id = CString::new("42").expect("category id");
    let query = CString::new("Soft").expect("query");

    assert_eq!(
        unsafe { ft_tiktok_set_title(handle.ptr(), title.as_ptr()) },
        FT_OK
    );
    assert_eq!(unsafe { ft_tiktok_set_enabled(handle.ptr(), true) }, FT_OK);
    assert_eq!(unsafe { ft_tiktok_set_mature(handle.ptr(), true) }, FT_OK);
    assert_eq!(
        unsafe { ft_tiktok_set_category(handle.ptr(), category.as_ptr(), category_id.as_ptr()) },
        FT_OK
    );

    let snapshot = handle.snapshot();
    assert_eq!(abi_string(snapshot.0.title).as_deref(), Some("Build night"));
    assert_eq!(
        abi_string(snapshot.0.category_name).as_deref(),
        Some("Software")
    );
    assert_eq!(abi_string(snapshot.0.category_id).as_deref(), Some("42"));
    assert_ne!(snapshot.0.flags & FT_TIKTOK_FLAG_ENABLED, 0);
    assert_ne!(snapshot.0.flags & FT_TIKTOK_FLAG_MATURE, 0);

    // Typing a category clears the picked id.
    assert_eq!(
        unsafe { ft_tiktok_set_category_query(handle.ptr(), query.as_ptr()) },
        FT_OK
    );
    let snapshot = handle.snapshot();
    assert_eq!(
        abi_string(snapshot.0.category_name).as_deref(),
        Some("Soft")
    );
    assert_eq!(abi_string(snapshot.0.category_id).as_deref(), Some(""));
}

#[test]
fn event_queue_drains_in_batches() {
    let handle = Handle::offline();
    let first = CString::new("one").expect("title");
    let second = CString::new("two").expect("title");
    let third = CString::new("three").expect("title");

    // Each settings change publishes one state event synchronously.
    for title in [&first, &second, &third] {
        assert_eq!(
            unsafe { ft_tiktok_set_title(handle.ptr(), title.as_ptr()) },
            FT_OK
        );
    }

    let mut batch: Vec<FtTikTokEvent> = (0..2).map(|_| zeroed_event()).collect();
    // SAFETY: live handle, two initialised elements.
    let count = unsafe { ft_tiktok_poll_events(handle.ptr(), batch.as_mut_ptr(), 2) };
    assert_eq!(count, 2, "two events fit");
    for event in &mut batch {
        // SAFETY: each written event owns Rust strings.
        unsafe { ft_tiktok_event_free(event) };
    }

    // The rest are still queued.
    let rest = handle.drain();
    assert!(!rest.is_empty(), "remaining events stay queued");
    assert!(rest
        .iter()
        .all(|event| event.kind() == FT_TIKTOK_EVENT_STATE));

    // Fully drained now.
    assert_eq!(
        unsafe { ft_tiktok_poll_events(handle.ptr(), batch.as_mut_ptr(), 2) },
        0
    );
}

static NOTIFIED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn count_notify(_user_data: *mut std::ffi::c_void) {
    NOTIFIED.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn notify_callback_fires_and_can_be_cleared() {
    let handle = Handle::offline();
    NOTIFIED.store(0, Ordering::SeqCst);

    assert_eq!(
        unsafe { ft_tiktok_set_notify(handle.ptr(), Some(count_notify), ptr::null_mut()) },
        FT_OK
    );
    let title = CString::new("wake").expect("title");
    assert_eq!(
        unsafe { ft_tiktok_set_title(handle.ptr(), title.as_ptr()) },
        FT_OK
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while NOTIFIED.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(NOTIFIED.load(Ordering::SeqCst) > 0, "notify was not called");

    // Clearing the hook stops further calls.
    assert_eq!(
        unsafe { ft_tiktok_set_notify(handle.ptr(), None, ptr::null_mut()) },
        FT_OK
    );
    let before = NOTIFIED.load(Ordering::SeqCst);
    let other = CString::new("quiet").expect("title");
    assert_eq!(
        unsafe { ft_tiktok_set_title(handle.ptr(), other.as_ptr()) },
        FT_OK
    );
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(NOTIFIED.load(Ordering::SeqCst), before);
}

#[test]
fn full_live_flow_with_a_mocked_streamlabs() {
    let runtime = mock_runtime();
    let server = runtime.block_on(MockServer::start());
    runtime.block_on(mount_streamlabs(&server));
    let api_base = format!("{}/api/v5/slobs", server.uri());

    let handle = Handle::with_mock(&api_base);
    assert!(
        handle.wait_snapshot(Duration::from_secs(5), |snapshot| {
            snapshot.account_state == FT_TIKTOK_ACCOUNT_READY
        }),
        "account never became ready: {}",
        last_error()
    );
    let snapshot = handle.snapshot();
    assert_ne!(snapshot.0.flags & FT_TIKTOK_FLAG_CAN_BE_LIVE, 0);
    assert_eq!(abi_string(snapshot.0.username).as_deref(), Some("kel"));

    // Category search returns the server's result plus the "Other" fallback.
    let query = CString::new("Soft").expect("query");
    assert_eq!(
        unsafe { ft_tiktok_search_categories(handle.ptr(), query.as_ptr()) },
        FT_OK
    );
    let event = handle
        .wait_event(Duration::from_secs(5), |event| {
            event.kind == FT_TIKTOK_EVENT_CATEGORIES
        })
        .expect("categories event");
    assert_eq!(event.text().as_deref(), Some("Soft"));
    assert_eq!(event.0.category_count, 2);
    assert_eq!(abi_string(event.0.detail), None);
    // The array is Rust-owned and released with the event.
    let first = unsafe { &*event.0.categories };
    assert_eq!(abi_string(first.name).as_deref(), Some("Software"));

    // Go live: the service publishes a state, then the start result.
    assert_eq!(unsafe { ft_tiktok_go_live(handle.ptr()) }, FT_OK);
    assert!(handle.wait_snapshot(Duration::from_secs(5), |snapshot| {
        snapshot.live_status == FT_TIKTOK_LIVE_LIVE
    }));

    let mut result: FtTikTokStartResult = unsafe { std::mem::zeroed() };
    result.struct_size = size_of::<FtTikTokStartResult>() as u32;
    // SAFETY: live handle and writable result storage.
    let taken = unsafe { ft_tiktok_take_start_result(handle.ptr(), &mut result) };
    assert_eq!(taken, 1, "one start result");
    assert_eq!(result.status, FT_TIKTOK_START_OK);
    assert_eq!(
        abi_string(result.server).as_deref(),
        Some("rtmp://tiktok.example/live")
    );
    assert_eq!(abi_string(result.key).as_deref(), Some("secret-key"));
    // SAFETY: the result was written by the ABI; free it (and wipe the key) immediately.
    unsafe { ft_tiktok_start_result_free(&mut result) };
    assert!(result.key.is_null());
    assert!(result.server.is_null());

    // No second result until another start.
    let mut again: FtTikTokStartResult = unsafe { std::mem::zeroed() };
    again.struct_size = size_of::<FtTikTokStartResult>() as u32;
    assert_eq!(
        unsafe { ft_tiktok_take_start_result(handle.ptr(), &mut again) },
        0
    );

    // The output stops: the room ends and the state returns to idle.
    assert_eq!(unsafe { ft_tiktok_stream_stopped(handle.ptr()) }, FT_OK);
    assert!(handle.wait_snapshot(Duration::from_secs(5), |snapshot| {
        snapshot.live_status == FT_TIKTOK_LIVE_IDLE
    }));
    assert_eq!(unsafe { ft_tiktok_shutdown(handle.ptr(), 1_000) }, FT_OK);

    // The queue carried the room lifecycle events.
    let events = handle.drain();
    assert!(events
        .iter()
        .any(|event| event.kind() == FT_TIKTOK_EVENT_LIVE_STARTED
            && event.detail().as_deref() == Some("123")));
    assert!(events
        .iter()
        .any(|event| event.kind() == FT_TIKTOK_EVENT_LIVE_ENDED && event.text().is_none()));
}

#[test]
fn start_result_reports_errors_for_an_ineligible_account() {
    let runtime = mock_runtime();
    let server = runtime.block_on(MockServer::start());
    runtime.block_on(async {
        Mock::given(method("GET"))
            .and(path("/api/v5/slobs/tiktok/info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "user": { "username": "kel" },
                "can_be_live": false,
            })))
            .mount(&server)
            .await;
    });
    let api_base = format!("{}/api/v5/slobs", server.uri());

    let handle = Handle::with_mock(&api_base);
    assert!(handle.wait_snapshot(Duration::from_secs(5), |snapshot| {
        snapshot.account_state == FT_TIKTOK_ACCOUNT_READY
    }));
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.0.flags & FT_TIKTOK_FLAG_CAN_BE_LIVE, 0);

    assert_eq!(unsafe { ft_tiktok_go_live(handle.ptr()) }, FT_OK);
    let mut result: FtTikTokStartResult = unsafe { std::mem::zeroed() };
    result.struct_size = size_of::<FtTikTokStartResult>() as u32;
    assert_eq!(
        unsafe { ft_tiktok_take_start_result(handle.ptr(), &mut result) },
        1
    );
    assert_eq!(result.status, FT_TIKTOK_START_FAILED);
    assert!(abi_string(result.error)
        .unwrap_or_default()
        .contains("LIVE access"));
    // SAFETY: written by the ABI, freed once.
    unsafe { ft_tiktok_start_result_free(&mut result) };
}
