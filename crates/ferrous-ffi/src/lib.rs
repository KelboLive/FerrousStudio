//! C ABI for the Ferrous engine.
//!
//! This crate is the Qt shell boundary described in `docs/QT-ENGINE-ABI.md`: an opaque
//! `FerrousEngine` handle, JSON-in/JSON-out for rich values, flat `#[repr(C)]` structs only, and
//! no Rust panic ever crossing into C or C++.
//!
//! # Threading
//! The handle is `Send + Sync`. Cheap calls (JSON getters, scene/source queries and mutations,
//! preview pull, output status) may come from any thread; blocking calls (`ferrous_engine_create`,
//! `ferrous_engine_apply_settings`) belong on a worker thread. Only one command runs at a time.
//! `ferrous_engine_start_async` and `ferrous_engine_apply_settings_async` run the blocking part on
//! a handle-owned worker and signal completion with an event, so the Qt GUI thread never waits for
//! the ~1 s pipeline change. Output starts/stops are always queued on that worker (a start can
//! block for seconds); completion is `FERROUS_EV_OUTPUT_STARTED/_STOPPED/_FAILED`. Scene/source
//! mutations publish the new collection synchronously; rendering picks it up on the next frame.
//!
//! # Ownership
//! - `FerrousEngine*` is created by [`ferrous_engine_create`] or
//!   [`ferrous_engine_start_async`] and must be destroyed exactly once with
//!   [`ferrous_engine_destroy`]. Null is accepted by destroy.
//! - Every `char*` *returned* by this ABI is allocated by Rust and must be freed with
//!   [`ferrous_string_free`]. [`ferrous_version_string`] is a static literal and must not be
//!   freed. Every `const char*` *passed in* is borrowed for the call only.
//! - `FerrousEvent` is a value copy; its `payload_json` (when non-null) is freed separately.
//!
//! # Errors
//! Fallible calls return a `FerrousCode` (`FERROUS_OK` or a negative `FERROUS_E_*`). The message
//! for the current call is available from [`ferrous_engine_last_error`] (per handle) or
//! [`ferrous_last_error`] (thread-local), and is cleared at the start of each call.
//!
//! The C header lives in `include/ferrous.h`; regenerate it with the command in `README.md`.

#![deny(unsafe_op_in_unsafe_fn)]

mod audio;
mod capture;
mod engine;
mod error;
mod events;
mod obs;
mod obs_properties;
mod outputs;
mod preview;
mod scenes;
mod soundboard;
mod strings;
mod studio;
mod transition;

