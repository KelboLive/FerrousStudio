//! Integration tests for the C ABI surface.
//!
//! Each test that starts an engine serialises with `engine_lock`: a test run would otherwise
//! start several render/audio stacks at once. Nothing here touches `%APPDATA%`.
//!
//! Most tests create the engine with the two audio **capture** streams disabled
//! ([`EngineHandle::create_without_audio`]): the C ABI's create always starts from
//! `Settings::default()`, whose audio settings open the desktop loopback and the microphone, and
//! almost none of this surface is about audio. The tests that do assert audio behaviour (the mixer,
//! device switching, loudness) and the two whose subject is the default settings keep
//! [`EngineHandle::create_with_audio`]. Every call after creation is the real C ABI either way.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use ferrous_ffi::*;

// The engine's log-path export is part of the C ABI (`include/ferrous.h`) but not of this crate's
// Rust re-export list, which belongs to `src/lib.rs`. Declare the symbol the way Qt sees it; the
// handle is opaque, hence `c_void`.
extern "C" {
    fn ferrous_engine_log_path(handle: *mut std::ffi::c_void, out: *mut *mut c_char) -> i32;
}

fn engine_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The engine installs a file logger on its first start; point it at the temp folder so a test
/// run never writes into the user's `%LOCALAPPDATA%\Ferrous\logs`.
fn engine_log_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("ferrous-ffi-logs-{}", std::process::id()));
        std::env::set_var("FERROUS_LOG_DIR", &dir);
        dir
    })
    .clone()
}

/// Copies a Rust-owned ABI string and frees it.
unsafe fn take_string(pointer: *mut c_char) -> String {
    assert!(!pointer.is_null(), "expected a non-null ABI string");
    // SAFETY: the ABI returns a valid NUL-terminated string; the test owns it.
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .expect("ABI strings are UTF-8")
        .to_owned();
    // SAFETY: not freed yet and came from this ABI.
    unsafe { ferrous_string_free(pointer) };
    text
}

fn empty_event() -> FerrousEvent {
    FerrousEvent {
        struct_size: std::mem::size_of::<FerrousEvent>() as u32,
        kind: 0,
        code: 0,
        subject_id: 0,
        payload_json: ptr::null_mut(),
    }
}

/// Polls one event through the ABI. Panics on the invalid-argument code, which tests treat as a
/// bug rather than an expected outcome.
fn poll_event(handle: *mut FerrousEngine) -> Option<FerrousEvent> {
    let mut event = empty_event();
    // SAFETY: `handle` is live for the duration of the test and `event` is writable.
    match unsafe { ferrous_engine_poll_event(handle, &mut event) } {
        0 => None,
        1 => Some(event),
        code => panic!("ferrous_engine_poll_event returned {code}"),
    }
}

/// Copies and frees the Rust-owned payload of an event, if any.
fn take_event_payload(event: &FerrousEvent) -> Option<String> {
    if event.payload_json.is_null() {
        return None;
    }
    // SAFETY: the payload is a Rust-owned string from this ABI and is freed exactly once here.
    Some(unsafe { take_string(event.payload_json) })
}

/// Waits for one of `kinds`, discarding unrelated engine events. The returned event's payload is
/// still owned by the caller; free it with `take_event_payload` (or `ferrous_string_free`).
fn wait_for_event(
    handle: *mut FerrousEngine,
    kinds: &[FerrousEventKind],
    timeout: Duration,
) -> FerrousEvent {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(event) = poll_event(handle) {
            if kinds.contains(&event.kind) {
                return event;
            }
            // Discard startup/info events unrelated to this test.
            if !event.payload_json.is_null() {
                // SAFETY: the event payload came from this ABI and has not been freed.
                unsafe { ferrous_string_free(event.payload_json) };
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for event kinds {kinds:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn the_log_path_export_names_the_engine_log_file() {
    let _serial = engine_lock();
    let log_dir = engine_log_dir();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        // Creating the engine installs the file logger and creates the file.
        let expected = log_dir.join("ferrous-studio.log");
        assert!(
            expected.is_file(),
            "the engine should have created {}",
            expected.display()
        );

        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_engine_log_path(handle.cast(), &mut out), FERROUS_OK);
        let path = take_string(out);
        assert!(path.ends_with("ferrous-studio.log"), "{path}");
        let dir_text = log_dir.to_string_lossy();
        assert!(
            path.starts_with(dir_text.as_ref()),
            "the path follows FERROUS_LOG_DIR: {path}"
        );

        assert_eq!(
            ferrous_engine_log_path(handle.cast(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
    }
}

/// Destroys the engine even when an assertion fails, so a failed test never leaves the render and
/// audio threads behind.
struct EngineHandle(*mut FerrousEngine);

impl EngineHandle {
    /// The real C-ABI create. `ferrous_engine_create` starts from `Settings::default()`, whose
    /// audio settings enable the desktop loopback and the microphone. Kept for the tests that
    /// assert audio behaviour, and for the two whose subject is the default settings themselves.
    fn create_with_audio() -> Self {
        // Set the log folder before the first engine exists: the logger is installed once.
        engine_log_dir();
        // The create entry point is safe: it takes no pointers and returns an owned handle.
        Self(ferrous_engine_create())
    }

    /// The same engine, created from settings with the two audio **capture** streams disabled.
    ///
    /// The ABI has no create-with-settings entry point (a host creates with defaults and applies
    /// its profile), so this harness uses the crate's Rust-only
    /// [`ferrous_ffi::create_with_settings`] - not a C symbol, no header change. The engine, the
    /// render thread, the event queue and every call afterwards are the real ones.
    ///
    /// The monitor **output** still opens: `AudioEngine::start` keeps it open even when nothing is
    /// monitored, so a monitoring toggle never has to tear down and reopen a WASAPI stream from the
    /// mixer thread. That is a product decision, not something a test can switch off.
    fn create_without_audio() -> Self {
        engine_log_dir();
        let mut settings = ferrous_core::Settings::default();
        settings.audio.desktop_enabled = false;
        settings.audio.mic_enabled = false;
        Self(ferrous_ffi::create_with_settings(
            settings,
            ferrous_core::SceneCollection::default(),
        ))
    }

    fn start_async() -> Self {
        engine_log_dir();
        // Safe: no pointer arguments; the handle is owned until Drop.
        Self(ferrous_engine_start_async())
    }

    fn ptr(&self) -> *mut FerrousEngine {
        self.0
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        // SAFETY: the pointer came from ferrous_engine_create and is destroyed exactly once.
        unsafe { ferrous_engine_destroy(self.0) };
    }
}

#[test]
fn abi_version_and_version_string_are_available_before_create() {
    assert_eq!(ferrous_abi_version(), 0x0001_0000);
    assert_eq!(ferrous_abi_version(), FERROUS_ABI_VERSION);
    // SAFETY: static NUL-terminated literal, valid for the process lifetime.
    let version = unsafe { CStr::from_ptr(ferrous_version_string()) }
        .to_str()
        .expect("UTF-8");
    assert!(version.contains("Ferrous Studio"), "{version}");
    assert!(version.contains("engine ABI 1.0.0"), "{version}");
}

#[test]
fn null_handles_and_pointers_are_rejected_without_crashing() {
    unsafe {
        // Destroying null is explicitly allowed and is a no-op.
        ferrous_engine_destroy(ptr::null_mut());
        ferrous_string_free(ptr::null_mut());

        assert_eq!(
            ferrous_engine_apply_settings(ptr::null_mut(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_engine_set_collection(ptr::null_mut(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_engine_apply_settings_async(ptr::null_mut(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_engine_scene_count(ptr::null_mut()), 0);
        assert_eq!(
            ferrous_engine_gpu_timestamps(ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_engine_set_gpu_timestamps(ptr::null_mut(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_engine_renderer(ptr::null_mut(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_engine_log_path(ptr::null_mut(), ptr::null_mut()),
            FERROUS_E_INVALID
        );

        // Scene/source entry points reject a null handle without dereferencing anything.
        assert_eq!(
            ferrous_scene_add(ptr::null_mut(), ptr::null(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_scene_remove(ptr::null_mut(), 0), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_scene_rename(ptr::null_mut(), 0, ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_scene_move(ptr::null_mut(), 0, 1), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_scene_set_current(ptr::null_mut(), 0),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_scene_save(ptr::null_mut()), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_source_add_json(ptr::null_mut(), 0, ptr::null(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_update_json(ptr::null_mut(), 1, ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_source_remove(ptr::null_mut(), 1), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_source_move(ptr::null_mut(), 1, 0, 0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_set_visible(ptr::null_mut(), 1, 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_info(
                ptr::null_mut(),
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ),
            FERROUS_E_INVALID
        );

        let mut event = empty_event();
        assert_eq!(ferrous_engine_poll_event(ptr::null_mut(), &mut event), -1);
        assert_eq!(
            ferrous_engine_poll_event(ptr::null_mut(), ptr::null_mut()),
            -1
        );

        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_last_error(ptr::null_mut(), &mut out),
            FERROUS_E_INVALID
        );
        assert!(out.is_null());
        assert_eq!(
            ferrous_engine_last_error(ptr::null_mut(), ptr::null_mut()),
            FERROUS_E_INVALID
        );

        let mut buffer = [0 as c_char; 16];
        assert_eq!(ferrous_last_error(ptr::null_mut(), 0), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_last_error(buffer.as_mut_ptr(), 0),
            FERROUS_E_INVALID
        );
    }
}

#[test]
fn engine_lifecycle_json_round_trip_and_event_poll() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_with_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // A fresh engine may already have startup info/error events (plugins, GPU fallback).
        // Drain a few and check the ABI shape instead of assuming an empty queue.
        for _ in 0..16 {
            let Some(event) = poll_event(handle) else {
                break;
            };
            assert_eq!(
                event.struct_size as usize,
                std::mem::size_of::<FerrousEvent>()
            );
            assert!(matches!(event.kind, FERROUS_EV_INFO | FERROUS_EV_ERROR));
            let payload = take_event_payload(&event).expect("engine events carry a JSON payload");
            let payload: serde_json::Value = serde_json::from_str(&payload).expect("valid JSON");
            assert!(payload["kind"].is_string());
        }

        // Settings getter returns parseable JSON.
        let mut settings_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_settings_json(handle, &mut settings_json),
            FERROUS_OK
        );
        let settings_text = take_string(settings_json);
        let settings: serde_json::Value = serde_json::from_str(&settings_text).unwrap();
        assert!(settings.get("video").is_some());

        // Applying the default settings back is a no-op (no pipeline restart).
        let default_settings =
            CString::new(serde_json::to_string(&ferrous_core::Settings::default()).unwrap())
                .unwrap();
        assert_eq!(
            ferrous_engine_apply_settings(handle, default_settings.as_ptr()),
            FERROUS_OK
        );

        // A default collection has exactly one scene, and round-trips.
        assert_eq!(ferrous_engine_scene_count(handle), 1);
        let mut collection_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_collection_json(handle, &mut collection_json),
            FERROUS_OK
        );
        let collection_text = take_string(collection_json);
        let collection: serde_json::Value = serde_json::from_str(&collection_text).unwrap();
        assert_eq!(collection["scenes"].as_array().unwrap().len(), 1);

        let default_collection =
            CString::new(serde_json::to_string(&ferrous_core::SceneCollection::default()).unwrap())
                .unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, default_collection.as_ptr()),
            FERROUS_OK
        );

        // Status and renderer strings serve the shell's status line.
        let mut status_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_status_json(handle, &mut status_json),
            FERROUS_OK
        );
        let status: serde_json::Value = serde_json::from_str(&take_string(status_json)).unwrap();
        assert_eq!(status["scene_count"], 1);
        assert!(status["version"].is_string());

        // The renderer starts empty until the render thread publishes it; the call itself must
        // succeed and return a Rust-owned UTF-8 string.
        let mut renderer: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_engine_renderer(handle, &mut renderer), FERROUS_OK);
        let _renderer = take_string(renderer);
    }
}

#[test]
fn async_start_and_settings_apply_signal_completion_events() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::start_async();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "async start failed to create a handle");

        // The handle exists before the engine does. Status must answer without blocking and
        // report a lifecycle state; the exact state can race with a fast worker.
        let mut status_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_status_json(handle, &mut status_json),
            FERROUS_OK
        );
        let status: serde_json::Value = serde_json::from_str(&take_string(status_json)).unwrap();
        assert!(matches!(
            status["state"].as_str(),
            Some("starting" | "running" | "applying" | "busy" | "failed")
        ));

        // Stats answer during the same window (M2 stage 4): a status that cannot be read reports
        // the startup epoch and no loss rather than omitting `gpu` or inventing one.
        let mut stats_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_stats_json(handle, &mut stats_json),
            FERROUS_OK
        );
        let stats: serde_json::Value = serde_json::from_str(&take_string(stats_json)).unwrap();
        let gpu = &stats["gpu"];
        assert!(gpu.is_object(), "gpu must be an object while starting");
        assert!(
            gpu["epoch"].as_u64().is_some_and(|epoch| epoch >= 1),
            "epoch is at least 1 even before the render thread publishes it, got {}",
            gpu["epoch"]
        );
        assert!(gpu["resets"].is_u64());
        assert!(gpu["recovering"].is_boolean());
        assert!(gpu["cpu_fallback"].is_boolean());
        assert!(gpu["reason"].is_null());

        // Queue a settings apply while the start is still in flight. The worker must run it
        // after the start and report completion through events, in submission order.
        let default_settings =
            CString::new(serde_json::to_string(&ferrous_core::Settings::default()).unwrap())
                .unwrap();
        assert_eq!(
            ferrous_engine_apply_settings_async(handle, default_settings.as_ptr()),
            FERROUS_OK
        );

        let started = wait_for_event(
            handle,
            &[FERROUS_EV_ENGINE_STARTED, FERROUS_EV_ENGINE_START_FAILED],
            Duration::from_secs(60),
        );
        let payload = take_event_payload(&started).expect("start event payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            started.kind, FERROUS_EV_ENGINE_STARTED,
            "async start failed: {payload}"
        );
        assert_eq!(started.code, FERROUS_OK);
        assert_eq!(payload["kind"], "engine_started");
        assert_eq!(
            started.struct_size as usize,
            std::mem::size_of::<FerrousEvent>()
        );

        let applied = wait_for_event(
            handle,
            &[FERROUS_EV_SETTINGS_APPLIED, FERROUS_EV_SETTINGS_FAILED],
            Duration::from_secs(60),
        );
        let payload = take_event_payload(&applied).expect("settings event payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            applied.kind, FERROUS_EV_SETTINGS_APPLIED,
            "async settings apply failed: {payload}"
        );
        assert_eq!(applied.code, FERROUS_OK);
        assert_eq!(payload["kind"], "settings_applied");

        // Completion also flips the status snapshot to running.
        let mut status_json: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_status_json(handle, &mut status_json),
            FERROUS_OK
        );
        let status: serde_json::Value = serde_json::from_str(&take_string(status_json)).unwrap();
        assert_eq!(status["state"], "running");
        assert_eq!(status["ready"], true);
    }
}

#[test]
fn invalid_json_and_unsupported_calls_return_codes_not_panics() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let broken_settings = CString::new("{ this is not json").unwrap();
        assert_eq!(
            ferrous_engine_apply_settings(handle, broken_settings.as_ptr()),
            FERROUS_E_INVALID
        );
        // The failure is visible on both error channels.
        let mut message: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_engine_last_error(handle, &mut message), 1);
        assert!(!take_string(message).is_empty());
        let mut buffer = [0 as c_char; 512];
        assert!(ferrous_last_error(buffer.as_mut_ptr(), buffer.len()) > 0);

        // Null JSON is rejected without dereferencing it.
        assert_eq!(
            ferrous_engine_apply_settings(handle, ptr::null()),
            FERROUS_E_INVALID
        );

        let broken_collection = CString::new("{\"scenes\": []}").unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, broken_collection.as_ptr()),
            FERROUS_E_INVALID
        );
        let garbage_collection = CString::new("[1, 2, 3]").unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, garbage_collection.as_ptr()),
            FERROUS_E_INVALID
        );

        // A too-small struct_size is refused instead of writing out of bounds.
        let mut event = empty_event();
        event.struct_size = 1;
        assert_eq!(ferrous_engine_poll_event(handle, &mut event), -1);
        // A null output is refused even for a live handle.
        assert_eq!(ferrous_engine_poll_event(handle, ptr::null_mut()), -1);

        // Scene CRUD is live; scene_save and the CPU preview pull remain stubs.
        let name = CString::new("Second scene").unwrap();
        let mut index = 7u32;
        assert_eq!(
            ferrous_scene_add(handle, name.as_ptr(), &mut index),
            FERROUS_OK
        );
        assert_eq!(index, 1);
        assert_eq!(ferrous_engine_scene_count(handle), 2);
        assert_eq!(ferrous_scene_save(handle), FERROUS_E_UNSUPPORTED);
        let mut destination = [0u8; 16];
        let (mut width, mut height, mut serial) = (0u32, 0u32, 0u64);
        assert_eq!(
            ferrous_preview_copy_rgba(
                handle,
                destination.as_mut_ptr(),
                destination.len(),
                &mut width,
                &mut height,
                &mut serial
            ),
            FERROUS_E_AGAIN
        );
    }
}

// ---------------------------------------------------------------------------
// Scene / source CRUD
// ---------------------------------------------------------------------------

/// Reads the FFI's authoritative collection as JSON.
unsafe fn collection_value(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut out: *mut c_char = ptr::null_mut();
    // SAFETY: the handle is live and `out` is writable.
    assert_eq!(
        unsafe { ferrous_engine_collection_json(handle, &mut out) },
        FERROUS_OK
    );
    // SAFETY: `take_string` frees the Rust-owned string.
    serde_json::from_str(&unsafe { take_string(out) }).expect("collection JSON")
}

fn find_item(collection: &serde_json::Value, id: u64) -> Option<&serde_json::Value> {
    collection["scenes"]
        .as_array()?
        .iter()
        .flat_map(|scene| scene["items"].as_array())
        .flat_map(|items| items.iter())
        .find(|item| item["id"].as_u64() == Some(id))
}

fn scene_names(collection: &serde_json::Value) -> Vec<String> {
    collection["scenes"]
        .as_array()
        .expect("scenes array")
        .iter()
        .map(|scene| scene["name"].as_str().expect("scene name").to_owned())
        .collect()
}

fn item_ids(collection: &serde_json::Value, scene: usize) -> Vec<u64> {
    collection["scenes"].as_array().expect("scenes array")[scene]["items"]
        .as_array()
        .expect("items array")
        .iter()
        .map(|item| item["id"].as_u64().expect("item id"))
        .collect()
}

#[test]
fn scene_crud_validates_and_preserves_the_active_scene() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        assert_eq!(ferrous_engine_scene_count(handle), 1);

        let gaming = CString::new("Gaming").unwrap();
        let brb = CString::new("BRB").unwrap();
        let renamed = CString::new("Gaming 2").unwrap();
        let mut index = 99u32;

        assert_eq!(
            ferrous_scene_add(handle, gaming.as_ptr(), &mut index),
            FERROUS_OK
        );
        assert_eq!(index, 1);
        assert_eq!(
            ferrous_scene_add(handle, brb.as_ptr(), &mut index),
            FERROUS_OK
        );
        assert_eq!(index, 2);
        assert_eq!(ferrous_engine_scene_count(handle), 3);
        assert_eq!(
            ferrous_scene_rename(handle, 1, renamed.as_ptr()),
            FERROUS_OK
        );

        // Rejected edits are no-ops.
        let before = collection_value(handle);
        assert_eq!(
            ferrous_scene_add(handle, ptr::null(), &mut index),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_scene_rename(handle, 99, renamed.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_scene_remove(handle, 99), FERROUS_E_INVALID);
        assert_eq!(ferrous_scene_move(handle, 0, 99), FERROUS_E_INVALID);
        assert_eq!(ferrous_scene_move(handle, 99, 0), FERROUS_E_INVALID);
        assert_eq!(ferrous_scene_set_current(handle, 99), FERROUS_E_INVALID);
        assert_eq!(collection_value(handle), before);

        // The active scene follows its scene through a reorder.
        assert_eq!(ferrous_scene_set_current(handle, 2), FERROUS_OK);
        assert_eq!(ferrous_scene_move(handle, 0, 2), FERROUS_OK);
        let after_move = collection_value(handle);
        assert_eq!(scene_names(&after_move), vec!["Gaming 2", "BRB", "Scene"]);
        assert_eq!(after_move["current"], 1, "BRB stays the active scene");

        assert_eq!(ferrous_scene_move(handle, 1, 1), FERROUS_OK);
        assert_eq!(ferrous_scene_remove(handle, 0), FERROUS_OK);
        let after_remove = collection_value(handle);
        assert_eq!(scene_names(&after_remove), vec!["BRB", "Scene"]);
        assert_eq!(after_remove["current"], 0, "BRB is still the active scene");

        assert_eq!(ferrous_scene_remove(handle, 1), FERROUS_OK);
        assert_eq!(ferrous_engine_scene_count(handle), 1);
        // The collection may never lose its last scene.
        assert_eq!(ferrous_scene_remove(handle, 0), FERROUS_E_INVALID);
        assert_eq!(ferrous_engine_scene_count(handle), 1);
        assert_eq!(ferrous_scene_set_current(handle, 0), FERROUS_OK);
    }
}

/// Nested scenes are keyed by name: a rename must retarget every item that nests the old name,
/// and a rename that would make two scenes share a name is refused (references would be
/// ambiguous).
#[test]
fn scene_rename_retargets_nested_items_and_refuses_a_duplicate_name() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let mut index = 0u32;
        for name in ["B", "C"] {
            let name = CString::new(name).unwrap();
            assert_eq!(
                ferrous_scene_add(handle, name.as_ptr(), &mut index),
                FERROUS_OK
            );
        }
        let item = CString::new(r#"{"source":{"kind":"scene","name":"B"}}"#).unwrap();
        let mut id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, item.as_ptr(), &mut id),
            FERROUS_OK
        );

        let renamed = CString::new("B renamed").unwrap();
        assert_eq!(
            ferrous_scene_rename(handle, 1, renamed.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        assert_eq!(
            find_item(&collection, id).unwrap()["source"]["name"],
            "B renamed",
            "the nested reference follows the scene"
        );
        assert_eq!(scene_names(&collection), vec!["Scene", "B renamed", "C"]);

        // Renaming onto another scene's name is refused and changes nothing.
        let duplicate = CString::new("C").unwrap();
        let before = collection_value(handle);
        assert_eq!(
            ferrous_scene_rename(handle, 1, duplicate.as_ptr()),
            FERROUS_E_INVALID
        );
        let message = handle_error(handle);
        assert!(message.contains("already named \"C\""), "{message}");
        assert_eq!(collection_value(handle), before);
    }
}

