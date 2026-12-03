//! The opaque engine handle and the lifecycle/settings/collection entry points.

use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use ferrous_core::{SceneCollection, Settings};
use ferrous_engine::Engine;
use parking_lot::Mutex;

use crate::error::{
    begin, guard, panic_message, set_last_error, FerrousCode, FERROUS_ABI_VERSION,
    FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_OK,
};
use crate::strings::{input_str, write_optional_string, write_string};

/// Opaque C handle. Created by [`ferrous_engine_create`], freed only by
/// [`ferrous_engine_destroy`].
///
/// cbindgen:opaque
///
/// The struct intentionally has no `#[repr(C)]`: its layout is private to Rust and C/C++ only
/// ever sees a pointer. The handle is `Send + Sync`, so Qt may call it from the GUI thread and
/// from worker threads; commands are serialised by the mutexes inside.
pub struct FerrousEngine {
    /// The real engine. `apply_settings` takes `&mut self`, hence the mutex.
    pub(crate) engine: Mutex<Engine>,
    /// The collection currently pushed to the engine. The engine only keeps a clone, so the FFI
    /// owns the authoritative copy for `get`/CRUD and future undo.
    pub(crate) collection: Mutex<SceneCollection>,
    /// Last error for this handle, returned by [`ferrous_engine_last_error`].
    pub(crate) last_error: Mutex<Option<String>>,
}

/// Compile-time proof that the handle may be called from multiple Qt threads.
#[allow(dead_code)]
fn _assert_handle_is_send_sync() {
    fn assert<T: Send + Sync>() {}
    assert::<FerrousEngine>();
}

/// Runs `f`, turning a panic into a null handle instead of unwinding into C.
pub(crate) fn guard_ptr<F: FnOnce() -> *mut FerrousEngine>(f: F) -> *mut FerrousEngine {
    crate::error::install_panic_hook();
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(handle) => handle,
        Err(payload) => {
            let message = format!(
                "panic caught while creating the Ferrous engine: {}",
                panic_message(payload.as_ref())
            );
            log::error!("ferrous-ffi: {message}");
            set_last_error(message);
            ptr::null_mut()
        }
    }
}

/// Builds a handle around a freshly started engine. Called by [`ferrous_engine_create`].
fn build() -> *mut FerrousEngine {
    // Phase 1 starts from defaults: the shell loads a profile/collection through
    // `ferrous_engine_apply_settings` / `ferrous_engine_set_collection`. Reading the active
    // profile from `%APPDATA%` is deliberately left to the shell so tests never touch user data.
    let settings = Settings::default();
    let collection = SceneCollection::default();
    let engine = Engine::start(settings, collection.clone());
    Box::into_raw(Box::new(FerrousEngine {
        engine: Mutex::new(engine),
        collection: Mutex::new(collection),
        last_error: Mutex::new(None),
    }))
}

/// # Safety
/// `handle` must be null or a pointer returned by [`ferrous_engine_create`] that has not been
/// destroyed yet.
pub(crate) unsafe fn as_ref<'a>(
    handle: *mut FerrousEngine,
) -> Result<&'a FerrousEngine, FerrousCode> {
    if handle.is_null() {
        set_last_error("null FerrousEngine handle");
        return Err(FERROUS_E_INVALID);
    }
    // SAFETY: non-null and owned by the caller per the function contract.
    Ok(unsafe { &*handle })
}

/// Stores an error both on the handle and on the calling thread.
pub(crate) fn remember_error(handle: &FerrousEngine, message: String) {
    *handle.last_error.lock() = Some(message.clone());
    set_last_error(message);
}

/// Shared body for the Phase 2 stubs: validates the handle, records why, returns
/// `FERROUS_E_UNSUPPORTED`. The caller must have wrapped it in [`guard`] and [`begin`].
pub(crate) fn stub(handle: *mut FerrousEngine, entry_point: &str) -> FerrousCode {
    // SAFETY: the caller passes the handle it received; null is handled here.
    let handle = match unsafe { as_ref(handle) } {
        Ok(handle) => handle,
        Err(code) => return code,
    };
    remember_error(
        handle,
        format!("{entry_point} is not implemented in this Phase 1 ABI slice"),
    );
    crate::error::FERROUS_E_UNSUPPORTED
}

/// Creates the engine with default settings and a default one-scene collection.
///
/// Blocks for roughly a second: audio devices, the render thread and Link start here. Call it
/// from a worker thread if the shell must stay responsive.
///
/// Returns null if the engine could not start (a panic is caught and reported through
/// `ferrous_last_error`). The caller owns the returned handle and must pass it to
/// `ferrous_engine_destroy` exactly once.
#[no_mangle]
pub extern "C" fn ferrous_engine_create() -> *mut FerrousEngine {
    begin();
    guard_ptr(build)
}

/// Destroys the engine: stops outputs, joins the render thread and frees the handle.
///
/// Must be called exactly once for every successful [`ferrous_engine_create`], from any thread.
/// The pointer is invalid afterwards; the caller must not use it again. A null pointer is a
/// no-op. Never `FreeLibrary` the DLL while engine threads may still be alive: destroy first.
///
/// # Safety
/// `handle` must be null or a live pointer from [`ferrous_engine_create`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_destroy(handle: *mut FerrousEngine) {
    begin();
    if handle.is_null() {
        return;
    }
    // SAFETY: the caller transfers ownership exactly once (documented contract).
    let _ = guard(|| {
        // SAFETY: the pointer came from Box::into_raw in `build`.
        drop(unsafe { Box::from_raw(handle) });
        FERROUS_OK
    });
}