pub use audio::{
    ferrous_audio_count, ferrous_audio_devices_json, ferrous_audio_get, ferrous_audio_levels,
    ferrous_audio_loudness, ferrous_audio_loudness_clock_ms, ferrous_audio_loudness_reset,
    ferrous_audio_master_levels, ferrous_audio_master_loudness, ferrous_audio_set_balance,
    ferrous_audio_set_delay_ms, ferrous_audio_set_device, ferrous_audio_set_master_volume,
    ferrous_audio_set_monitor, ferrous_audio_set_muted, ferrous_audio_set_solo,
    ferrous_audio_set_tracks, ferrous_audio_set_volume, ferrous_audio_snapshot,
    ferrous_audio_state_json, FerrousAudioChannel, FerrousAudioLevels, FerrousAudioLoudness,
    FerrousAudioStrip, FERROUS_AUDIO_DEVICE_INPUT, FERROUS_AUDIO_DEVICE_OUTPUT,
    FERROUS_AUDIO_ID_LEN, FERROUS_AUDIO_KIND_DESKTOP, FERROUS_AUDIO_KIND_DEVICE,
    FERROUS_AUDIO_KIND_MIC, FERROUS_AUDIO_KIND_SOUNDBOARD, FERROUS_AUDIO_KIND_SOURCE,
    FERROUS_AUDIO_MONITOR_AND_OUTPUT, FERROUS_AUDIO_MONITOR_OFF, FERROUS_AUDIO_MONITOR_ONLY,
    FERROUS_AUDIO_NAME_LEN,
};
pub use capture::{
    ferrous_capture_cameras_json, ferrous_capture_monitors_json, ferrous_capture_windows_json,
    ferrous_source_kinds_json, MAX_CAPTURE_CAMERAS,
};
pub use engine::{
    ferrous_engine_apply_settings, ferrous_engine_apply_settings_async,
    ferrous_engine_collection_json, ferrous_engine_create, ferrous_engine_destroy,
    ferrous_engine_filter_preview_set, ferrous_engine_filter_preview_status,
    ferrous_engine_gpu_timestamps, ferrous_engine_last_error, ferrous_engine_renderer,
    ferrous_engine_scene_count, ferrous_engine_set_collection, ferrous_engine_set_gpu_timestamps,
    ferrous_engine_set_system_monitor, ferrous_engine_settings_json, ferrous_engine_source_view,
    ferrous_engine_start_async, ferrous_engine_stats_json, ferrous_engine_status_json,
    ferrous_engine_watch_source, ferrous_multiview_grid_acquire, ferrous_multiview_grid_disable,
    ferrous_multiview_grid_enable, ferrous_multiview_grid_release, ferrous_multiview_grid_status,
    FerrousEngine,
};
// Rust-only test support, not part of the C ABI: start the same engine from explicit settings (the
// ABI's create always uses `Settings::default()`, whose audio devices are on). See its doc for why
// `tests/abi.rs` needs it and why the monitor output still opens.
#[doc(hidden)]
pub use engine::create_with_settings;
pub use error::{
    FerrousCode, FERROUS_ABI_VERSION, FERROUS_E_AGAIN, FERROUS_E_BUSY, FERROUS_E_ENGINE,
    FERROUS_E_INVALID, FERROUS_E_NOT_RUNNING, FERROUS_E_PANIC, FERROUS_E_TIMEOUT,
    FERROUS_E_UNSUPPORTED, FERROUS_OK,
};
pub use events::{
    ferrous_engine_poll_event, ferrous_last_error, ferrous_string_free, FerrousEvent,
    FerrousEventKind, FERROUS_EV_DEVICE_LOST, FERROUS_EV_ENGINE_STARTED,
    FERROUS_EV_ENGINE_START_FAILED, FERROUS_EV_ERROR, FERROUS_EV_EVENTS_DROPPED, FERROUS_EV_INFO,
    FERROUS_EV_OUTPUT_FAILED, FERROUS_EV_OUTPUT_STARTED, FERROUS_EV_OUTPUT_STOPPED,
    FERROUS_EV_PREVIEW_READY, FERROUS_EV_PREVIEW_SCENE_CHANGED, FERROUS_EV_SETTINGS_APPLIED,
    FERROUS_EV_SETTINGS_FAILED, FERROUS_EV_SOURCE_ERROR, FERROUS_EV_STUDIO_MODE_CHANGED,
};
pub use obs::{ferrous_obs_source_types_json, ferrous_obs_source_types_refresh};
pub use obs_properties::{ferrous_obs_click_property, ferrous_obs_properties_json};
pub use outputs::{
    ferrous_link_quality_reset, ferrous_outputs_get_json, ferrous_record_start,
    ferrous_record_stop, ferrous_replay_save, ferrous_replay_start, ferrous_replay_stop,
    ferrous_stream_start, ferrous_stream_stop, ferrous_vcam_start, ferrous_vcam_stop,
    FERROUS_OUTPUT_RECORD, FERROUS_OUTPUT_REPLAY, FERROUS_OUTPUT_STREAM, FERROUS_OUTPUT_VCAM,
};
pub use preview::{
    ferrous_preview_copy_rgba, ferrous_preview_set_config, ferrous_preview_shared_acquire,
    ferrous_preview_shared_acquire_target, ferrous_preview_shared_disable,
    ferrous_preview_shared_disable_target, ferrous_preview_shared_enable,
    ferrous_preview_shared_enable_target, ferrous_preview_shared_release,
    ferrous_preview_shared_supported, FerrousPreviewConfig, FerrousSharedPreview,
    FerrousSharedPreviewConfig, FERROUS_PREVIEW_FORMAT_BGRA8, FERROUS_PREVIEW_FORMAT_RGBA16F,
};
pub use scenes::{
    ferrous_scene_add, ferrous_scene_move, ferrous_scene_remove, ferrous_scene_rename,
    ferrous_scene_save, ferrous_scene_set_current, ferrous_source_add_json,
    ferrous_source_audio_json, ferrous_source_info, ferrous_source_move, ferrous_source_remove,
    ferrous_source_retry, ferrous_source_set_parent, ferrous_source_set_visible,
    ferrous_source_update_json,
};
pub use soundboard::{
    ferrous_soundboard_play, ferrous_soundboard_playing_json, ferrous_soundboard_release,
    ferrous_soundboard_set_ducking, ferrous_soundboard_stop_all, FerrousSoundPad,
    FERROUS_SOUND_ID_LEN, FERROUS_SOUND_MAX_DUCK_CHANNELS, FERROUS_SOUND_MAX_DUCK_DB,
    FERROUS_SOUND_MODE_HOLD, FERROUS_SOUND_MODE_LOOP, FERROUS_SOUND_MODE_ONE_SHOT,
    FERROUS_SOUND_PATH_LEN, FERROUS_SOUND_RETRIGGER_OVERLAP, FERROUS_SOUND_RETRIGGER_RESTART,
    FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING,
};
pub use studio::{
    ferrous_scene_set_preview, ferrous_studio_set_enabled, ferrous_studio_state_json,
    ferrous_studio_trigger,
};
pub use transition::{ferrous_transition_set_json, ferrous_transition_state_json};

use std::ffi::c_char;

/// Static, NUL-terminated version line for the shell's status bar.
///
/// e.g. `Ferrous Studio 1.1.6 (engine ABI 1.0.0)`. Valid for the process lifetime; do **not**
/// free it. Reading it needs no engine handle, so the shell can log it before creating one.
#[no_mangle]
pub extern "C" fn ferrous_version_string() -> *const c_char {
    concat!(
        "Ferrous Studio ",
        env!("CARGO_PKG_VERSION"),
        " (engine ABI 1.0.0)\0"
    )
    .as_ptr()
    .cast()
}

/// ABI generation, `0x00010000` for this header. Compare it at startup and refuse a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_abi_version() -> u32 {
    FERROUS_ABI_VERSION
}

/// Serialises engine-backed unit tests across modules (one engine at a time, so the same audio
/// endpoints are not opened twice concurrently in the test process).
#[cfg(test)]
pub(crate) fn test_engine_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn abi_version_is_one_zero() {
        assert_eq!(ferrous_abi_version(), 0x0001_0000);
        assert_eq!(ferrous_abi_version(), FERROUS_ABI_VERSION);
    }

    #[test]
    fn version_string_is_static_utf8() {
        // SAFETY: the function returns a static NUL-terminated literal.
        let version = unsafe { CStr::from_ptr(ferrous_version_string()) };
        let text = version.to_str().expect("UTF-8");
        assert!(text.contains("Ferrous Studio"));
        assert!(text.contains("engine ABI 1.0.0"));
    }
}