/// A cycle is refused when it is created, through both `add_json` and `update_json`, with a
/// message naming the path; the collection is unchanged. A hand-edited cycle still loads and
/// renders (the engine's depth cap), and the scene doctor reports `scene_cycle`.
#[test]
fn scene_cycles_are_refused_at_creation_and_on_retarget() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let b = CString::new("B").unwrap();
        let mut b_index = 0u32;
        assert_eq!(
            ferrous_scene_add(handle, b.as_ptr(), &mut b_index),
            FERROUS_OK
        );

        // A nests B: safe.
        let nest_b = CString::new(r#"{"source":{"kind":"scene","name":"B"}}"#).unwrap();
        let mut id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, nest_b.as_ptr(), &mut id),
            FERROUS_OK
        );

        // B nests A: a cycle A -> B -> A, refused.
        let before = collection_value(handle);
        let nest_a = CString::new(r#"{"source":{"kind":"scene","name":"Scene"}}"#).unwrap();
        let mut rejected = 99u64;
        assert_eq!(
            ferrous_source_add_json(handle, b_index, nest_a.as_ptr(), &mut rejected),
            FERROUS_E_INVALID
        );
        assert_eq!(rejected, 0, "a rejected add allocates no id");
        let message = handle_error(handle);
        for needle in ["\"B\"", "\"Scene\"", "cycle", "->"] {
            assert!(message.contains(needle), "missing {needle:?}: {message}");
        }
        assert_eq!(
            collection_value(handle),
            before,
            "a refused cycle changes nothing"
        );

        // A nests A: a self-cycle, refused.
        let self_nest = CString::new(r#"{"source":{"kind":"scene","name":"Scene"}}"#).unwrap();
        assert_eq!(
            ferrous_source_add_json(handle, 0, self_nest.as_ptr(), &mut rejected),
            FERROUS_E_INVALID
        );
        assert!(handle_error(handle).contains("cycle"));

        // Retargeting the existing A -> B item to A is the same self-cycle, refused on update.
        assert_eq!(
            ferrous_source_update_json(handle, id, self_nest.as_ptr()),
            FERROUS_E_INVALID
        );
        assert!(handle_error(handle).contains("cycle"));
        assert_eq!(collection_value(handle), before);
    }
}

/// Removing an original leaves its clone pointing at the removed id: it is not retargeted, no
/// error is recorded, and the engine draws nothing for it (the corrected `ferrous_source_remove`
/// documentation). The scene doctor reports `clone_source_missing`.
#[test]
fn removing_an_original_leaves_its_clone_pointing_at_it() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let colour = CString::new(
            r#"{"source":{"kind":"color","bgra":[10,20,30,255],"width":8,"height":8}}"#,
        )
        .unwrap();
        let mut original = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, colour.as_ptr(), &mut original),
            FERROUS_OK
        );
        let clone_json = CString::new(format!(
            r#"{{"source":{{"kind":"clone","source":{original}}}}}"#
        ))
        .unwrap();
        let mut clone = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, clone_json.as_ptr(), &mut clone),
            FERROUS_OK
        );

        assert_eq!(ferrous_source_remove(handle, original), FERROUS_OK);
        let collection = collection_value(handle);
        let kept = find_item(&collection, clone).expect("the clone is untouched");
        assert_eq!(
            kept["source"]["source"].as_u64(),
            Some(original),
            "the clone keeps the removed id instead of retargeting"
        );
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_last_error(handle, &mut out),
            0,
            "no source error is recorded for the clone"
        );
    }
}

#[test]
fn source_crud_round_trips_configs_ids_and_collection_json() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let initial = collection_value(handle);
        let default_id = initial["scenes"][0]["items"][0]["id"]
            .as_u64()
            .expect("the default source id");

        let second_scene = CString::new("Second").unwrap();
        let mut second_index = 0u32;
        assert_eq!(
            ferrous_scene_add(handle, second_scene.as_ptr(), &mut second_index),
            FERROUS_OK
        );
        assert_eq!(second_index, 1);

        // Colour source: name, source config, visibility and a full transform.
        let color = CString::new(
            r#"{"name":"Red","source":{"kind":"color","bgra":[0,0,255,255],"width":10,"height":20},"visible":false,"transform":{"x":10.0,"y":20.0,"scale_x":2.0,"scale_y":3.0,"crop":[1,2,3,4],"opacity":0.5}}"#,
        )
        .unwrap();
        let mut color_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, color.as_ptr(), &mut color_id),
            FERROUS_OK
        );
        assert_ne!(color_id, 0);
        // M1 recovery: a live source accepts a retry request; an unknown id is rejected without
        // disturbing the collection.
        assert_eq!(ferrous_source_retry(handle, color_id), FERROUS_OK);
        assert_eq!(
            ferrous_source_retry(handle, color_id + 10_000),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_retry(ptr::null_mut(), color_id),
            FERROUS_E_INVALID
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, color_id).expect("the added source");
        assert_eq!(item["name"], "Red");
        assert_eq!(item["visible"], false);
        assert_eq!(item["source"]["kind"], "color");
        assert_eq!(item["source"]["bgra"], serde_json::json!([0, 0, 255, 255]));
        assert_eq!(item["transform"]["crop"], serde_json::json!([1, 2, 3, 4]));
        assert_eq!(item["transform"]["opacity"], 0.5);

        // Partial update: replace the config, keep the transform fields we did not send.
        let update = CString::new(
            r#"{"name":"Bars","source":{"kind":"test_pattern","width":32,"height":18},"visible":true,"transform":{"opacity":1.0,"crop":[0,0,0,0]}}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, color_id, update.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, color_id).expect("the updated source");
        assert_eq!(item["name"], "Bars");
        assert_eq!(item["visible"], true);
        assert_eq!(item["source"]["kind"], "test_pattern");
        assert_eq!(item["source"]["width"], 32);
        assert_eq!(item["transform"]["opacity"], 1.0);
        assert_eq!(item["transform"]["crop"], serde_json::json!([0, 0, 0, 0]));
        assert_eq!(item["transform"]["x"], 10.0, "untouched fields are kept");
        assert_eq!(item["transform"]["scale_x"], 2.0);

        // Representative DisplayCapture and audio variants round-trip too.
        let display = CString::new(
            r#"{"name":"Screen","source":{"kind":"display_capture","monitor_index":0,"capture_cursor":true}}"#,
        )
        .unwrap();
        let mut display_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, display.as_ptr(), &mut display_id),
            FERROUS_OK
        );
        let audio = CString::new(
            r#"{"name":"Game audio","source":{"kind":"application_audio","process":"ferrous-test-not-running.exe"}}"#,
        )
        .unwrap();
        let mut audio_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, audio.as_ptr(), &mut audio_id),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        assert_eq!(
            find_item(&collection, display_id).expect("display")["source"]["kind"],
            "display_capture"
        );
        assert_eq!(
            find_item(&collection, audio_id).expect("audio")["source"]["kind"],
            "application_audio"
        );

        // Reorder within a scene: remove first, then insert at the destination.
        assert_eq!(ferrous_source_move(handle, color_id, 0, 2), FERROUS_OK);
        assert_eq!(
            item_ids(&collection_value(handle), 0),
            vec![default_id, display_id, color_id, audio_id]
        );

        // Move across scenes; the id is stable and the target index may append.
        assert_eq!(ferrous_source_move(handle, display_id, 1, 0), FERROUS_OK);
        let collection = collection_value(handle);
        assert_eq!(
            item_ids(&collection, 0),
            vec![default_id, color_id, audio_id]
        );
        assert_eq!(item_ids(&collection, 1), vec![display_id]);
        assert_eq!(ferrous_source_move(handle, audio_id, 1, 1), FERROUS_OK);
        assert_eq!(
            item_ids(&collection_value(handle), 1),
            vec![display_id, audio_id]
        );

        // Visibility is a plain toggle.
        assert_eq!(ferrous_source_set_visible(handle, color_id, 0), FERROUS_OK);
        assert_eq!(
            find_item(&collection_value(handle), color_id).unwrap()["visible"],
            false
        );
        assert_eq!(ferrous_source_set_visible(handle, color_id, 1), FERROUS_OK);
        assert_eq!(
            find_item(&collection_value(handle), color_id).unwrap()["visible"],
            true
        );

        // Unknown ids/indices, malformed JSON and invalid transforms change nothing.
        let before = collection_value(handle);
        let bad_id = 9_999_999u64;
        let mut rejected_id = 77u64;
        let missing_source = CString::new(r#"{"name":"No source"}"#).unwrap();
        assert_eq!(
            ferrous_source_add_json(handle, 0, missing_source.as_ptr(), &mut rejected_id),
            FERROUS_E_INVALID
        );
        assert_eq!(rejected_id, 0);
        let broken = CString::new("{ this is not json").unwrap();
        assert_eq!(
            ferrous_source_add_json(handle, 0, broken.as_ptr(), &mut rejected_id),
            FERROUS_E_INVALID
        );
        assert_eq!(rejected_id, 0);
        assert_eq!(
            ferrous_source_add_json(handle, 99, color.as_ptr(), &mut rejected_id),
            FERROUS_E_INVALID
        );
        assert_eq!(rejected_id, 0);
        assert_eq!(
            ferrous_source_update_json(handle, bad_id, update.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(ferrous_source_remove(handle, bad_id), FERROUS_E_INVALID);
        assert_eq!(ferrous_source_move(handle, bad_id, 0, 0), FERROUS_E_INVALID);
        assert_eq!(
            ferrous_source_set_visible(handle, bad_id, 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_move(handle, color_id, 0, 99),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_move(handle, color_id, 99, 0),
            FERROUS_E_INVALID
        );
        let bad_opacity = CString::new(r#"{"transform":{"opacity":2.0}}"#).unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, color_id, bad_opacity.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            collection_value(handle),
            before,
            "rejected edits are no-ops"
        );

        // source_info answers for a known id and zeroes its outputs for an unknown one.
        let (mut width, mut height) = (123u32, 456u32);
        let mut error: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_source_info(handle, color_id, &mut width, &mut height, &mut error),
            FERROUS_OK
        );
        if !error.is_null() {
            // SAFETY: the ABI returned a Rust-owned string.
            let _ = take_string(error);
        }
        let (mut width, mut height) = (1u32, 2u32);
        let mut error: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_source_info(handle, bad_id, &mut width, &mut height, &mut error),
            FERROUS_E_INVALID
        );
        assert_eq!((width, height), (0, 0));
        assert!(error.is_null());

        // Collection JSON round-trips through the model and back through set_collection.
        let mut json_out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_collection_json(handle, &mut json_out),
            FERROUS_OK
        );
        // SAFETY: Rust-owned string.
        let text = take_string(json_out);
        let parsed: ferrous_core::SceneCollection =
            serde_json::from_str(&text).expect("collection JSON decodes as the model");
        assert_eq!(parsed.scenes.len(), 2);
        assert_eq!(parsed.current, 0);
        let round_tripped = serde_json::to_value(&parsed).unwrap();
        assert_eq!(round_tripped, collection_value(handle));
        let text = CString::new(text).unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, text.as_ptr()),
            FERROUS_OK
        );
        assert_eq!(collection_value(handle), round_tripped);

        // Duplicate ids are rejected before they can make id-based CRUD ambiguous.
        let duplicate_ids = CString::new(
            r#"{"scenes":[
                {"name":"A","items":[{"id":5,"name":"one","source":{"kind":"color","bgra":[0,0,0,255],"width":1,"height":1},"visible":true,"transform":{"x":0,"y":0,"scale_x":1,"scale_y":1}}]},
                {"name":"B","items":[{"id":5,"name":"two","source":{"kind":"color","bgra":[0,0,0,255],"width":1,"height":1},"visible":true,"transform":{"x":0,"y":0,"scale_x":1,"scale_y":1}}]}
            ],"current":0}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, duplicate_ids.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(collection_value(handle), round_tripped);

        // Removing a known source, then the same id is unknown.
        assert_eq!(ferrous_source_remove(handle, color_id), FERROUS_OK);
        assert!(find_item(&collection_value(handle), color_id).is_none());
        assert_eq!(ferrous_source_remove(handle, color_id), FERROUS_E_INVALID);

        // A hand-written collection without the private next_id counter still gets fresh,
        // non-conflicting ids from the FFI instead of reusing id 41 (or the reserved id 0).
        let low_counter = CString::new(
            r#"{"scenes":[{"name":"Manual","items":[{"id":41,"name":"one","source":{"kind":"color","bgra":[1,2,3,255],"width":1,"height":1},"visible":true,"transform":{"x":0,"y":0,"scale_x":1,"scale_y":1}}]}],"current":0}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, low_counter.as_ptr()),
            FERROUS_OK
        );
        let mut fresh_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, color.as_ptr(), &mut fresh_id),
            FERROUS_OK
        );
        assert_ne!(fresh_id, 0);
        assert_ne!(fresh_id, 41);
        assert_eq!(item_ids(&collection_value(handle), 0), vec![41, fresh_id]);
    }
}