/// Applies a complete `ferrous_core::Settings` as UTF-8 JSON.
///
/// The JSON must be a whole settings object (it is deserialised, not merged). This may block:
/// changing video/audio-device settings restarts the render thread and audio, and is refused
/// (`FERROUS_E_ENGINE`) while recording/streaming. Call it from a worker thread.
///
/// # Safety
/// `handle` must be live; `json` must be a NUL-terminated UTF-8 string valid for the call.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_apply_settings(
    handle: *mut FerrousEngine,
    json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let settings: Settings = match serde_json::from_str(text) {
            Ok(settings) => settings,
            Err(err) => {
                remember_error(handle, format!("invalid settings JSON: {err}"));
                return FERROUS_E_INVALID;
            }
        };
        let mut engine = handle.engine.lock();
        match engine.apply_settings(settings) {
            Ok(()) => FERROUS_OK,
            Err(err) => {
                remember_error(handle, format!("could not apply settings: {err:#}"));
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Replaces the scene collection from whole-collection UTF-8 JSON (the same format as
/// `collections/*.json`).
///
/// The collection must contain at least one scene; `current` is clamped instead of rejected.
/// This is cheap and does not block on the render thread. For per-scene edits use the
/// `ferrous_scene_*` entry points (Phase 2).
///
/// # Safety
/// `handle` must be live; `json` must be a NUL-terminated UTF-8 string valid for the call.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_set_collection(
    handle: *mut FerrousEngine,
    json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let mut collection: SceneCollection = match serde_json::from_str(text) {
            Ok(collection) => collection,
            Err(err) => {
                remember_error(handle, format!("invalid collection JSON: {err}"));
                return FERROUS_E_INVALID;
            }
        };
        if collection.scenes.is_empty() {
            remember_error(
                handle,
                "a collection must contain at least one scene".to_string(),
            );
            return FERROUS_E_INVALID;
        }
        if collection.current >= collection.scenes.len() {
            collection.current = collection.scenes.len() - 1;
        }
        {
            let engine = handle.engine.lock();
            engine.set_scenes(&collection);
        }
        *handle.collection.lock() = collection;
        FERROUS_OK
    })
}

/// Copies the engine's current settings to `*out` as UTF-8 JSON.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_settings_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let json = {
            let engine = handle.engine.lock();
            serde_json::to_string(engine.settings())
        };
        match json {
            // SAFETY: `out` is writable per the contract.
            Ok(json) => unsafe { write_string(out, &json) },
            Err(err) => {
                remember_error(handle, format!("could not serialise settings: {err}"));
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Copies the FFI's authoritative scene collection to `*out` as UTF-8 JSON.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_collection_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let json = serde_json::to_string(&*handle.collection.lock());
        match json {
            // SAFETY: `out` is writable per the contract.
            Ok(json) => unsafe { write_string(out, &json) },
            Err(err) => {
                remember_error(handle, format!("could not serialise the collection: {err}"));
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Number of scenes in the current collection (0 for a null handle).
///
/// # Safety
/// `handle` must be null or live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_scene_count(handle: *mut FerrousEngine) -> u32 {
    // A panic here (unexpected) reads as "no scenes"; the message is still recorded.
    let count = guard(|| {
        // SAFETY: the caller guarantees null or a live pointer.
        let Ok(handle) = (unsafe { as_ref(handle) }) else {
            return 0;
        };
        handle.collection.lock().scenes.len().min(i32::MAX as usize) as i32
    });
    count.max(0) as u32
}

/// A small JSON status snapshot for the shell's status line: version, renderer, fps, output
/// flags and scene count. Polling it is cheap and does not lock the render thread.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_status_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // Read the engine status first, then the collection: never hold both locks at once.
        let status = {
            let engine = handle.engine.lock();
            engine.status()
        };
        let (scene_count, current_scene) = {
            let collection = handle.collection.lock();
            (collection.scenes.len(), collection.current)
        };
        let json = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "abi_version": FERROUS_ABI_VERSION,
            "renderer": status.renderer,
            "fps": status.fps,
            "render_ms": status.render_ms,
            "max_frame_ms": status.max_frame_ms,
            "recording": status.recording.active,
            "streaming": status.streaming.active,
            "recording_path": status.recording_path.map(|p| p.to_string_lossy().into_owned()),
            "scene_count": scene_count,
            "current_scene": current_scene,
        });
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json.to_string()) }
    })
}

/// Returns the most recent error recorded on this handle as a Rust-owned UTF-8 string.
///
/// Returns 1 and sets `*out` when an error has been recorded (since the handle was created),
/// 0 and `*out = NULL` when there has been none, and `FERROUS_E_INVALID` for null arguments.
/// The message is stored per handle and is not cleared by successful calls. Free a non-null
/// `*out` with `ferrous_string_free`. This call does not clear the message or the thread-local
/// error.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_last_error(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> i32 {
    guard(|| {
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        if handle.is_null() {
            set_last_error("null FerrousEngine handle");
            return FERROUS_E_INVALID;
        }
        // SAFETY: non-null and owned by the caller per the contract.
        let handle = unsafe { &*handle };
        let message = handle.last_error.lock().clone();
        // SAFETY: out is writable per the contract.
        unsafe { write_optional_string(out, message.as_deref()) }
    })
}

/// The engine's best description of itself (`"GPU: <adapter>"` or `"CPU"`). The returned
/// string is Rust-owned; free it with `ferrous_string_free`.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_renderer(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let renderer = handle.engine.lock().status().renderer;
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &renderer) }
    })
}
