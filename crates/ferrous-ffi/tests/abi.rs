//! Integration tests for the C ABI surface.
//!
//! Each test that starts an engine serialises with `engine_lock`: a test run would otherwise
//! start several render/audio stacks at once. Nothing here touches `%APPDATA%`; create uses
//! the engine's in-memory defaults.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::{Mutex, MutexGuard, OnceLock};

use ferrous_ffi::*;

fn engine_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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

/// Destroys the engine even when an assertion fails, so a failed test never leaves the render and
/// audio threads behind.
struct EngineHandle(*mut FerrousEngine);

impl EngineHandle {
    fn create() -> Self {
        // The create entry point is safe: it takes no pointers and returns an owned handle.
        Self(ferrous_engine_create())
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
        assert_eq!(ferrous_engine_scene_count(ptr::null_mut()), 0);
        assert_eq!(
            ferrous_engine_renderer(ptr::null_mut(), ptr::null_mut()),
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
        let engine = EngineHandle::create();
        let handle = engine.ptr();
        assert!(!handle.is_null(), "engine failed to start");

        // A fresh engine has no queued events in this slice.
        let mut event = empty_event();
        assert_eq!(ferrous_engine_poll_event(handle, &mut event), 0);
        assert!(event.payload_json.is_null());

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
fn invalid_json_and_unsupported_calls_return_codes_not_panics() {
    let _serial = engine_lock();
    // SAFETY: plain ABI calls with valid pointers; the guard destroys the handle on drop.
    unsafe {
        let engine = EngineHandle::create();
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

        // Phase 2 entry points fail cleanly with a code.
        let name = CString::new("Second scene").unwrap();
        let mut index = 7u32;
        assert_eq!(
            ferrous_scene_add(handle, name.as_ptr(), &mut index),
            FERROUS_E_UNSUPPORTED
        );
        assert_eq!(
            ferrous_record_start(handle, ptr::null_mut()),
            FERROUS_E_UNSUPPORTED
        );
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