/// M1 recovery: `ferrous_source_retry` is a request, not a state change. A healthy source accepts
/// it as a no-op (`FERROUS_OK`), an unknown id is rejected with a message naming the id, and a
/// null handle is rejected like the neighbouring source calls.
///
/// The source calls report through `ferrous_engine_last_error` / `ferrous_last_error`; the
/// implemented ABI has no `FerrousError*` out-parameter, so there is no `err` pointer to null.
#[test]
fn source_retry_accepts_healthy_ids_and_names_unknown_ones() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let before = collection_value(handle);
        let id = before["scenes"][0]["items"][0]["id"]
            .as_u64()
            .expect("the default source id");

        // Healthy source: the engine records the request, the source's worker ignores it while it
        // is running, and the call still succeeds. This is the chosen semantics (a UI Retry button
        // need not poll `source_info` first).
        assert_eq!(ferrous_source_retry(handle, id), FERROUS_OK);
        assert_eq!(
            collection_value(handle),
            before,
            "a retry request never edits the collection"
        );

        // Null handle: same handling as `ferrous_source_set_visible` / `ferrous_source_info`.
        assert_eq!(ferrous_source_retry(ptr::null_mut(), id), FERROUS_E_INVALID);

        // Unknown id: INVALID, and the remembered message names the id.
        let unknown = id + 10_000;
        assert_eq!(ferrous_source_retry(handle, unknown), FERROUS_E_INVALID);
        let message = handle_error(handle);
        assert!(
            message.contains(&unknown.to_string()),
            "the message must name the id; got {message:?}"
        );
        assert_eq!(
            collection_value(handle),
            before,
            "an unknown id changes nothing"
        );
    }
}

/// A raw handle sent to the polling thread. `FerrousEngine` is documented `Send + Sync`; the
/// pointer is only used while the main test thread keeps the handle alive.
struct SendHandle(*mut FerrousEngine);
// SAFETY: the ABI handle is Send + Sync (asserted in the crate) and the join below orders the
// poller before `EngineHandle::drop`.
unsafe impl Send for SendHandle {}

impl SendHandle {
    /// Reads the pointer inside the closure's captured wrapper, keeping the whole `SendHandle`
    /// in the closure (a raw-pointer field alone is not `Send` under Rust 2021 capture rules).
    fn get(&self) -> *mut FerrousEngine {
        self.0
    }
}

/// A polling thread that is stopped and joined on drop, including when an assertion unwinds.
/// That ordering matters: the engine handle is destroyed only after every user of it is gone.
struct Poller {
    stop: Arc<AtomicBool>,
    polls: Arc<AtomicUsize>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Poller {
    fn start(handle: *mut FerrousEngine) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let polls = Arc::new(AtomicUsize::new(0));
        let thread_stop = Arc::clone(&stop);
        let thread_polls = Arc::clone(&polls);
        let handle = SendHandle(handle);
        let join = std::thread::spawn(move || {
            let handle = handle.get();
            while !thread_stop.load(Ordering::Relaxed) {
                let mut event = empty_event();
                // SAFETY: the handle is alive until this thread is joined (see `Drop`).
                let code = unsafe { ferrous_engine_poll_event(handle, &mut event) };
                assert!(code >= 0, "poll_event returned {code}");
                if code == 1 && !event.payload_json.is_null() {
                    // SAFETY: the event payload is Rust-owned.
                    unsafe { ferrous_string_free(event.payload_json) };
                }
                let mut status: *mut c_char = ptr::null_mut();
                // SAFETY: the handle is alive until this thread is joined.
                let code = unsafe { ferrous_engine_status_json(handle, &mut status) };
                assert_eq!(code, FERROUS_OK);
                if !status.is_null() {
                    // SAFETY: Rust-owned string.
                    unsafe { ferrous_string_free(status) };
                }
                thread_polls.fetch_add(1, Ordering::Relaxed);
                std::thread::yield_now();
            }
        });
        // Wait for the first poll before the caller starts mutating. Otherwise a loaded machine can
        // run the mutation loop and `finish()` before this thread is scheduled at all, and the
        // liveness assertion fails for a scheduler reason, not a concurrency one.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while polls.load(Ordering::Relaxed) == 0 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        Self {
            stop,
            polls,
            join: Some(join),
        }
    }

    /// Stops the thread, joins it, and returns how many poll iterations it completed.
    fn finish(mut self) -> usize {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            join.join().expect("poller thread");
        }
        self.polls.load(Ordering::Relaxed)
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[test]
fn concurrent_poll_and_status_during_mutations() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let poller = Poller::start(handle);

        let name = CString::new("Concurrent").unwrap();
        let source = CString::new(
            r#"{"name":"Concurrent color","source":{"kind":"color","bgra":[0,255,0,255],"width":8,"height":8}}"#,
        )
        .unwrap();
        let update = CString::new(r#"{"transform":{"opacity":0.25}}"#).unwrap();
        for round in 0..32u32 {
            let mut scene = 0u32;
            assert_eq!(
                ferrous_scene_add(handle, name.as_ptr(), &mut scene),
                FERROUS_OK
            );
            let mut id = 0u64;
            assert_eq!(
                ferrous_source_add_json(handle, 0, source.as_ptr(), &mut id),
                FERROUS_OK
            );
            assert_eq!(
                ferrous_source_set_visible(handle, id, (round % 2) as u8),
                FERROUS_OK
            );
            assert_eq!(
                ferrous_source_update_json(handle, id, update.as_ptr()),
                FERROUS_OK
            );
            assert_eq!(ferrous_source_move(handle, id, scene, 0), FERROUS_OK);
            assert_eq!(ferrous_scene_set_current(handle, scene), FERROUS_OK);
            assert_eq!(ferrous_scene_move(handle, scene, 0), FERROUS_OK);
            assert_eq!(ferrous_source_remove(handle, id), FERROUS_OK);
            assert_eq!(ferrous_scene_remove(handle, 0), FERROUS_OK);
        }

        let polls = poller.finish();
        assert!(polls > 0, "the poller made progress");
        assert_eq!(ferrous_engine_scene_count(handle), 1);
    }
}

// ---------------------------------------------------------------------------
// Shared preview
// ---------------------------------------------------------------------------

fn empty_shared_preview() -> FerrousSharedPreview {
    FerrousSharedPreview {
        struct_size: std::mem::size_of::<FerrousSharedPreview>() as u32,
        width: 0,
        height: 0,
        format: 0,
        ring_size: 0,
        consumer_index: 0,
        consumers: 0,
        slot: 0,
        generation: 0,
        texture_handle: ptr::null_mut(),
        fence_handle: ptr::null_mut(),
        adapter_luid: 0,
        signal_value: 0,
        free_value: 0,
        serial: 0,
    }
}

fn shared_config(format: u32) -> FerrousSharedPreviewConfig {
    FerrousSharedPreviewConfig {
        struct_size: std::mem::size_of::<FerrousSharedPreviewConfig>() as u32,
        width: 0,
        height: 0,
        format,
        max_fps: 0,
        consumers: 1,
    }
}

#[test]
fn shared_preview_null_and_malformed_arguments_are_rejected() {
    unsafe {
        let config = shared_config(FERROUS_PREVIEW_FORMAT_BGRA8);
        let mut preview = empty_shared_preview();
        assert_eq!(
            ferrous_preview_shared_enable(ptr::null_mut(), &config),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_enable(ptr::null_mut(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_acquire(ptr::null_mut(), &mut preview),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_release(ptr::null_mut(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_supported(ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_disable(ptr::null_mut()),
            FERROUS_E_INVALID
        );

        // A too-small struct_size is refused instead of reading past the caller's storage.
        let mut small = shared_config(FERROUS_PREVIEW_FORMAT_BGRA8);
        small.struct_size = 1;
        assert_eq!(
            ferrous_preview_shared_enable(ptr::null_mut(), &small),
            FERROUS_E_INVALID
        );
    }
}

#[test]
fn shared_preview_enable_acquire_release_and_disable() {
    let _lock = engine_lock();
    let handle = EngineHandle::create_without_audio();
    let ptr = handle.ptr();
    assert!(!ptr.is_null(), "engine create returned null");

    unsafe {
        // The support query is 1 or 0 on a live handle (never negative).
        let supported = ferrous_preview_shared_supported(ptr);
        assert!(
            supported == 0 || supported == 1,
            "unexpected support code {supported}"
        );

        // Unsupported format and malformed size fail before any work is queued.
        let mut preview = empty_shared_preview();
        preview.struct_size = 1;
        assert_eq!(
            ferrous_preview_shared_acquire(ptr, &mut preview),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_enable(ptr, &shared_config(FERROUS_PREVIEW_FORMAT_RGBA16F)),
            FERROUS_E_UNSUPPORTED
        );
        assert_eq!(
            ferrous_preview_shared_enable(ptr, &shared_config(99)),
            FERROUS_E_INVALID
        );

        let enabled =
            ferrous_preview_shared_enable(ptr, &shared_config(FERROUS_PREVIEW_FORMAT_BGRA8));
        assert!(
            enabled == FERROUS_OK || enabled == FERROUS_E_UNSUPPORTED,
            "unexpected enable code {enabled}"
        );

        if enabled == FERROUS_OK {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut acquired = None;
            loop {
                let mut out = empty_shared_preview();
                match ferrous_preview_shared_acquire(ptr, &mut out) {
                    FERROUS_OK => {
                        acquired = Some(out);
                        break;
                    }
                    FERROUS_E_UNSUPPORTED => break,
                    FERROUS_E_AGAIN | FERROUS_E_BUSY => {}
                    code => panic!("unexpected acquire code {code}"),
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for the shared preview ring"
                );
                std::thread::sleep(Duration::from_millis(20));
            }

            if let Some(out) = acquired {
                assert_eq!(
                    out.struct_size as usize,
                    std::mem::size_of::<FerrousSharedPreview>()
                );
                assert_eq!(out.format, FERROUS_PREVIEW_FORMAT_BGRA8);
                assert_eq!(out.ring_size, 3);
                assert!(out.slot < out.ring_size);
                assert!(out.width > 0 && out.height > 0);
                assert!(out.generation >= 1);
                assert!(out.signal_value >= 1);
                assert_eq!(out.free_value, out.signal_value + 1);
                assert!(!out.texture_handle.is_null());
                assert!(!out.fence_handle.is_null());
                assert_eq!(
                    ferrous_preview_shared_release(ptr, out.generation),
                    FERROUS_OK
                );
                // Releasing the same generation twice is an error, not a double decrement.
                assert_eq!(
                    ferrous_preview_shared_release(ptr, out.generation),
                    FERROUS_E_INVALID
                );
            }
        }

        assert_eq!(
            ferrous_preview_shared_release(ptr, u64::MAX),
            FERROUS_E_INVALID
        );
        let disabled = ferrous_preview_shared_disable(ptr);
        assert!(
            disabled == FERROUS_OK || disabled == FERROUS_E_BUSY,
            "unexpected disable code {disabled}"
        );
    }
}

#[test]
fn shared_preview_target_names_are_checked_before_any_work() {
    let _lock = engine_lock();
    let handle = EngineHandle::create_without_audio();
    let ptr = handle.ptr();
    assert!(!ptr.is_null(), "engine create returned null");

    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let program = CString::new("program").unwrap();
        let preview = CString::new("preview").unwrap();
        let vertical = CString::new("vertical").unwrap();
        let bogus = CString::new("preview2").unwrap();
        let config = shared_config(FERROUS_PREVIEW_FORMAT_BGRA8);

        // Nulls are invalid, and a refused call writes nothing.
        let mut out = empty_shared_preview();
        assert_eq!(
            ferrous_preview_shared_enable_target(ptr::null_mut(), program.as_ptr(), &config),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_enable_target(ptr, ptr::null(), &config),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_enable_target(ptr, program.as_ptr(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_acquire_target(ptr::null_mut(), program.as_ptr(), &mut out),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_acquire_target(ptr, ptr::null(), &mut out),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_disable_target(ptr::null_mut(), program.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_preview_shared_disable_target(ptr, ptr::null()),
            FERROUS_E_INVALID
        );

        // "vertical" is a real target name now (the vertical renderer's program ring). On an engine
        // without shared-preview support it may still be unsupported - but never "unknown", and the
        // error must not claim the target does not exist any more.
        let vertical_enable = ferrous_preview_shared_enable_target(ptr, vertical.as_ptr(), &config);
        assert_ne!(
            vertical_enable, FERROUS_E_INVALID,
            "'vertical' is a known target name"
        );
        if vertical_enable == FERROUS_E_UNSUPPORTED {
            assert!(
                !handle_error(ptr).contains("no shared target"),
                "vertical is a target now: {}",
                handle_error(ptr)
            );
        }
        // A name that is not a target at all is invalid, and named.
        assert_eq!(
            ferrous_preview_shared_enable_target(ptr, bogus.as_ptr(), &config),
            FERROUS_E_INVALID
        );
        let message = handle_error(ptr);
        assert!(
            message.contains("preview2"),
            "an unknown target is named: {message}"
        );
        assert!(
            message.contains("program") && message.contains("preview"),
            "the message lists the valid names: {message}"
        );

        // The preview target is the one studio mode holds. On a machine with no compositor both
        // calls report unsupported; either way the codes are the documented ones.
        let enabled = ferrous_preview_shared_enable_target(ptr, preview.as_ptr(), &config);
        assert!(
            enabled == FERROUS_OK || enabled == FERROUS_E_UNSUPPORTED,
            "unexpected enable code {enabled}"
        );
        if enabled == FERROUS_OK {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut acquired = None;
            loop {
                let mut candidate = empty_shared_preview();
                match ferrous_preview_shared_acquire_target(ptr, preview.as_ptr(), &mut candidate) {
                    FERROUS_OK => {
                        acquired = Some(candidate);
                        break;
                    }
                    FERROUS_E_UNSUPPORTED => break,
                    FERROUS_E_AGAIN | FERROUS_E_BUSY => {}
                    code => panic!("unexpected acquire_target code {code}"),
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for the preview ring"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            if let Some(out) = acquired {
                assert_eq!(out.format, FERROUS_PREVIEW_FORMAT_BGRA8);
                assert_eq!(out.ring_size, 3);
                // The config's `consumers` is carried through: at N = 1 this is the old protocol.
                assert_eq!(out.consumers, 1);
                assert_eq!(out.consumer_index, 0);
                assert_eq!(out.free_value, out.signal_value + 1);
                assert!(!out.texture_handle.is_null());
                assert!(!out.fence_handle.is_null());
                assert_eq!(
                    ferrous_preview_shared_release(ptr, out.generation),
                    FERROUS_OK
                );
                // The generation is the preview ring's own, so releasing it twice is an error.
                assert_eq!(
                    ferrous_preview_shared_release(ptr, out.generation),
                    FERROUS_E_INVALID
                );
            }
            let disabled = ferrous_preview_shared_disable_target(ptr, preview.as_ptr());
            assert!(
                disabled == FERROUS_OK || disabled == FERROUS_E_BUSY,
                "unexpected disable_target code {disabled}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Outputs (recording / streaming / replay / virtual camera)
// ---------------------------------------------------------------------------

static TEMP_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

/// A test-owned directory removed on drop, including any recording the CPU encoder produced.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ferrous-ffi-{label}-{}-{}",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads the whole settings object through the ABI.
unsafe fn settings_value(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut out: *mut c_char = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_engine_settings_json(handle, &mut out) },
        FERROUS_OK
    );
    // SAFETY: `take_string` frees the Rust-owned string.
    serde_json::from_str(&unsafe { take_string(out) }).expect("settings JSON")
}

/// Reads the output snapshot through the ABI.
unsafe fn outputs_value(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut out: *mut c_char = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_outputs_get_json(handle, &mut out) },
        FERROUS_OK
    );
    // SAFETY: `take_string` frees the Rust-owned string.
    serde_json::from_str(&unsafe { take_string(out) }).expect("outputs JSON")
}

/// The handle's last error, for asserting the message a failed call reported. The ABI returns 1
/// because an error has been recorded (0 would mean none).
unsafe fn handle_error(handle: *mut FerrousEngine) -> String {
    let mut out: *mut c_char = ptr::null_mut();
    assert_eq!(unsafe { ferrous_engine_last_error(handle, &mut out) }, 1);
    // SAFETY: `take_string` frees the Rust-owned string.
    unsafe { take_string(out) }
}

/// Asserts every key the Qt Controls panel reads exists in one output object.
fn assert_output_schema(output: &serde_json::Value) {
    for key in [
        "state",
        "active",
        "target",
        "path",
        "elapsed_secs",
        "frames",
        "frames_skipped",
        "bytes",
        "bitrate_kbps",
        "speed",
        "reconnecting",
        "connected",
        "error",
    ] {
        assert!(output.get(key).is_some(), "output object is missing {key}");
    }
}

#[test]
fn source_update_persists_filter_chains() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let color = CString::new(
            r#"{"name":"FilterTarget","source":{"kind":"color","bgra":[0,0,0,255],"width":64,"height":36},"visible":true}"#,
        )
        .unwrap();
        let mut id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, color.as_ptr(), &mut id),
            FERROUS_OK
        );
        assert_ne!(id, 0);

        // The shape the Qt Filters panel sends from `FiltersBridge::apply()`: both chains in one
        // item, each entry `{kind, enabled, <settings>}` as `ferrous-filters-ffi` serialises them.
        let patch = CString::new(
            r#"{"video_filters":[{"kind":"color_correction","enabled":true,"gamma":1.0,"contrast":1.0,"brightness":0.1,"saturation":1.0,"hue_shift":0.0,"opacity":1.0}],"audio_filters":[{"kind":"gain","enabled":true,"db":-3.0}]}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, id, patch.as_ptr()),
            FERROUS_OK
        );

        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the added source");
        assert_eq!(item["video_filters"].as_array().unwrap().len(), 1);
        assert_eq!(item["video_filters"][0]["kind"], "color_correction");
        assert_eq!(item["video_filters"][0]["enabled"], true);
        assert_eq!(item["audio_filters"][0]["kind"], "gain");
        assert_eq!(item["audio_filters"][0]["enabled"], true);

        // A patch that omits the filter keys (here a rename) leaves both chains untouched.
        let rename = CString::new(r#"{"name":"Renamed"}"#).unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, id, rename.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the renamed source");
        assert_eq!(item["name"], "Renamed");
        assert_eq!(item["video_filters"].as_array().unwrap().len(), 1);
        assert_eq!(item["video_filters"][0]["kind"], "color_correction");
        assert_eq!(item["audio_filters"].as_array().unwrap().len(), 1);
        assert_eq!(item["audio_filters"][0]["kind"], "gain");

        // A present key replaces the whole chain (no item-by-item merge), and `[]` clears it.
        let replace = CString::new(
            r#"{"video_filters":[{"kind":"scroll","enabled":false,"speed_x":10.0,"speed_y":0.0},{"kind":"chroma_key","enabled":true,"key_rgb":[0,255,0],"similarity":400,"smoothness":80,"spill":100}],"audio_filters":[]}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, id, replace.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the updated source");
        let video = item["video_filters"].as_array().expect("video chain");
        assert_eq!(video.len(), 2);
        assert_eq!(video[0]["kind"], "scroll");
        assert_eq!(video[0]["enabled"], false);
        assert_eq!(video[1]["kind"], "chroma_key");
        assert_eq!(video[1]["similarity"], 400);
        assert!(item["audio_filters"].as_array().unwrap().is_empty());
        let expected_video = video.clone();

        // The written chain is the shape the patch reads back, so re-applying the item's own
        // collection JSON (a full `SceneItem` object) is accepted and changes nothing.
        let round_trip = CString::new(item.to_string()).unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, id, round_trip.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the re-applied source");
        assert_eq!(
            item["video_filters"],
            serde_json::Value::Array(expected_video)
        );
        assert!(item["audio_filters"].as_array().unwrap().is_empty());
    }
}

#[test]
fn source_add_accepts_the_same_filter_chains() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // Adding a copy of a source (duplicate) carries its chains, so add and update accept the
        // same item JSON.
        let item = CString::new(
            r#"{"name":"WithFilters","source":{"kind":"color","bgra":[0,0,255,255],"width":16,"height":9},"video_filters":[{"kind":"scroll","enabled":false,"speed_x":5.0,"speed_y":0.0}],"audio_filters":[{"kind":"limiter","enabled":true,"threshold_db":-6.0,"release_ms":60.0}]}"#,
        )
        .unwrap();
        let mut id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, item.as_ptr(), &mut id),
            FERROUS_OK
        );

        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the added source");
        assert_eq!(item["video_filters"][0]["kind"], "scroll");
        assert_eq!(item["video_filters"][0]["enabled"], false);
        assert_eq!(item["video_filters"][0]["speed_x"], 5.0);
        assert_eq!(item["audio_filters"][0]["kind"], "limiter");
        assert_eq!(item["audio_filters"][0]["threshold_db"], -6.0);
    }
}

#[test]
fn loudness_reads_are_bounded_and_report_a_clock() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_with_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let mut reading = FerrousAudioLoudness {
            struct_size: std::mem::size_of::<FerrousAudioLoudness>() as u32,
            ..Default::default()
        };
        assert_eq!(
            ferrous_audio_master_loudness(handle, &mut reading),
            FERROUS_OK
        );
        assert_eq!(
            reading.struct_size as usize,
            std::mem::size_of::<FerrousAudioLoudness>()
        );
        assert_eq!(ferrous_audio_loudness(handle, 0, &mut reading), FERROUS_OK);
        assert_eq!(
            ferrous_audio_loudness(handle, 6, &mut reading),
            FERROUS_E_INVALID,
            "a track index at the limit is rejected"
        );
        let mut clock = 0u64;
        assert_eq!(
            ferrous_audio_loudness_clock_ms(handle, &mut clock),
            FERROUS_OK
        );
        assert_eq!(ferrous_audio_loudness_reset(handle), FERROUS_OK);
        assert_eq!(
            ferrous_audio_master_loudness(ptr::null_mut(), &mut reading),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_loudness_clock_ms(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
    }
}
#[test]
fn stats_json_reports_pipeline_counters_and_rejects_null_arguments() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_engine_stats_json(ptr::null_mut(), &mut out),
            FERROUS_E_INVALID
        );
        assert!(out.is_null(), "a rejected call must not write a string");

        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        assert_eq!(
            ferrous_engine_stats_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );

        let mut stats: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_engine_stats_json(handle, &mut stats), FERROUS_OK);
        let text = take_string(stats);
        let json: serde_json::Value = serde_json::from_str(&text).expect("stats JSON parses");
        assert_eq!(json["state"], "running");
        assert_eq!(json["ready"], true);
        assert!(json["renderer"].is_string(), "renderer must be a string");
        assert!(json["fps"].is_number(), "fps must be a number");
        assert!(json["frames"].is_number(), "frames must be a number");
        assert!(
            json["gpu_timestamps"].is_boolean(),
            "gpu_timestamps must be a flag"
        );
        assert!(
            json["destinations"].is_array(),
            "destinations must be a list"
        );
        // M2 stage 4 is additive: every key the docks already read is still present.
        for key in [
            "version",
            "abi_version",
            "state",
            "ready",
            "renderer",
            "fps",
            "render_ms",
            "max_frame_ms",
            "gpu_timestamps",
            "gpu_ms",
            "encode_ms",
            "gpu_wait_ms",
            "gpu_stalls",
            "lagged_frames",
            "frames",
            "recording",
            "streaming",
            "recording_path",
            "scene_count",
            "current_scene",
            "destinations",
            "system",
            "pipeline",
        ] {
            assert!(json.get(key).is_some(), "stats.{key} must still be present");
        }
        assert!(json["fps"].is_number(), "fps must be a number");
        assert!(json["render_ms"].is_number(), "render_ms must be a number");
        assert!(
            json["lagged_frames"].is_number(),
            "lagged_frames must be a number"
        );
        // The device epoch/recovery object: all five keys, the documented types, and the startup
        // values on a healthy engine (no loss can be forced from this crate, so shape only).
        let gpu = &json["gpu"];
        assert!(gpu.is_object(), "gpu must be an object, got {gpu}");
        for key in ["epoch", "resets", "recovering", "cpu_fallback", "reason"] {
            assert!(gpu.get(key).is_some(), "gpu.{key} must be present");
        }
        assert_eq!(
            gpu.as_object().expect("gpu object").len(),
            5,
            "gpu carries exactly the five documented keys"
        );
        assert!(
            gpu["epoch"].as_u64().is_some_and(|epoch| epoch >= 1),
            "epoch starts at 1, got {}",
            gpu["epoch"]
        );
        assert!(gpu["resets"].is_u64(), "resets must be an unsigned integer");
        assert!(gpu["recovering"].is_boolean(), "recovering must be a flag");
        assert!(
            gpu["cpu_fallback"].is_boolean(),
            "cpu_fallback must be a flag"
        );
        assert!(
            gpu["reason"].is_null(),
            "a healthy engine has no loss reason, got {}",
            gpu["reason"]
        );
        let pipeline = &json["pipeline"];
        for key in [
            "compose_passes",
            "canvas_copies",
            "readbacks",
            "video_processor_blits",
            "encoder_sessions",
            "encoder_groups",
            "encoder_conversions",
            "vram_bytes",
            "damage_tile_frames",
            "compose_width",
            "compose_height",
        ] {
            assert!(
                pipeline[key].is_number(),
                "pipeline.{key} must be a number, got {}",
                pipeline[key]
            );
        }
    }
}

/// Reads and parses one `ferrous_engine_stats_json` sample.
unsafe fn stats_value(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut stats: *mut c_char = ptr::null_mut();
    // SAFETY: the handle is live and `stats` is writable.
    assert_eq!(
        unsafe { ferrous_engine_stats_json(handle, &mut stats) },
        FERROUS_OK
    );
    // SAFETY: the ABI returned a Rust-owned string, copied and freed by `take_string`.
    serde_json::from_str(&unsafe { take_string(stats) }).expect("stats JSON parses")
}

/// Enables a small program preview so the render thread actually composes (and therefore can
/// report GPU timestamps). Retries a short while for a transient `try_lock` miss.
unsafe fn enable_test_preview(handle: *mut FerrousEngine) {
    let config = FerrousPreviewConfig {
        struct_size: std::mem::size_of::<FerrousPreviewConfig>() as u32,
        width: 0,
        height: 0,
        main: 1,
        vertical: 0,
        max_fps: 30,
        width_px: 320,
        vertical_width_px: 0,
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        // SAFETY: the handle is live and `config` is a valid, initialised struct.
        let rc = unsafe { ferrous_preview_set_config(handle, &config) };
        if rc == FERROUS_OK {
            return;
        }
        assert_eq!(rc, FERROUS_E_BUSY, "preview config failed with {rc}");
        assert!(Instant::now() < deadline, "engine stayed busy");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn gpu_timestamps_toggle_gates_gpu_ms_and_reports_the_flag() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // Collection is off unless a stats consumer was enabled at process start
        // (`FERROUS_GPU_STATS`/`FERROUS_PERF_LOG`).
        let env_started = ["FERROUS_GPU_STATS", "FERROUS_PERF_LOG"]
            .iter()
            .any(|name| {
                std::env::var_os(name).is_some_and(|value| !value.is_empty() && value != "0")
            });
        assert_eq!(
            ferrous_engine_gpu_timestamps(handle),
            i32::from(env_started),
            "collection follows the startup env flag"
        );

        // Normalise to off so the rest of the test is deterministic on any machine.
        assert_eq!(ferrous_engine_set_gpu_timestamps(handle, 0), FERROUS_OK);
        assert_eq!(ferrous_engine_gpu_timestamps(handle), 0);
        let stats = stats_value(handle);
        assert_eq!(stats["gpu_timestamps"], false);
        assert!(
            stats["gpu_ms"].is_null(),
            "collection off must not report a GPU time"
        );

        // A composition is what produces a timestamp; with no preview/output the render thread
        // stays idle, so ask for a small program preview first.
        enable_test_preview(handle);
        assert_eq!(ferrous_engine_set_gpu_timestamps(handle, 1), FERROUS_OK);
        assert_eq!(ferrous_engine_gpu_timestamps(handle), 1);

        // The flag is immediate; the reading is published with the 1 Hz status block (and only
        // after a composed frame). A GPU-less/software compositor never produces one, so the
        // value is best-effort here: assert the flag, and only sanity-check a value that exists.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_ms = None;
        while Instant::now() < deadline {
            let stats = stats_value(handle);
            assert_eq!(stats["gpu_timestamps"], true);
            if let Some(ms) = stats["gpu_ms"].as_f64() {
                saw_ms = Some(ms);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(ms) = saw_ms {
            assert!(ms >= 0.0, "gpu_ms must not be negative: {ms}");
        }

        // Turning it off clears the reading again (the status block is published once a second,
        // so poll for the null rather than reading it immediately).
        assert_eq!(ferrous_engine_set_gpu_timestamps(handle, 0), FERROUS_OK);
        assert_eq!(ferrous_engine_gpu_timestamps(handle), 0);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let stats = stats_value(handle);
            assert_eq!(stats["gpu_timestamps"], false);
            if stats["gpu_ms"].is_null() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "gpu_ms was not cleared after collection was turned off"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn outputs_snapshot_reports_every_output_and_rejects_null_arguments() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let outputs = outputs_value(handle);
        assert_eq!(outputs["engine_state"], "running");
        assert!(outputs["link"].is_array());
        for name in ["record", "stream", "replay", "vcam"] {
            let output = &outputs[name];
            assert_output_schema(output);
            assert_eq!(output["state"], "stopped", "{name} should start stopped");
            assert_eq!(output["active"], false);
            assert!(output["error"].is_null());
            assert_eq!(output["frames"], 0);
        }
        // Every output reports a byte counter (0 until it writes something); the recording's is
        // its file size once it has a path.
        for name in ["record", "stream", "replay", "vcam"] {
            assert!(
                outputs[name]["bytes"].as_u64().is_some(),
                "{name} bytes must be a counter: {}",
                outputs[name]["bytes"]
            );
        }
        assert_eq!(outputs["record"]["bytes"], 0);
        assert_eq!(outputs["replay"]["bytes"], 0);

        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_outputs_get_json(ptr::null_mut(), &mut out),
            FERROUS_E_INVALID
        );
        assert!(out.is_null());
        assert_eq!(
            ferrous_outputs_get_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
    }
}

#[test]
fn link_receiver_quality_is_in_the_outputs_json_and_resets_by_id_or_name() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // A null handle or name is rejected without dereferencing anything.
        assert_eq!(
            ferrous_link_quality_reset(ptr::null_mut(), ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_link_quality_reset(handle, ptr::null()),
            FERROUS_E_INVALID
        );
        let empty = CString::new("").unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, empty.as_ptr()),
            FERROUS_E_INVALID
        );

        // An unknown source says so, and a source that is not a Link receiver says that instead.
        let unknown = CString::new("no such source").unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, unknown.as_ptr()),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains("no source named"),
            "{}",
            handle_error(handle)
        );

        let color = CString::new(
            r#"{"name":"Red","source":{"kind":"color","bgra":[0,0,255,255],"width":10,"height":20}}"#,
        )
        .unwrap();
        let mut color_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, color.as_ptr(), &mut color_id),
            FERROUS_OK
        );
        let color_name = CString::new("Red").unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, color_name.as_ptr()),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains("not a Ferrous Link receiver"),
            "{}",
            handle_error(handle)
        );

        // A hidden Link receiver never starts: it is a link receiver, but not running.
        let hidden = CString::new(
            r#"{"name":"Hidden PC","source":{"kind":"link_receiver","sender":"127.0.0.1:2","pin":""},"visible":false}"#,
        )
        .unwrap();
        let mut hidden_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, hidden.as_ptr(), &mut hidden_id),
            FERROUS_OK
        );
        let hidden_name = CString::new("Hidden PC").unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, hidden_name.as_ptr()),
            FERROUS_E_ENGINE
        );
        assert!(
            handle_error(handle).contains("not running"),
            "{}",
            handle_error(handle)
        );

        // A shown Link receiver starts (it is connecting to nothing here); once it is running it
        // appears in the `link` array with its serialized quality window.
        let link = CString::new(
            r#"{"name":"Gaming PC","source":{"kind":"link_receiver","sender":"127.0.0.1:1","pin":""}}"#,
        )
        .unwrap();
        let mut link_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, link.as_ptr(), &mut link_id),
            FERROUS_OK
        );
        let mut entry = None;
        for _ in 0..100 {
            let outputs = outputs_value(handle);
            entry = outputs["link"]
                .as_array()
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|e| e["role"] == "receiver" && e["source_id"] == link_id)
                })
                .cloned();
            if entry.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let entry = entry.expect("a running link receiver appears in the link array");
        assert_eq!(entry["name"], "Gaming PC");
        assert_eq!(entry["sender"], "127.0.0.1:1");
        assert_eq!(entry["receiver_quality"]["samples"], 0);
        for key in [
            "jitter_ms_p95",
            "jitter_ms_std",
            "loss_permille",
            "late_permille",
            "decode_p50_ms",
            "decode_p95_ms",
            "decode_p99_ms",
            "reordered",
            "window_ms",
            "samples",
            "displayed",
            "decodes",
        ] {
            assert!(
                entry["receiver_quality"].get(key).is_some(),
                "receiver_quality is missing {key}"
            );
        }

        // Reset by id and by name both reach the running receiver.
        let id_text = CString::new(link_id.to_string()).unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, id_text.as_ptr()),
            FERROUS_OK
        );
        let name = CString::new("gaming pc").unwrap();
        assert_eq!(
            ferrous_link_quality_reset(handle, name.as_ptr()),
            FERROUS_OK
        );

        // The snapshot stays additive: every key it had before is still there.
        let outputs = outputs_value(handle);
        for key in ["engine_state", "record", "stream", "replay", "vcam", "link"] {
            assert!(outputs.get(key).is_some(), "missing {key}");
        }
        assert_output_schema(&outputs["record"]);
    }
}

#[test]
fn recording_start_stop_completes_with_events_and_is_idempotent() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let temp = TempDir::new("record");

        // Point recordings at a test-owned directory. The default encoder is libx264, so this
        // exercises the CPU path when no hardware encoder is available.
        let mut settings = settings_value(handle);
        settings["record"]["folder"] =
            serde_json::Value::String(temp.path().to_string_lossy().into_owned());
        let settings = CString::new(settings.to_string()).unwrap();
        assert_eq!(
            ferrous_engine_apply_settings(handle, settings.as_ptr()),
            FERROUS_OK
        );

        let mut path: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_record_start(handle, &mut path), FERROUS_OK);
        // The start is asynchronous: the path is not known until the worker has run.
        assert!(path.is_null(), "the async start cannot return a path yet");
        // A second start while the first is queued is refused precisely.
        assert_eq!(
            ferrous_record_start(handle, ptr::null_mut()),
            FERROUS_E_BUSY
        );

        let started = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(started.subject_id, FERROUS_OUTPUT_RECORD);
        let payload = take_event_payload(&started).expect("output event payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["kind"], "output_started");
        assert_eq!(payload["output"], "record");
        assert!(
            payload["path"].is_string(),
            "started payload must carry the recording path: {payload}"
        );

        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["record"]["state"], "running");
        assert_eq!(snapshot["record"]["active"], true);
        assert_eq!(snapshot["record"]["path"], payload["path"]);
        assert_eq!(snapshot["record"]["target"], payload["path"]);
        assert!(snapshot["record"]["elapsed_secs"].as_f64().unwrap() >= 0.0);
        assert!(snapshot["record"]["frames"].as_u64().is_some());

        ferrous_record_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(stopped.subject_id, FERROUS_OUTPUT_RECORD);
        assert_eq!(
            stopped.kind, FERROUS_EV_OUTPUT_STOPPED,
            "output stop failed"
        );
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI. The test is one outer unsafe block.
            ferrous_string_free(stopped.payload_json);
        }
        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["record"]["state"], "stopped");
        assert_eq!(snapshot["record"]["active"], false);
        assert!(snapshot["record"]["error"].is_null());

        // Stopping an already-stopped output is a no-op, not an error and not a second event.
        ferrous_record_stop(handle);
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if let Some(event) = poll_event(handle) {
                assert_ne!(
                    event.kind, FERROUS_EV_OUTPUT_STOPPED,
                    "a second stop must not emit another completion event"
                );
                if !event.payload_json.is_null() {
                    // SAFETY: not freed yet and came from this ABI.
                    ferrous_string_free(event.payload_json);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn stream_json_validation_and_failure_completion_follow_the_contract() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // Null and malformed session JSON change nothing.
        assert_eq!(ferrous_stream_start(handle, ptr::null()), FERROUS_E_INVALID);
        let malformed = CString::new("not json").unwrap();
        assert_eq!(
            ferrous_stream_start(handle, malformed.as_ptr()),
            FERROUS_E_INVALID
        );
        let wrong_shape = CString::new(r#"{"main":"rtmp://host/app"}"#).unwrap();
        assert_eq!(
            ferrous_stream_start(handle, wrong_shape.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(outputs_value(handle)["stream"]["state"], "stopped");

        // Make "use the saved settings" deterministic: no server and no extra destinations.
        let mut settings = settings_value(handle);
        settings["stream"]["server"] = serde_json::Value::String(String::new());
        settings["stream"]["key"] = serde_json::Value::String(String::new());
        settings["destinations"] = serde_json::Value::Array(Vec::new());
        let settings = CString::new(settings.to_string()).unwrap();
        assert_eq!(
            ferrous_engine_apply_settings(handle, settings.as_ptr()),
            FERROUS_OK
        );

        // `{}` means "use the saved settings". They have no server in this test, so the queued
        // start completes with a precise failure instead of leaving a phantom output running.
        let empty = CString::new("{}").unwrap();
        assert_eq!(ferrous_stream_start(handle, empty.as_ptr()), FERROUS_OK);
        assert_eq!(ferrous_stream_start(handle, empty.as_ptr()), FERROUS_E_BUSY);

        let failed = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(20),
        );
        assert_eq!(failed.subject_id, FERROUS_OUTPUT_STREAM);
        assert_eq!(failed.kind, FERROUS_EV_OUTPUT_FAILED);
        assert_ne!(failed.code, FERROUS_OK);
        let payload = take_event_payload(&failed).expect("failure payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["kind"], "output_failed");
        assert_eq!(payload["output"], "stream");
        assert_eq!(payload["phase"], "start");
        assert!(payload["message"].as_str().is_some_and(|m| !m.is_empty()));

        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["stream"]["state"], "failed");
        assert!(snapshot["stream"]["error"].is_string());

        // A stop from `failed` clears the slot and still completes on the event timer.
        ferrous_stream_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED],
            Duration::from_secs(10),
        );
        assert_eq!(stopped.subject_id, FERROUS_OUTPUT_STREAM);
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(stopped.payload_json);
        }
        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["stream"]["state"], "stopped");
        assert!(snapshot["stream"]["error"].is_null());

        // Saving a replay buffer that is not running is an engine error with no path.
        let mut path: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_replay_save(handle, &mut path), FERROUS_E_ENGINE);
        assert!(path.is_null());
    }
}

// ---------------------------------------------------------------------------------------------
// Audio mixer: solo, master fader and runtime device switching.

/// Reads the mixer's slow state (the non-destructive JSON).
unsafe fn audio_state(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut out: *mut c_char = ptr::null_mut();
    // SAFETY: the handle is live and `out` is writable.
    assert_eq!(
        unsafe { ferrous_audio_state_json(handle, &mut out) },
        FERROUS_OK
    );
    // SAFETY: the ABI returned an owned NUL-terminated string.
    let json = unsafe { take_string(out) };
    serde_json::from_str(&json).expect("audio state JSON")
}

/// One channel row of [`audio_state`] by id.
fn audio_state_channel<'a>(state: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    state["channels"]
        .as_array()
        .expect("channels")
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no audio channel {id}"))
}

/// The last error recorded on this thread. The mixer calls report there (like every other cheap
/// call); `ferrous_engine_last_error` only carries engine-level remembered failures.
fn audio_error() -> String {
    let mut buffer = [0 as c_char; 512];
    // SAFETY: writable for `buffer.len()` bytes.
    let written = unsafe { ferrous_last_error(buffer.as_mut_ptr(), buffer.len()) };
    assert!(written > 0, "expected an error message");
    // SAFETY: `ferrous_last_error` NUL-terminated the buffer it just wrote.
    unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_str()
        .expect("UTF-8 error")
        .to_owned()
}

fn audio_channel_text<const N: usize>(a: &[c_char; N]) -> String {
    let bytes: Vec<u8> = a
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8(bytes).expect("ASCII channel id")
}

/// One channel by id through `ferrous_audio_get` (non-destructive).
unsafe fn audio_channel(handle: *mut FerrousEngine, id: &str) -> FerrousAudioChannel {
    let count = unsafe { ferrous_audio_count(handle) };
    for index in 0..count {
        let mut channel = FerrousAudioChannel {
            struct_size: std::mem::size_of::<FerrousAudioChannel>() as u32,
            tracks: 0,
            delay_ms: 0,
            volume: 0.0,
            peak: 0.0,
            kind: 0,
            muted: 0,
            active: 0,
            monitor: 0,
            id: [0; FERROUS_AUDIO_ID_LEN],
            name: [0; FERROUS_AUDIO_NAME_LEN],
        };
        // SAFETY: writable for one FerrousAudioChannel.
        assert_eq!(
            unsafe { ferrous_audio_get(handle, index, &mut channel) },
            FERROUS_OK
        );
        if audio_channel_text(&channel.id) == id {
            return channel;
        }
    }
    panic!("no audio channel {id}");
}

#[test]
fn audio_solo_and_master_volume_round_trip_and_never_break_state() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_with_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let desktop = CString::new("desktop").unwrap();

        let before = audio_state(handle);
        assert_eq!(before["master_volume"], 1.0);
        let desktop_json = before["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .find(|c| c["id"] == "desktop")
            .expect("desktop channel");
        assert_eq!(desktop_json["solo"], false);

        // Solo on, off: it shows up in the state and leaves mute and the fader alone.
        assert_eq!(
            ferrous_audio_set_muted(handle, desktop.as_ptr(), 1),
            FERROUS_OK
        );
        assert_eq!(
            ferrous_audio_set_solo(handle, desktop.as_ptr(), 1),
            FERROUS_OK
        );
        let soloed = audio_state(handle);
        let desktop_json = soloed["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .find(|c| c["id"] == "desktop")
            .expect("desktop channel");
        assert_eq!(desktop_json["solo"], true);
        assert_eq!(desktop_json["muted"], true, "solo must not unmute");
        assert_eq!(
            audio_channel(handle, "desktop").muted,
            1,
            "solo must not change the mute state"
        );

        assert_eq!(
            ferrous_audio_set_solo(handle, desktop.as_ptr(), 0),
            FERROUS_OK
        );
        assert_eq!(
            ferrous_audio_set_muted(handle, desktop.as_ptr(), 0),
            FERROUS_OK
        );
        let cleared = audio_state(handle);
        assert!(cleared["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .all(|c| c["solo"] == false));

        // The master fader clamps like a channel fader; NaN is refused and changes nothing.
        assert_eq!(ferrous_audio_set_master_volume(handle, 0.5), FERROUS_OK);
        assert_eq!(audio_state(handle)["master_volume"], 0.5);
        assert_eq!(ferrous_audio_set_master_volume(handle, 9.0), FERROUS_OK);
        assert_eq!(audio_state(handle)["master_volume"], 2.0);
        assert_eq!(
            ferrous_audio_set_master_volume(handle, f32::NAN),
            FERROUS_E_INVALID
        );
        assert_eq!(audio_state(handle)["master_volume"], 2.0);

        // Unknown ids are rejected and change nothing.
        let nope = CString::new("no-such-channel").unwrap();
        assert_eq!(
            ferrous_audio_set_solo(handle, nope.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_solo(handle, ptr::null(), 1),
            FERROUS_E_INVALID
        );
        assert!(audio_state(handle)["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .all(|c| c["solo"] == false));

        // Null handles are refused, never dereferenced.
        assert_eq!(
            ferrous_audio_set_solo(ptr::null_mut(), desktop.as_ptr(), 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_master_volume(ptr::null_mut(), 1.0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_device(
                ptr::null_mut(),
                FERROUS_AUDIO_DEVICE_OUTPUT,
                desktop.as_ptr()
            ),
            FERROUS_E_INVALID
        );
    }
}

/// A channel's balance travels in the slow state JSON (not in the pinned `FerrousAudioChannel`
/// struct): centred by default, clamped by the live setter, NaN and unknown ids refused.
#[test]
fn audio_balance_is_reported_and_clamped_without_breaking_state() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_with_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let desktop = CString::new("desktop").unwrap();

        let before = audio_state(handle);
        assert_eq!(audio_state_channel(&before, "desktop")["balance"], 0.0);

        // The live setter clamps like the fader (no boost, no sign flip) and is reported.
        assert_eq!(
            ferrous_audio_set_balance(handle, desktop.as_ptr(), -0.5),
            FERROUS_OK
        );
        assert_eq!(
            audio_state_channel(&audio_state(handle), "desktop")["balance"],
            -0.5
        );
        assert_eq!(
            ferrous_audio_set_balance(handle, desktop.as_ptr(), 9.0),
            FERROUS_OK
        );
        assert_eq!(
            audio_state_channel(&audio_state(handle), "desktop")["balance"],
            1.0
        );

        // NaN is refused and changes nothing; an unknown id is invalid too.
        assert_eq!(
            ferrous_audio_set_balance(handle, desktop.as_ptr(), f32::NAN),
            FERROUS_E_INVALID
        );
        assert!(!audio_error().is_empty(), "the refusal says why");
        assert_eq!(
            audio_state_channel(&audio_state(handle), "desktop")["balance"],
            1.0
        );
        let nope = CString::new("no-such-channel").unwrap();
        assert_eq!(
            ferrous_audio_set_balance(handle, nope.as_ptr(), 0.0),
            FERROUS_E_INVALID
        );

        // Nulls are refused, never dereferenced.
        assert_eq!(
            ferrous_audio_set_balance(ptr::null_mut(), desktop.as_ptr(), 0.0),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_audio_set_balance(handle, ptr::null(), 0.0),
            FERROUS_E_INVALID
        );
    }
}

#[test]
fn audio_device_switch_failure_keeps_the_previous_device_and_reports_it() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_with_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        let before = audio_state(handle)["selected_devices"].clone();
        // A name no OS reports: the open fails before anything is swapped.
        let missing = CString::new("ferrous-test-no-such-device").unwrap();
        for kind in [FERROUS_AUDIO_DEVICE_INPUT, FERROUS_AUDIO_DEVICE_OUTPUT] {
            assert_eq!(
                ferrous_audio_set_device(handle, kind, missing.as_ptr()),
                FERROUS_E_ENGINE
            );
            // The message says why, and what is still running (or that the channel is silent).
            let message = audio_error();
            assert!(
                message.contains("ferrous-test-no-such-device"),
                "message should name the device: {message}"
            );
            assert!(
                message.contains("still using") || message.contains("silent"),
                "message should say what happens next: {message}"
            );
            assert_eq!(
                audio_state(handle)["selected_devices"],
                before,
                "a failed switch must keep the previous device"
            );
        }

        // Only input (0) and output (1) exist.
        assert_eq!(
            ferrous_audio_set_device(handle, 2, CString::new("whatever").unwrap().as_ptr()),
            FERROUS_E_INVALID
        );
    }
}

// ---------------------------------------------------------------------------
// Output lifecycle: stop completion, cancellable starts, per-destination reports
// ---------------------------------------------------------------------------

/// Applies settings through the ABI and asserts they took.
unsafe fn apply(handle: *mut FerrousEngine, settings: serde_json::Value) {
    let settings = CString::new(settings.to_string()).unwrap();
    assert_eq!(
        unsafe { ferrous_engine_apply_settings(handle, settings.as_ptr()) },
        FERROUS_OK
    );
}

/// Polls the outputs snapshot until `name`'s `key` reaches `want` (or the deadline expires) and
/// returns the last snapshot seen.
unsafe fn wait_for_output(
    handle: *mut FerrousEngine,
    name: &str,
    key: &str,
    predicate: impl Fn(u64) -> bool,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let snapshot = unsafe { outputs_value(handle) };
        let value = snapshot[name][key].as_u64().unwrap_or(0);
        if predicate(value) || Instant::now() >= deadline {
            return snapshot;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Records, stops, and records again: the STOPPED event only arrives once the file on disk is
/// complete (its size matches `bytes`), and the second start is accepted at once and opens its own
/// file.
#[test]
fn recording_stop_finalises_the_file_before_the_next_start() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let temp = TempDir::new("record-cycle");
        let mut settings = settings_value(handle);
        settings["record"]["folder"] =
            serde_json::Value::String(temp.path().to_string_lossy().into_owned());
        apply(handle, settings);

        let mut first_path = String::new();
        for round in 0..2 {
            let started_at = Instant::now();
            assert_eq!(
                ferrous_record_start(handle, ptr::null_mut()),
                FERROUS_OK,
                "round {round}"
            );
            // Accepting a start never waits for FFmpeg or the encoder.
            assert!(
                started_at.elapsed() < Duration::from_secs(1),
                "a queued start must return immediately ({} ms)",
                started_at.elapsed().as_millis()
            );

            let started = wait_for_event(
                handle,
                &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
                Duration::from_secs(30),
            );
            assert_eq!(started.subject_id, FERROUS_OUTPUT_RECORD);
            assert_eq!(
                started.kind,
                FERROUS_EV_OUTPUT_STARTED,
                "round {round}: recording did not start: {:?}",
                take_event_payload(&started)
            );
            let payload = take_event_payload(&started).unwrap();
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            let path = payload["path"].as_str().expect("recording path").to_owned();
            assert!(!path.is_empty());
            if round == 1 {
                assert_ne!(path, first_path, "the second recording needs its own file");
            }
            first_path = path.clone();

            // Wait until frames have reached the muxer, so the file is not empty.
            let snapshot = wait_for_output(handle, "record", "bytes", |bytes| bytes > 0);
            assert_eq!(snapshot["record"]["state"], "running");
            assert!(
                snapshot["record"]["bytes"].as_u64().unwrap_or(0) > 0,
                "frames must reach the muxer: {snapshot}"
            );
            assert!(snapshot["record"]["frames"].as_u64().unwrap_or(0) > 0);

            std::thread::sleep(Duration::from_millis(400));
            ferrous_record_stop(handle);
            let stopped = wait_for_event(
                handle,
                &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
                Duration::from_secs(60),
            );
            assert_eq!(stopped.subject_id, FERROUS_OUTPUT_RECORD);
            assert_eq!(
                stopped.kind, FERROUS_EV_OUTPUT_STOPPED,
                "round {round}: stop failed"
            );
            let payload = take_event_payload(&stopped).expect("stopped payload");
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(payload["path"], path.as_str());
            assert!(payload["error"].is_null(), "clean stop: {payload}");

            // The event is the completion signal: by the time it is observed the file is closed and
            // its size on disk is final, and the event's bytes are that size.
            let on_disk = std::fs::metadata(&path)
                .unwrap_or_else(|error| panic!("round {round}: {path} after STOPPED: {error}"))
                .len();
            assert!(on_disk > 0, "round {round}: the recording is empty");
            assert_eq!(
                payload["bytes"].as_u64(),
                Some(on_disk),
                "round {round}: STOPPED must carry the flushed file size"
            );

            let snapshot = outputs_value(handle);
            assert_eq!(snapshot["record"]["state"], "stopped");
            assert_eq!(snapshot["record"]["bytes"].as_u64(), Some(on_disk));
        }
    }
}

/// Two engines in one process, one after the other: the first records and stops, then the second
/// records and stops.
///
/// Regression: the first capture thread's `RoUninitialize` used to tear down the process MTA and
/// unload `WinTypes.dll`, which hosts the activation factory the `windows` crate caches for
/// `ApiInformation`. The second engine's capture thread then called through that stale factory and
/// took an access violation in `is_cursor_settings_supported` (`0xC0000005`) before it could
/// publish a frame. The capture code now pins the MTA for the process.
#[test]
fn recording_works_in_a_second_engine_after_the_first_stops() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; each guard destroys its handle on drop.
    unsafe {
        for round in 0..2 {
            // A fresh engine per round; dropping the guard tears down its render thread, WGC
            // capture and output before the next engine is created.
            let engine = EngineHandle::create_without_audio();
            let handle = engine.ptr();
            assert!(!handle.is_null(), "round {round}: engine failed to start");
            let temp = TempDir::new(&format!("record-engine-{round}"));
            let mut settings = settings_value(handle);
            settings["record"]["folder"] =
                serde_json::Value::String(temp.path().to_string_lossy().into_owned());
            apply(handle, settings);

            assert_eq!(
                ferrous_record_start(handle, ptr::null_mut()),
                FERROUS_OK,
                "round {round}: a start must be accepted"
            );
            let started = wait_for_event(
                handle,
                &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
                Duration::from_secs(30),
            );
            let payload = take_event_payload(&started).expect("output event payload");
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(
                started.kind, FERROUS_EV_OUTPUT_STARTED,
                "round {round}: recording did not start: {payload}"
            );
            let path = payload["path"].as_str().expect("recording path").to_owned();

            // The crash happened while the capture session was being set up, so no frame ever
            // reached the muxer: require a running recording with real bytes before stopping.
            let snapshot = wait_for_output(handle, "record", "bytes", |bytes| bytes > 0);
            assert!(
                snapshot["record"]["bytes"].as_u64().unwrap_or(0) > 0,
                "round {round}: frames must reach the muxer: {snapshot}"
            );

            ferrous_record_stop(handle);
            let stopped = wait_for_event(
                handle,
                &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
                Duration::from_secs(60),
            );
            let payload = take_event_payload(&stopped).expect("stopped payload");
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(
                stopped.kind, FERROUS_EV_OUTPUT_STOPPED,
                "round {round}: stop failed: {payload}"
            );
            assert!(
                payload["error"].is_null(),
                "round {round}: clean stop: {payload}"
            );
            let on_disk = std::fs::metadata(&path)
                .unwrap_or_else(|error| panic!("round {round}: {path} after STOPPED: {error}"))
                .len();
            assert!(on_disk > 0, "round {round}: the recording is empty");
        }
    }
}

/// A stop accepted while the start is still in flight aborts the start instead of coalescing: one
/// completion event, state `stopped`, and no encoder left behind (a fresh start still works).
#[test]
fn stop_during_starting_aborts_with_one_completion() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let temp = TempDir::new("record-cancel");
        let mut settings = settings_value(handle);
        settings["record"]["folder"] =
            serde_json::Value::String(temp.path().to_string_lossy().into_owned());
        apply(handle, settings);

        assert_eq!(ferrous_record_start(handle, ptr::null_mut()), FERROUS_OK);
        // Stop on the same tick, while the worker is still starting.
        ferrous_record_stop(handle);

        let mut starts = 0;
        let mut stops = 0;
        let mut failures = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && (stops == 0 || starts > stops) {
            if let Some(event) = poll_event(handle) {
                match event.kind {
                    k if k == FERROUS_EV_OUTPUT_STARTED => starts += 1,
                    k if k == FERROUS_EV_OUTPUT_STOPPED => stops += 1,
                    k if k == FERROUS_EV_OUTPUT_FAILED => failures += 1,
                    _ => {}
                }
                if !event.payload_json.is_null() {
                    // SAFETY: not freed yet and came from this ABI.
                    ferrous_string_free(event.payload_json);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            stops, 1,
            "exactly one STOPPED (starts {starts}, failures {failures})"
        );
        assert!(starts <= 1, "at most one STARTED: {starts}");
        assert_eq!(failures, 0, "a cancelled start is not a failure");

        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["record"]["state"], "stopped");

        // No orphan encoder: the slot is free and a real recording still works.
        assert_eq!(ferrous_record_start(handle, ptr::null_mut()), FERROUS_OK);
        let started = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(
            started.kind, FERROUS_EV_OUTPUT_STARTED,
            "the cancelled start must leave nothing behind"
        );
        if !started.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(started.payload_json);
        }
        ferrous_record_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(60),
        );
        assert_eq!(stopped.kind, FERROUS_EV_OUTPUT_STOPPED);
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(stopped.payload_json);
        }
    }
}

/// A local TCP sink an FFmpeg stream destination can stay connected to. Returns the destination
/// URL (`stream_url` leaves it as-is when the key is empty) and the accept/drain thread.
fn tcp_stream_sink() -> (String, std::thread::JoinHandle<()>) {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a local sink");
    let port = listener.local_addr().expect("sink address").port();
    let join = std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 64 * 1024];
        // Drain until FFmpeg closes the connection (the stop), so its writes never block.
        while matches!(stream.read(&mut buf), Ok(read) if read > 0) {}
    });
    (format!("tcp://127.0.0.1:{port}"), join)
}

/// A stream with one deliberately bad destination: the good one stays live, the identical report
/// names the bad one, and the state is a partial success rather than a failure.
#[test]
fn stream_reports_each_destination_and_keeps_the_live_one() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let session = CString::new("{}").unwrap();

        // Nothing live: the failure names every destination, not just "the stream failed".
        let mut settings = settings_value(handle);
        settings["stream"]["server"] = serde_json::Value::String(String::new());
        settings["stream"]["key"] = serde_json::Value::String(String::new());
        settings["destinations"] = serde_json::json!([
            {"name": "Bad", "server": "", "key": "", "ask_each_time": true}
        ]);
        apply(handle, settings);
        assert_eq!(ferrous_stream_start(handle, session.as_ptr()), FERROUS_OK);
        let failed = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(20),
        );
        assert_eq!(failed.subject_id, FERROUS_OUTPUT_STREAM);
        assert_eq!(failed.kind, FERROUS_EV_OUTPUT_FAILED);
        let payload = take_event_payload(&failed).expect("failure payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let message = payload["message"].as_str().expect("failure message");
        assert!(message.contains("Bad"), "the report names it: {message}");
        assert!(
            message.contains("server URL and stream key"),
            "the report carries the reason: {message}"
        );
        assert_eq!(outputs_value(handle)["stream"]["state"], "failed");

        ferrous_stream_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED],
            Duration::from_secs(20),
        );
        assert_eq!(stopped.subject_id, FERROUS_OUTPUT_STREAM);
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(stopped.payload_json);
        }

        // One live destination plus one bad one.
        let (url, sink) = tcp_stream_sink();
        let mut settings = settings_value(handle);
        settings["destinations"] = serde_json::json!([
            {"name": "Good", "server": url, "key": ""},
            {"name": "Bad", "server": "", "key": "", "ask_each_time": true}
        ]);
        apply(handle, settings);
        assert_eq!(ferrous_stream_start(handle, session.as_ptr()), FERROUS_OK);
        let started = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(
            started.kind,
            FERROUS_EV_OUTPUT_STARTED,
            "one destination is live, so the start is a partial success: {:?}",
            take_event_payload(&started)
        );
        let payload = take_event_payload(&started).unwrap();
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        let warning = payload["warning"].as_str().expect("partial start warning");
        assert!(warning.contains("Bad"), "warning names it: {warning}");
        assert!(
            !warning.contains("Good"),
            "warning spares the live one: {warning}"
        );

        let snapshot = outputs_value(handle);
        assert_eq!(snapshot["stream"]["state"], "running");
        assert_eq!(snapshot["stream"]["active"], true);
        assert!(
            snapshot["stream"]["error"]
                .as_str()
                .is_some_and(|error| error.contains("Bad")),
            "the snapshot keeps the warning: {snapshot}"
        );
        assert!(
            snapshot["stream"]["bytes"].as_u64().is_some(),
            "the stream reports bytes"
        );

        // The connection is closed and flushed before STOPPED.
        ferrous_stream_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(60),
        );
        assert_eq!(stopped.kind, FERROUS_EV_OUTPUT_STOPPED);
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(stopped.payload_json);
        }
        assert_eq!(outputs_value(handle)["stream"]["state"], "stopped");
        sink.join().ok();
    }
}

/// The replay buffer reports the engine's own elapsed/frames/bytes (no FFI clock), and stopping it
/// completes only after the segment files are closed.
///
/// Unlike the other tests this one uses the engine's replay directory under the config dir
/// (`replay-<pid>`), because the engine has no setting for it; stopping removes it again.
#[test]
fn replay_reports_engine_counters_and_finalises_on_stop() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");
        let temp = TempDir::new("replay");
        let mut settings = settings_value(handle);
        settings["record"]["folder"] =
            serde_json::Value::String(temp.path().to_string_lossy().into_owned());
        apply(handle, settings);

        assert_eq!(ferrous_replay_start(handle), FERROUS_OK);
        let started = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(started.subject_id, FERROUS_OUTPUT_REPLAY);
        assert_eq!(
            started.kind,
            FERROUS_EV_OUTPUT_STARTED,
            "the replay buffer did not start: {:?}",
            take_event_payload(&started)
        );
        if !started.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(started.payload_json);
        }

        // Wait for the counters only the engine can provide: frames reach the muxer and the buffer
        // has been alive for over a second.
        let mut snapshot = outputs_value(handle);
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            snapshot = outputs_value(handle);
            let frames = snapshot["replay"]["frames"].as_u64().unwrap_or(0);
            let bytes = snapshot["replay"]["bytes"].as_u64().unwrap_or(0);
            let elapsed = snapshot["replay"]["elapsed_secs"].as_f64().unwrap_or(0.0);
            if frames > 0 && bytes > 0 && elapsed >= 1.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(snapshot["replay"]["state"], "running");
        assert!(
            snapshot["replay"]["frames"].as_u64().unwrap_or(0) > 0,
            "replay must report engine frames: {snapshot}"
        );
        assert!(
            snapshot["replay"]["bytes"].as_u64().unwrap_or(0) > 0,
            "replay must report engine bytes: {snapshot}"
        );
        assert!(
            snapshot["replay"]["elapsed_secs"].as_f64().unwrap_or(0.0) >= 1.0,
            "replay must report engine elapsed time: {snapshot}"
        );

        ferrous_replay_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(60),
        );
        assert_eq!(stopped.subject_id, FERROUS_OUTPUT_REPLAY);
        assert_eq!(stopped.kind, FERROUS_EV_OUTPUT_STOPPED);
        let payload = take_event_payload(&stopped).expect("stopped payload");
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert!(payload["error"].is_null(), "clean stop: {payload}");
        assert_eq!(outputs_value(handle)["replay"]["state"], "stopped");
    }
}

/// The virtual camera reports the engine's elapsed time and counters instead of the FFI's clock.
/// Frames and bytes only advance once a camera app opens the camera, which this test cannot assume;
/// the engine-side mapping is covered by `ferrous-engine`'s camera test.
#[test]
fn vcam_reports_engine_counters() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        assert_eq!(ferrous_vcam_start(handle), FERROUS_OK);
        let event = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_FAILED],
            Duration::from_secs(30),
        );
        assert_eq!(event.subject_id, FERROUS_OUTPUT_VCAM);
        let started = event.kind == FERROUS_EV_OUTPUT_STARTED;
        if !event.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(event.payload_json);
        }

        let snapshot = outputs_value(handle);
        if started {
            assert_eq!(snapshot["vcam"]["state"], "running");
            assert!(snapshot["vcam"]["elapsed_secs"].is_number());
            assert!(snapshot["vcam"]["frames"].as_u64().is_some());
            assert!(snapshot["vcam"]["bytes"].as_u64().is_some());
            std::thread::sleep(Duration::from_millis(700));
            let snapshot = outputs_value(handle);
            assert!(
                snapshot["vcam"]["elapsed_secs"].as_f64().unwrap_or(0.0) >= 0.5,
                "the camera must report engine elapsed time: {snapshot}"
            );
        } else {
            // No camera source installed on this machine: the failure is exact, and stop clears it.
            assert_eq!(snapshot["vcam"]["state"], "failed");
            assert!(snapshot["vcam"]["error"].is_string());
        }

        ferrous_vcam_stop(handle);
        let stopped = wait_for_event(
            handle,
            &[FERROUS_EV_OUTPUT_STOPPED],
            Duration::from_secs(30),
        );
        assert_eq!(stopped.subject_id, FERROUS_OUTPUT_VCAM);
        if !stopped.payload_json.is_null() {
            // SAFETY: not freed yet and came from this ABI.
            ferrous_string_free(stopped.payload_json);
        }
        assert_eq!(outputs_value(handle)["vcam"]["state"], "stopped");
    }
}

#[test]
fn capture_probe_rejects_null_handles_and_writes_nothing() {
    // SAFETY: plain ABI calls with null/valid pointers only.
    unsafe {
        for call in [
            ferrous_capture_monitors_json,
            ferrous_capture_windows_json,
            ferrous_capture_cameras_json,
            ferrous_source_kinds_json,
        ] {
            let mut out: *mut c_char = ptr::null_mut();
            assert_eq!(call(ptr::null_mut(), &mut out), FERROUS_E_INVALID);
            assert!(out.is_null(), "a rejected call must not allocate");
        }
    }
}

#[test]
fn capture_probe_and_source_catalog_reach_the_desktop() {
    let _serial = engine_lock();
    // SAFETY: the guard creates/destroys the handle exactly once; every out pointer is writable.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // ---- monitors: one entry per display, with geometry, DPI and a ready SourceConfig.
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_capture_monitors_json(handle, &mut out), FERROUS_OK);
        let monitors: serde_json::Value = serde_json::from_str(&take_string(out)).unwrap();
        let list = monitors["monitors"].as_array().expect("monitors array");
        assert_eq!(monitors["count"].as_u64(), Some(list.len() as u64));
        assert!(!list.is_empty(), "a desktop exists on this machine");
        for (index, monitor) in list.iter().enumerate() {
            assert_eq!(monitor["index"].as_u64(), Some(index as u64));
            assert!(monitor["id"].as_str().is_some_and(|id| !id.is_empty()));
            assert!(monitor["device_name"].as_str().is_some());
            assert!(monitor["friendly_name"].as_str().is_some());
            assert!(monitor["x"].as_i64().is_some());
            assert!(monitor["y"].as_i64().is_some());
            assert!(monitor["width"].as_u64().unwrap() > 0);
            assert!(monitor["height"].as_u64().unwrap() > 0);
            assert!(monitor["dpi"].as_u64().unwrap() >= 96);
            assert!(monitor["scale"].as_f64().unwrap() >= 1.0);
            assert!(monitor["primary"].is_boolean());
            assert!(monitor["refresh_hz"].as_u64().is_some());
            // Stable-identity tiers: path/LUID/target may be absent on a virtual display, but the
            // keys exist and a LUID is a string (an i64 does not survive JSON/JS).
            assert!(monitor["monitor_path"].is_string() || monitor["monitor_path"].is_null());
            assert!(monitor["adapter_luid"].is_string() || monitor["adapter_luid"].is_null());
            assert!(monitor["target_id"].as_u64().is_some() || monitor["target_id"].is_null());
            assert_eq!(monitor["source"]["kind"], "display_capture");
            assert_eq!(
                monitor["source"]["monitor_index"].as_u64(),
                Some(index as u64)
            );
            let display_id = monitor["source"]["display_id"].as_object();
            assert!(display_id.is_some(), "the ready source carries display_id");
            assert_eq!(
                display_id.unwrap()["device_name"].as_str(),
                monitor["device_name"].as_str()
            );
        }

        // ---- windows: bounded, capturable, with a title-based SourceConfig.
        assert_eq!(ferrous_capture_windows_json(handle, &mut out), FERROUS_OK);
        let windows: serde_json::Value = serde_json::from_str(&take_string(out)).unwrap();
        let list = windows["windows"].as_array().expect("windows array");
        assert_eq!(windows["count"].as_u64(), Some(list.len() as u64));
        assert_eq!(windows["limit"].as_u64(), Some(400));
        assert!(list.len() <= 400);
        assert!(windows["truncated"].is_boolean());
        // A quiet desktop legitimately has nothing capturable: cloaked (Settings), tool windows
        // (TextInputHost) and tray slivers are filtered out by design. The contract is the shape
        // below, not the presence of a window - asserting the latter makes this test depend on what
        // happens to be on screen, which is how it failed on a desktop with four visible windows and
        // none of them capturable.
        if list.is_empty() {
            eprintln!(
                "note: no capturable window on this desktop ({} top-level, all cloaked/tool/tray); \
                 shape checks only",
                ferrous_capture::list_windows().len()
            );
        }
        for window in list {
            let hwnd = window["hwnd"].as_str().expect("HWND string");
            assert!(hwnd.starts_with("0x"), "{hwnd}");
            assert!(!window["title"].as_str().unwrap().trim().is_empty());
            assert!(window["class"].is_string());
            assert!(window["process_id"].as_u64().is_some());
            assert!(window["process_name"].is_string());
            assert_eq!(window["capturable"], true);
            assert_eq!(window["source"]["kind"], "window_capture");
            assert_eq!(
                window["source"]["title_contains"],
                window["title"].as_str().unwrap()
            );
        }

        // ---- cameras: legitimately empty on many machines; when present, the id is the device.
        assert_eq!(ferrous_capture_cameras_json(handle, &mut out), FERROUS_OK);
        let cameras: serde_json::Value = serde_json::from_str(&take_string(out)).unwrap();
        let list = cameras["cameras"].as_array().expect("cameras array");
        assert_eq!(cameras["count"].as_u64(), Some(list.len() as u64));
        assert_eq!(cameras["limit"].as_u64(), Some(64));
        if list.is_empty() {
            eprintln!("no video capture devices on this machine; camera shape skipped");
        }
        for camera in list {
            let id = camera["id"].as_str().expect("camera id");
            assert!(!id.is_empty());
            assert!(camera["name"].is_string());
            assert!(!camera["key"].as_str().unwrap_or_default().is_empty());
            assert!(camera["index"].as_u64().is_some());
            assert!(camera["duplicate_name"].is_boolean());
            assert!(camera["device_path"].is_string() || camera["device_path"].is_null());
            assert_eq!(camera["source"]["kind"], "video_device");
            assert_eq!(camera["source"]["device"], id);
            assert_eq!(
                camera["source"]["device_path"].as_str(),
                camera["device_path"].as_str()
            );
            assert!(camera["source"]["resolution"].is_null());
        }
        let camera_keys: Vec<&str> = list
            .iter()
            .filter_map(|camera| camera["key"].as_str())
            .collect();
        let unique: std::collections::BTreeSet<&str> = camera_keys.iter().copied().collect();
        assert_eq!(
            camera_keys.len(),
            unique.len(),
            "two cameras must not share a row key"
        );

        // ---- source kinds: every variant the engine can create, with editor fields.
        assert_eq!(ferrous_source_kinds_json(handle, &mut out), FERROUS_OK);
        let kinds: serde_json::Value = serde_json::from_str(&take_string(out)).unwrap();
        let list = kinds["kinds"].as_array().expect("kinds array");
        assert_eq!(kinds["count"].as_u64(), Some(list.len() as u64));
        let ids: Vec<&str> = list
            .iter()
            .map(|kind| kind["kind"].as_str().expect("kind discriminator"))
            .collect();
        for always in [
            "image",
            "color",
            "test_pattern",
            "video_device",
            "media",
            "text",
            "scene",
            "clone",
            "browser",
            "link_receiver",
            "plugin",
            "obs_plugin",
        ] {
            assert!(ids.contains(&always), "{always} missing from {ids:?}");
        }
        if cfg!(windows) {
            for windows_only in [
                "display_capture",
                "dxgi_display_capture",
                "window_capture",
                "game_capture",
                "application_audio",
            ] {
                assert!(
                    ids.contains(&windows_only),
                    "{windows_only} missing from {ids:?}"
                );
            }
        }
        for kind in list {
            assert!(!kind["label"].as_str().unwrap().is_empty());
            assert_eq!(kind["default"]["kind"], kind["kind"]);
            assert!(
                kind["group"]
                    .as_str()
                    .is_some_and(|group| !group.is_empty()),
                "{} has no group",
                kind["kind"]
            );
            assert!(
                kind["group_label"]
                    .as_str()
                    .is_some_and(|title| !title.is_empty()),
                "{} has no group title",
                kind["kind"]
            );
            assert!(
                kind["help"].as_str().is_some_and(|help| !help.is_empty()),
                "{} has no help",
                kind["kind"]
            );
            assert!(kind["synthetic"].is_boolean());
            assert!(matches!(
                kind["creatable"].as_str(),
                Some("immediate") | Some("pick-first")
            ));
            assert!(kind["needs_pick"].is_array());
            let fields = kind["fields"].as_array().expect("fields array");
            // Engine-owned kinds (scene, clone, group) are produced by engine operations and carry
            // no editable fields; every kind a user creates from Add Source must have at least one.
            if !kind["engine_owned"].as_bool().unwrap_or(false) {
                assert!(!fields.is_empty(), "{} has no fields", kind["kind"]);
            }
            for field in fields {
                assert!(field["name"].as_str().is_some());
                assert!(field["label"].as_str().is_some());
                assert!(field["type"].as_str().is_some());
                assert!(field["address"].is_boolean() || field["address"].is_null());
                if field["type"] == "path" {
                    assert_eq!(field["source"], "files");
                    assert!(field["accept"].as_array().is_some());
                }
            }
        }

        // A live handle with no out buffer is invalid, not a panic.
        assert_eq!(
            ferrous_capture_monitors_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_capture_windows_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_capture_cameras_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_kinds_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
    }
}

// ---------------------------------------------------------------------------
// Per-source audio (DESIGN-AUDIO-PARITY slice 1)
// ---------------------------------------------------------------------------

/// Reads `ferrous_source_audio_json` as a parsed document.
unsafe fn source_audio_value(handle: *mut FerrousEngine) -> serde_json::Value {
    let mut out: *mut c_char = ptr::null_mut();
    assert_eq!(
        unsafe { ferrous_source_audio_json(handle, &mut out) },
        FERROUS_OK
    );
    // SAFETY: `take_string` frees the Rust-owned string.
    serde_json::from_str(&unsafe { take_string(out) }).expect("source audio JSON")
}

fn source_audio_row(document: &serde_json::Value, id: u64) -> Option<&serde_json::Value> {
    document["sources"]
        .as_array()?
        .iter()
        .find(|row| row["id"].as_u64() == Some(id))
}

#[test]
fn source_audio_patch_persists_round_trips_and_lists_stopped_sources() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // A hidden media source: audio-capable but not running (monitor off, so nothing keeps it
        // alive), so it has no mixer channel yet.
        let media = CString::new(
            r#"{"name":"Game audio","source":{"kind":"media","input":"","looping":false,"hw_decode":false},"visible":false,
                "audio_volume":0.5,"audio_tracks":33,"audio_monitor":0,"audio_sync_ms":80}"#,
        )
        .unwrap();
        let mut id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, media.as_ptr(), &mut id),
            FERROUS_OK
        );
        assert_ne!(id, 0);

        // `add` applies the block it was given (defaults for the fields it omitted).
        let added = collection_value(handle);
        let item = find_item(&added, id).expect("the added source");
        assert_eq!(item["audio_volume"], 0.5);
        assert_eq!(item["audio_muted"], false);
        assert_eq!(item["audio_balance"], 0.0);
        assert_eq!(item["audio_tracks"], 33);
        assert_eq!(item["audio_monitor"], 0);
        assert_eq!(item["audio_sync_ms"], 80);

        // The source never started: the list still has a row, with running and active false and
        // the stored block a Sources tab can edit.
        let document = source_audio_value(handle);
        assert_eq!(document["max_tracks"], 6);
        assert_eq!(document["max_sync_ms"], 5000);
        let rows = document["sources"].as_array().expect("sources array");
        assert_eq!(document["count"].as_u64().unwrap() as usize, rows.len());
        let row = source_audio_row(&document, id).expect("the hidden source has a row");
        assert_eq!(row["name"], "Game audio");
        assert_eq!(row["kind"], "media");
        assert_eq!(row["has_audio"], true);
        assert_eq!(row["running"], false);
        assert_eq!(row["active"], false);
        assert_eq!(row["channel"], format!("source-{id}"));
        assert_eq!(row["volume"], 0.5);
        assert_eq!(row["muted"], false);
        assert_eq!(row["balance"], 0.0);
        assert_eq!(row["tracks"], 33);
        assert_eq!(row["monitor"], 0);
        assert_eq!(row["sync_ms"], 80);
        assert_eq!(row["scene"], 0);
        assert_eq!(row["current"], true);
        // The default collection's display capture cannot carry audio.
        let display = rows
            .iter()
            .find(|row| row["kind"] == "display_capture")
            .expect("the default source");
        assert_eq!(display["has_audio"], false);

        // A partial update changes only the audio keys it names.
        let patch = CString::new(
            r#"{"audio_volume":0.25,"audio_muted":true,"audio_balance":-0.5,"audio_tracks":5,"audio_monitor":2,"audio_sync_ms":250}"#,
        )
        .unwrap();
        assert_eq!(
            ferrous_source_update_json(handle, id, patch.as_ptr()),
            FERROUS_OK
        );
        let collection = collection_value(handle);
        let item = find_item(&collection, id).expect("the patched source");
        assert_eq!(item["audio_volume"], 0.25);
        assert_eq!(item["audio_muted"], true);
        assert_eq!(item["audio_balance"], -0.5);
        assert_eq!(item["audio_tracks"], 5);
        assert_eq!(item["audio_monitor"], 2);
        assert_eq!(item["audio_sync_ms"], 250);

        let document = source_audio_value(handle);
        let row = source_audio_row(&document, id).expect("the patched row");
        assert_eq!(row["volume"], 0.25);
        assert_eq!(row["muted"], true);
        assert_eq!(row["balance"], -0.5);
        assert_eq!(row["tracks"], 5);
        assert_eq!(row["monitor"], 2);
        assert_eq!(row["sync_ms"], 250);

        // Types are the documented ones, not strings.
        for key in ["id", "scene"] {
            assert!(row[key].is_u64(), "{key} must be an integer: {row}");
        }
        for key in ["volume", "balance"] {
            assert!(
                row[key].is_f64() || row[key].is_i64(),
                "{key} must be a number"
            );
        }
        for key in ["tracks", "monitor", "sync_ms"] {
            assert!(row[key].is_u64(), "{key} must be an unsigned integer");
        }
        for key in ["muted", "has_audio", "running", "active", "current"] {
            assert!(row[key].is_boolean(), "{key} must be a boolean");
        }

        // A full collection round trip keeps every audio value (the persistence guarantee).
        let collection_text = CString::new(collection.to_string()).unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, collection_text.as_ptr()),
            FERROUS_OK
        );
        let reloaded = collection_value(handle);
        let after = find_item(&reloaded, id).expect("the reloaded source");
        assert_eq!(after["audio_volume"], 0.25);
        assert_eq!(after["audio_muted"], true);
        assert_eq!(after["audio_balance"], -0.5);
        assert_eq!(after["audio_tracks"], 5);
        assert_eq!(after["audio_monitor"], 2);
        assert_eq!(after["audio_sync_ms"], 250);
        let document = source_audio_value(handle);
        let row = source_audio_row(&document, id).expect("the reloaded row");
        assert_eq!(row["tracks"], 5);
        assert_eq!(row["balance"], -0.5);

        // Out-of-range values are refused per field, named in the message, and nothing changes.
        for (json, field) in [
            (r#"{"audio_volume":2.5}"#, "audio_volume"),
            (r#"{"audio_volume":-0.1}"#, "audio_volume"),
            (r#"{"audio_balance":-1.5}"#, "audio_balance"),
            (r#"{"audio_tracks":64}"#, "audio_tracks"),
            (r#"{"audio_tracks":-1}"#, "audio_tracks"),
            (r#"{"audio_monitor":3}"#, "audio_monitor"),
            (r#"{"audio_sync_ms":5001}"#, "audio_sync_ms"),
            (r#"{"audio_sync_ms":-1}"#, "audio_sync_ms"),
        ] {
            let bad = CString::new(json).unwrap();
            assert_eq!(
                ferrous_source_update_json(handle, id, bad.as_ptr()),
                FERROUS_E_INVALID,
                "{json} must be refused"
            );
            let message = handle_error(handle);
            assert!(
                message.contains(field),
                "{json} must name {field}: {message}"
            );
            let unchanged = collection_value(handle);
            let item = find_item(&unchanged, id).expect("unchanged source");
            assert_eq!(item["audio_tracks"], 5, "{json} must not change the item");
            assert_eq!(item["audio_volume"], 0.25);
            assert_eq!(item["audio_balance"], -0.5);
            assert_eq!(item["audio_monitor"], 2);
            assert_eq!(item["audio_sync_ms"], 250);
        }

        // Null arguments are invalid, like the neighbouring reads.
        assert_eq!(
            ferrous_source_audio_json(handle, ptr::null_mut()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_audio_json(ptr::null_mut(), ptr::null_mut()),
            FERROUS_E_INVALID
        );
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            ferrous_source_audio_json(ptr::null_mut(), &mut out),
            FERROUS_E_INVALID
        );
        assert!(out.is_null(), "a refused call writes no string");
    }
}

// ---------------------------------------------------------------------------
// The collection transition
// ---------------------------------------------------------------------------

/// `ferrous_transition_set_json` is how the remote-control bridge sets what a program-scene change
/// plays (`SetCurrentSceneTransition`, `SetCurrentSceneTransitionDuration`). It replaces
/// `SceneCollection::transition` and nothing else, refuses malformed JSON and an absurd duration
/// without touching the current value, and reports the reason on the handle's error channel.
#[test]
fn transition_set_json_replaces_the_collection_transition_and_refuses_the_rest() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid NUL-terminated JSON; the guard destroys the handle.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to create");
        let before = collection_value(handle);

        // A valid transition lands in the collection, parameters and all.
        let swipe = CString::new(r#"{"kind":{"kind":"swipe","direction":"Up"},"duration_ms":900}"#)
            .unwrap();
        assert_eq!(
            ferrous_transition_set_json(handle, swipe.as_ptr()),
            FERROUS_OK
        );
        let after = collection_value(handle);
        assert_eq!(after["transition"]["kind"]["kind"], "swipe");
        assert_eq!(after["transition"]["kind"]["direction"], "Up");
        assert_eq!(after["transition"]["duration_ms"], 900);
        // Everything else in the collection is untouched: this is not a whole-collection write.
        assert_eq!(after["scenes"], before["scenes"]);
        assert_eq!(after["current"], before["current"]);

        // Malformed JSON, an unknown kind, a negative duration, an absurd one and a missing kind
        // are all refused, and none of them changes the transition.
        for bad in [
            "{ this is not json",
            r#"{"kind":{"kind":"nope"},"duration_ms":300}"#,
            r#"{"kind":{"kind":"fade"},"duration_ms":-1}"#,
            r#"{"duration_ms":300}"#,
            r#"{"kind":{"kind":"fade"},"duration_ms":600001}"#,
        ] {
            let text = CString::new(bad).unwrap();
            assert_eq!(
                ferrous_transition_set_json(handle, text.as_ptr()),
                FERROUS_E_INVALID,
                "{bad}"
            );
            assert_eq!(
                collection_value(handle)["transition"],
                after["transition"],
                "{bad} changed the transition"
            );
        }
        // The refusal says why, like every other FFI refusal.
        let mut message: *mut c_char = ptr::null_mut();
        assert_eq!(ferrous_engine_last_error(handle, &mut message), 1);
        let message = take_string(message);
        assert!(message.contains("duration_ms"), "{message}");

        // Null arguments are invalid, and a null JSON pointer is never dereferenced.
        assert_eq!(
            ferrous_transition_set_json(ptr::null_mut(), swipe.as_ptr()),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_transition_set_json(handle, ptr::null()),
            FERROUS_E_INVALID
        );
        assert_eq!(collection_value(handle)["transition"]["duration_ms"], 900);
    }
}

#[test]
fn groups_set_parent_refusals_schema_and_the_v1_restrictions() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create_without_audio();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // A v1 document has no schema_version at all (it is only written when it is above 1).
        let v1 = collection_value(handle);
        assert!(
            v1.get("schema_version").is_none(),
            "a document without groups stays v1: {v1}"
        );

        // Two plain items at a known placement.
        let mut ids = Vec::new();
        for (name, x, y) in [("A", 100.0, 50.0), ("B", -20.0, 8.0)] {
            let json = CString::new(format!(
                r#"{{"name":"{name}","source":{{"kind":"color","bgra":[0,0,255,255],"width":8,"height":8}},
                    "transform":{{"x":{x},"y":{y}}}}}"#
            ))
            .unwrap();
            let mut id = 0u64;
            assert_eq!(
                ferrous_source_add_json(handle, 0, json.as_ptr(), &mut id),
                FERROUS_OK
            );
            ids.push(id);
        }
        let (a, b) = (ids[0], ids[1]);

        // A group at (40, 24) scaled 2x, created through the same add call every other kind uses.
        let group_json = CString::new(
            r#"{"name":"G","source":{"kind":"group"},"transform":{"x":40.0,"y":24.0,"scale_x":2.0,"scale_y":2.0}}"#,
        )
        .unwrap();
        let mut group = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, group_json.as_ptr(), &mut group),
            FERROUS_OK
        );
        assert_ne!(group, 0, "a group is creatable through add_json");

        // A group makes the document v2, and the item is a group.
        let with_group = collection_value(handle);
        assert_eq!(with_group["schema_version"], 2);
        let item = find_item(&with_group, group).expect("the group");
        assert_eq!(item["source"]["kind"], "group");
        assert!(item["parent"].is_null(), "a group is top level by default");

        // Moving A in with keep_visual=1 keeps it where it appears: (100, 50) at scale 1 becomes
        // (30, 13) at scale 0.5 inside the (40, 24) 2x group, which draws back to (100, 50) at 1x.
        assert_eq!(ferrous_source_set_parent(handle, a, group, 1), FERROUS_OK);
        let nested = collection_value(handle);
        let member = find_item(&nested, a).expect("the member");
        assert_eq!(member["parent"], group);
        assert_eq!(member["transform"]["x"], 30.0);
        assert_eq!(member["transform"]["y"], 13.0);
        assert_eq!(member["transform"]["scale_x"], 0.5);
        assert_eq!(member["transform"]["scale_y"], 0.5);

        // keep_visual=0 leaves the placement as written: B is now 2x further out, at the group's
        // own scale, from the group's corner.
        assert_eq!(ferrous_source_set_parent(handle, b, group, 0), FERROUS_OK);
        let nested = collection_value(handle);
        let member = find_item(&nested, b).expect("the second member");
        assert_eq!(member["parent"], group);
        assert_eq!(member["transform"]["x"], -20.0);
        assert_eq!(member["transform"]["scale_x"], 1.0);

        // Refusals keep the collection untouched and name the reason.
        assert_eq!(
            ferrous_source_set_parent(ptr::null_mut(), a, group, 1),
            FERROUS_E_INVALID
        );
        assert_eq!(
            ferrous_source_set_parent(handle, a + 10_000, group, 1),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains(&format!("{}", a + 10_000)),
            "an unknown id is named: {}",
            handle_error(handle)
        );
        // A non-group parent (A is inside G, so its own id is a member id).
        assert_eq!(
            ferrous_source_set_parent(handle, b, a, 1),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains("is not a group"),
            "a non-group parent says so: {}",
            handle_error(handle)
        );
        // A group inside its own member: a nested group inside G, then G into it.
        let inner_json = CString::new(r#"{"name":"Inner","source":{"kind":"group"}}"#).unwrap();
        let mut inner = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, inner_json.as_ptr(), &mut inner),
            FERROUS_OK
        );
        assert_eq!(
            ferrous_source_set_parent(handle, inner, group, 1),
            FERROUS_OK
        );
        assert_eq!(
            ferrous_source_set_parent(handle, group, inner, 1),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains("inside itself"),
            "a cycle is refused by name: {}",
            handle_error(handle)
        );
        // Itself.
        assert_eq!(
            ferrous_source_set_parent(handle, group, group, 1),
            FERROUS_E_INVALID
        );
        let after_refusals = collection_value(handle);
        assert_eq!(
            find_item(&after_refusals, group).expect("group")["parent"],
            serde_json::Value::Null,
            "a refused move changes nothing"
        );

        // The v1 restrictions are enforced by the same central validation, so a refused edit to a
        // group is a no-op with the offending field named.
        for (patch, field) in [
            (
                r#"{"transform":{"scale_x":3.0,"scale_y":2.0}}"#,
                "scale_x/scale_y",
            ),
            (r#"{"transform":{"rotation":10.0}}"#, "rotation"),
            (r#"{"transform":{"opacity":0.5}}"#, "opacity"),
            (r#"{"transform":{"crop":[1,2,3,4]}}"#, "crop"),
            (r#"{"transform":{"blend":"multiply"}}"#, "blend"),
            (
                r#"{"video_filters":[{"kind":"color_correction","enabled":true,"gamma":1.0,"contrast":1.0,"brightness":0.1,"saturation":1.0,"hue_shift":0.0,"opacity":1.0}]}"#,
                "video_filters",
            ),
            (r#"{"audio_tracks":2}"#, "audio_tracks"),
            (r#"{"audio_balance":0.5}"#, "audio_balance"),
        ] {
            let bad = CString::new(patch).unwrap();
            assert_eq!(
                ferrous_source_update_json(handle, group, bad.as_ptr()),
                FERROUS_E_INVALID,
                "{patch} must be refused on a group"
            );
            let message = handle_error(handle);
            assert!(
                message.contains(field),
                "{patch} must name {field}: {message}"
            );
            let unchanged = collection_value(handle);
            let item = find_item(&unchanged, group).expect("the group");
            assert_eq!(
                item["transform"]["scale_x"], 2.0,
                "{patch} changed the item"
            );
            // `rotation` is omitted when it is zero, so absence is the unchanged value.
            let rotation = item["transform"].get("rotation");
            assert!(
                rotation.is_none() || rotation == Some(&serde_json::json!(0.0)),
                "{patch} changed the rotation: {rotation:?}"
            );
            assert_eq!(item["audio_tracks"], 1);
        }

        // A clone cannot show a group (a group has no picture of its own).
        let clone = CString::new(format!(
            r#"{{"name":"Clone","source":{{"kind":"clone","source":{group}}}}}"#
        ))
        .unwrap();
        let mut clone_id = 0u64;
        assert_eq!(
            ferrous_source_add_json(handle, 0, clone.as_ptr(), &mut clone_id),
            FERROUS_E_INVALID
        );
        assert!(
            handle_error(handle).contains("clone"),
            "a clone of a group says so: {}",
            handle_error(handle)
        );

        // A document from a newer build is refused by name rather than half-loaded.
        let mut future = collection_value(handle);
        future["schema_version"] = serde_json::json!(3);
        let text = CString::new(future.to_string()).unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, text.as_ptr()),
            FERROUS_E_INVALID
        );
        let message = handle_error(handle);
        assert!(
            message.contains("schema version 3") && message.contains("version 2"),
            "a newer document names both versions: {message}"
        );
        let survived = collection_value(handle);
        assert_eq!(
            find_item(&survived, a).expect("member").get("parent"),
            Some(&serde_json::json!(group)),
            "a refused load leaves the live collection alone"
        );

        // Round trip: the tree and its parent links survive a full save/load.
        let saved = collection_value(handle);
        let text = CString::new(saved.to_string()).unwrap();
        assert_eq!(
            ferrous_engine_set_collection(handle, text.as_ptr()),
            FERROUS_OK
        );
        let reloaded = collection_value(handle);
        assert_eq!(reloaded["schema_version"], 2);
        assert_eq!(find_item(&reloaded, a).expect("member")["parent"], group);
        assert_eq!(find_item(&reloaded, b).expect("member")["parent"], group);
        assert_eq!(
            find_item(&reloaded, a).expect("member")["transform"]["x"],
            30.0,
            "keep_visual is stored, not re-applied"
        );

        // Removing the group takes its members with it (as OBS does), and the document is v1
        // again once the last group is gone.
        assert_eq!(ferrous_source_remove(handle, group), FERROUS_OK);
        let emptied = collection_value(handle);
        assert!(find_item(&emptied, group).is_none(), "the group is gone");
        assert!(find_item(&emptied, a).is_none(), "member A went with it");
        assert!(find_item(&emptied, b).is_none(), "member B went with it");
        assert!(
            emptied.get("schema_version").is_none(),
            "no groups left: the document is v1 again: {emptied}"
        );
    }
}
