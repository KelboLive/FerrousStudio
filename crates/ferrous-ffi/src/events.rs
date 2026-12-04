//! Event polling and the bounded event queue owned by an engine handle.
//!
//! The engine's crossbeam queue is drained into a second, bounded queue inside the FFI handle so
//! Qt can pop exactly one event per `ferrous_engine_poll_event` call. The FFI queue is
//! deliberately independent of the engine queue: polling never blocks, and a caller that stops
//! polling for a while still sees a coalesced "events were dropped" warning instead of silently
//! losing messages.
//!
//! ## Overflow behaviour
//!
//! [`EVENT_QUEUE_CAPACITY`] events may be buffered. When a newly drained engine event does not
//! fit, the *oldest* queued event is discarded and a drop counter is incremented. The next poll
//! returns a synthetic `FERROUS_EV_EVENTS_DROPPED` event whose payload is
//! `{"kind":"events_dropped","dropped":N}` before any remaining queued event. The counter is
//! coalesced: one warning reports every event dropped since the previous warning. Newest events
//! are therefore kept at the cost of the oldest ones.

use std::collections::VecDeque;
use std::ffi::{c_char, CString};
use std::os::raw::c_int;
use std::ptr;

use ferrous_engine::EngineEvent;
use parking_lot::Mutex;

use crate::error::{
    begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_OK,
};

/// Event severity/kind. Stable across ABI additions; new values are appended.
pub type FerrousEventKind = c_int;
/// Informational message from the engine.
pub const FERROUS_EV_INFO: FerrousEventKind = 0;
/// Recoverable or fatal engine error.
pub const FERROUS_EV_ERROR: FerrousEventKind = 1;
/// An output started.
pub const FERROUS_EV_OUTPUT_STARTED: FerrousEventKind = 2;
/// An output stopped.
pub const FERROUS_EV_OUTPUT_STOPPED: FerrousEventKind = 3;
/// A source failed (the subject is its item id).
pub const FERROUS_EV_SOURCE_ERROR: FerrousEventKind = 4;
/// A new preview frame is ready (not used by the A0 pull path).
pub const FERROUS_EV_PREVIEW_READY: FerrousEventKind = 5;
/// The GPU device was lost; stop and restart the engine.
pub const FERROUS_EV_DEVICE_LOST: FerrousEventKind = 6;
/// `ferrous_engine_start_async` finished starting the engine.
pub const FERROUS_EV_ENGINE_STARTED: FerrousEventKind = 7;
/// `ferrous_engine_start_async` failed; see the payload and the handle's last error.
pub const FERROUS_EV_ENGINE_START_FAILED: FerrousEventKind = 8;
/// `ferrous_engine_apply_settings_async` applied the settings.
pub const FERROUS_EV_SETTINGS_APPLIED: FerrousEventKind = 9;
/// `ferrous_engine_apply_settings_async` failed; `code` says why.
pub const FERROUS_EV_SETTINGS_FAILED: FerrousEventKind = 10;
/// The FFI queue overflowed; the payload's `dropped` field is the number discarded.
pub const FERROUS_EV_EVENTS_DROPPED: FerrousEventKind = 11;
/// An output could not start, stop, or ended on its own; `code` says why.
pub const FERROUS_EV_OUTPUT_FAILED: FerrousEventKind = 12;
// 13 and 14 are reserved for the transition events (`docs/DESIGN-TRANSITIONS.md` §6.2).
/// Studio mode was switched on or off; the payload's `enabled` says which.
pub const FERROUS_EV_STUDIO_MODE_CHANGED: FerrousEventKind = 15;
/// The studio preview scene changed; the payload's `scene` is its name, or null when studio mode
/// went off.
pub const FERROUS_EV_PREVIEW_SCENE_CHANGED: FerrousEventKind = 16;

/// Maximum number of engine events buffered inside one handle.
///
/// Matches the engine's own queue depth (1024). The queue is drained by
/// [`ferrous_engine_poll_event`]; a GUI polling at 60 Hz keeps it nearly empty.
pub(crate) const EVENT_QUEUE_CAPACITY: usize = 1024;

/// One event, copied by value into the caller's storage.
///
/// `payload_json` is UTF-8 JSON owned by Rust; free it with [`crate::ferrous_string_free`].
/// The string is independent of the struct, so the caller may keep it after the next poll.
/// The `kind` string inside the payload matches the `FERROUS_EV_*` code:
/// `info`, `error`, `engine_started`, `engine_start_failed`, `settings_applied`,
/// `settings_failed`, `events_dropped`, `output_started`, `output_stopped`, `output_failed`,
/// `studio_mode_state_changed` or `current_preview_scene_changed`.
/// Output events carry `subject_id` = `FERROUS_OUTPUT_*` (record/stream/replay/vcam).
#[repr(C)]
pub struct FerrousEvent {
    /// Set by the ABI to `sizeof(FerrousEvent)`. Set it to 0 on input to accept any version.
    pub struct_size: u32,
    /// A `FERROUS_EV_*` value.
    pub kind: FerrousEventKind,
    /// A `FERROUS_*` error code for error events, otherwise 0.
    pub code: FerrousCode,
    /// Item/output/scene id the event refers to, or 0.
    pub subject_id: u64,
    /// Payload for `kind`, as UTF-8 JSON; null when there is none.
    pub payload_json: *mut c_char,
}

/// An event held in the FFI queue. The payload is already serialised JSON so no lock is held
/// while the C `CString` is allocated.
#[derive(Clone, Debug)]
pub(crate) struct QueuedEvent {
    pub(crate) kind: FerrousEventKind,
    pub(crate) code: FerrousCode,
    pub(crate) subject_id: u64,
    pub(crate) payload_json: Option<String>,
}

impl QueuedEvent {
    /// Maps one engine event to its stable ABI code and JSON payload.
    ///
    /// `EngineEvent` has `Info`, `Error` and the two studio events. The remaining `FERROUS_EV_*`
    /// values are reserved for event kinds the engine does not emit yet.
    pub(crate) fn from_engine_event(event: EngineEvent) -> Self {
        match event {
            EngineEvent::Info(message) => Self {
                kind: FERROUS_EV_INFO,
                code: FERROUS_OK,
                subject_id: 0,
                payload_json: Some(payload("info", Some(&message))),
            },
            EngineEvent::Error(message) => Self {
                kind: FERROUS_EV_ERROR,
                code: FERROUS_E_ENGINE,
                subject_id: 0,
                payload_json: Some(payload("error", Some(&message))),
            },
            EngineEvent::StudioModeStateChanged { enabled } => Self {
                kind: FERROUS_EV_STUDIO_MODE_CHANGED,
                code: FERROUS_OK,
                subject_id: 0,
                payload_json: Some(
                    serde_json::json!({"kind": "studio_mode_state_changed", "enabled": enabled})
                        .to_string(),
                ),
            },
            EngineEvent::CurrentPreviewSceneChanged { scene } => Self {
                kind: FERROUS_EV_PREVIEW_SCENE_CHANGED,
                code: FERROUS_OK,
                subject_id: 0,
                payload_json: Some(
                    serde_json::json!({"kind": "current_preview_scene_changed", "scene": scene})
                        .to_string(),
                ),
            },
        }
    }

    /// Completion event for a successful async start.
    pub(crate) fn engine_started() -> Self {
        Self {
            kind: FERROUS_EV_ENGINE_STARTED,
            code: FERROUS_OK,
            subject_id: 0,
            payload_json: Some(payload("engine_started", None)),
        }
    }

    /// Completion event for a failed async start.
    pub(crate) fn engine_start_failed(message: String) -> Self {
        Self {
            kind: FERROUS_EV_ENGINE_START_FAILED,
            code: FERROUS_E_ENGINE,
            subject_id: 0,
            payload_json: Some(payload("engine_start_failed", Some(&message))),
        }
    }

    /// Completion event for a successful async settings apply.
    pub(crate) fn settings_applied() -> Self {
        Self {
            kind: FERROUS_EV_SETTINGS_APPLIED,
            code: FERROUS_OK,
            subject_id: 0,
            payload_json: Some(payload("settings_applied", None)),
        }
    }

    /// Completion event for a failed async settings apply.
    pub(crate) fn settings_failed(code: FerrousCode, message: String) -> Self {
        Self {
            kind: FERROUS_EV_SETTINGS_FAILED,
            code,
            subject_id: 0,
            payload_json: Some(payload("settings_failed", Some(&message))),
        }
    }

    /// An output start completed.
    pub(crate) fn output_started(
        subject_id: u64,
        output: &str,
        target: Option<&str>,
        path: Option<&str>,
        warning: Option<&str>,
    ) -> Self {
        let payload = serde_json::json!({
            "kind": "output_started",
            "output": output,
            "target": target,
            "path": path,
            "warning": warning,
        });
        Self {
            kind: FERROUS_EV_OUTPUT_STARTED,
            code: FERROUS_OK,
            subject_id,
            payload_json: Some(payload.to_string()),
        }
    }

    /// An output stop completed, after the file/connection was finalised. `elapsed_secs` is the time
    /// it ran, `bytes` the final size on disk (recording) or bytes written, and `error` is set when
    /// finalising failed (the output is still stopped; the file may be incomplete).
    pub(crate) fn output_stopped(
        subject_id: u64,
        output: &str,
        target: Option<&str>,
        path: Option<&str>,
        elapsed_secs: f64,
        bytes: Option<u64>,
        error: Option<&str>,
    ) -> Self {
        let payload = serde_json::json!({
            "kind": "output_stopped",
            "output": output,
            "target": target,
            "path": path,
            "elapsed_secs": elapsed_secs,
            "bytes": bytes,
            "error": error,
        });
        Self {
            kind: FERROUS_EV_OUTPUT_STOPPED,
            code: FERROUS_OK,
            subject_id,
            payload_json: Some(payload.to_string()),
        }
    }

    /// An output could not start/stop, or ended on its own. `phase` is `start`, `stop` or
    /// `runtime`.
    pub(crate) fn output_failed(
        subject_id: u64,
        output: &str,
        phase: &str,
        code: FerrousCode,
        message: &str,
    ) -> Self {
        let payload = serde_json::json!({
            "kind": "output_failed",
            "output": output,
            "phase": phase,
            "message": message,
        });
        Self {
            kind: FERROUS_EV_OUTPUT_FAILED,
            code,
            subject_id,
            payload_json: Some(payload.to_string()),
        }
    }

    /// Synthetic warning emitted when the bounded FFI queue discarded events.
    pub(crate) fn events_dropped(dropped: u64) -> Self {
        let payload = serde_json::json!({
            "kind": "events_dropped",
            "dropped": dropped,
        });
        Self {
            kind: FERROUS_EV_EVENTS_DROPPED,
            code: FERROUS_OK,
            subject_id: 0,
            payload_json: Some(payload.to_string()),
        }
    }
}

/// Builds the small JSON object every event payload uses.
fn payload(kind: &str, message: Option<&str>) -> String {
    let mut object = serde_json::Map::new();
    object.insert(
        "kind".to_string(),
        serde_json::Value::String(kind.to_string()),
    );
    if let Some(message) = message {
        object.insert(
            "message".to_string(),
            serde_json::Value::String(message.to_string()),
        );
    }
    serde_json::Value::Object(object).to_string()
}

#[derive(Default)]
struct EventQueueInner {
    events: VecDeque<QueuedEvent>,
    dropped: u64,
    /// Set after a warning is returned; the next pop must return a real event so a permanently
    /// overrun queue cannot starve its consumers behind repeated warnings.
    warned: bool,
}

/// A bounded, thread-safe FIFO of events drained from the engine.
pub(crate) struct EventQueue {
    capacity: usize,
    inner: Mutex<EventQueueInner>,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::with_capacity(EVENT_QUEUE_CAPACITY)
    }
}

impl EventQueue {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0, "an event queue needs at least one slot");
        Self {
            capacity,
            inner: Mutex::new(EventQueueInner::default()),
        }
    }

    /// Appends one event, dropping the oldest queued event when full.
    ///
    /// The dropped event is accounted for and reported by the next [`Self::pop`] as a
    /// `FERROUS_EV_EVENTS_DROPPED` warning.
    pub(crate) fn push(&self, event: QueuedEvent) {
        let mut inner = self.inner.lock();
        if inner.events.len() >= self.capacity {
            let _ = inner.events.pop_front();
            inner.dropped = inner.dropped.saturating_add(1);
        }
        inner.events.push_back(event);
    }

    /// Removes the next event, or reports a coalesced overflow warning first.
    ///
    /// After a warning, the next call returns a real queued event before another warning can be
    /// emitted. This guarantees progress even while the producer keeps the queue full.
    fn pop(&self) -> Option<QueuedEvent> {
        let mut inner = self.inner.lock();
        if inner.dropped > 0 && !inner.warned {
            inner.warned = true;
            let dropped = std::mem::take(&mut inner.dropped);
            return Some(QueuedEvent::events_dropped(dropped));
        }
        let event = inner.events.pop_front();
        if event.is_some() {
            inner.warned = false;
        }
        event
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner.lock().events.len()
    }
}

/// Writes a queued event into the caller's struct and returns 1.
fn write_event(out: &mut FerrousEvent, event: QueuedEvent) -> c_int {
    out.struct_size = std::mem::size_of::<FerrousEvent>() as u32;
    out.kind = event.kind;
    out.code = event.code;
    out.subject_id = event.subject_id;
    out.payload_json = match event.payload_json {
        Some(json) => match CString::new(json) {
            Ok(string) => string.into_raw(),
            Err(_) => {
                // serde_json escapes NUL, so this cannot happen for an event payload we build.
                // Do not lose the event itself: leave the payload null and log the defect.
                log::error!(
                    "ferrous-ffi: event payload contained an interior NUL byte; payload omitted"
                );
                ptr::null_mut()
            }
        },
        None => ptr::null_mut(),
    };
    1
}

/// Polls at most one event into `out`.
///
/// Returns 1 when an event was written, 0 when the queue is empty, and `FERROUS_E_INVALID` (-1)
/// on invalid arguments. Call it from a timer on the GUI thread; it never blocks. Each call
/// drains the engine's queue first (when the engine lock is free), so polling also keeps the
/// engine queue short.
///
/// If the FFI queue overflowed, an `FERROUS_EV_EVENTS_DROPPED` event is returned before the
/// remaining queued events.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `FerrousEvent`. If
/// `out.struct_size` is non-zero it must be at least `sizeof(FerrousEvent)`. A non-null
/// `out.payload_json` from a previous poll must be freed with `ferrous_string_free` before the
/// next poll overwrites it.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_poll_event(
    handle: *mut crate::engine::FerrousEngine,
    out: *mut FerrousEvent,
) -> c_int {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null FerrousEvent output");
            return FERROUS_E_INVALID;
        }
        // SAFETY: out is writable per the caller's contract.
        let out_event = unsafe { &mut *out };
        if out_event.struct_size != 0
            && (out_event.struct_size as usize) < std::mem::size_of::<FerrousEvent>()
        {
            set_last_error("FerrousEvent.struct_size is smaller than this ABI expects");
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller passes a live handle or null; `as_ref` checks null.
        let handle = match unsafe { crate::engine::as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // Drain the engine queue outside the queue lock; `pump_events` locks the engine slot
        // only for the duration of `Engine::drain_events()`.
        handle.inner.pump_events();
        match handle.inner.events.pop() {
            Some(event) => write_event(out_event, event),
            None => 0,
        }
    })
}

/// Reads the calling thread's last ABI error into `buf` as UTF-8.
///
/// Returns the number of bytes written (excluding the NUL), 0 when there was no error, or
/// `FERROUS_E_INVALID` for a null buffer / zero capacity. The message is truncated on a UTF-8
/// boundary if `cap` is too small. `buf` is caller-owned; Rust never frees it.
///
/// # Safety
/// `buf` must be null or writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn ferrous_last_error(buf: *mut c_char, cap: usize) -> i32 {
    crate::error::guard(|| {
        if buf.is_null() || cap == 0 {
            return FERROUS_E_INVALID;
        }
        // SAFETY: buf is writable for cap bytes per the contract.
        unsafe { *buf = 0 };
        let Some(message) = crate::error::last_error_message() else {
            return 0;
        };
        let bytes = message.as_bytes();
        let mut take = bytes.len().min(cap - 1);
        while take > 0 && !message.is_char_boundary(take) {
            take -= 1;
        }
        // SAFETY: take <= cap - 1 and both pointers are valid for `take` bytes.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast::<u8>(), take);
            *buf.add(take) = 0;
        }
        take as i32
    })
}

/// Frees a string returned by this ABI with `ferrous_string_free`.
///
/// Passing null is a no-op. Never call this on `ferrous_version_string`, on a caller-owned
/// buffer, or twice on the same pointer.
///
/// # Safety
/// `s` must be null or a pointer returned by this ABI that has not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    // SAFETY: the pointer came from CString::into_raw inside this crate (documented contract).
    let _ = std::panic::catch_unwind(|| unsafe {
        drop(std::ffi::CString::from_raw(s));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(message: &str) -> QueuedEvent {
        QueuedEvent::from_engine_event(EngineEvent::Info(message.to_string()))
    }

    fn error(message: &str) -> QueuedEvent {
        QueuedEvent::from_engine_event(EngineEvent::Error(message.to_string()))
    }

    #[test]
    fn engine_event_kinds_map_to_stable_codes() {
        let mapped = info("hello");
        assert_eq!(mapped.kind, FERROUS_EV_INFO);
        assert_eq!(mapped.code, FERROUS_OK);
        let payload: serde_json::Value =
            serde_json::from_str(mapped.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "info");
        assert_eq!(payload["message"], "hello");

        let mapped = error("boom");
        assert_eq!(mapped.kind, FERROUS_EV_ERROR);
        assert_eq!(mapped.code, FERROUS_E_ENGINE);
        let payload: serde_json::Value =
            serde_json::from_str(mapped.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "error");
        assert_eq!(payload["message"], "boom");
    }

    #[test]
    fn output_events_carry_the_documented_payloads() {
        let started = QueuedEvent::output_started(
            7,
            "record",
            Some("C:\\rec\\a.mkv"),
            Some("C:\\rec\\a.mkv"),
            None,
        );
        assert_eq!(started.kind, FERROUS_EV_OUTPUT_STARTED);
        assert_eq!(started.code, FERROUS_OK);
        assert_eq!(started.subject_id, 7);
        let payload: serde_json::Value =
            serde_json::from_str(started.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "output_started");
        assert_eq!(payload["output"], "record");
        assert_eq!(payload["path"], "C:\\rec\\a.mkv");
        assert!(payload["warning"].is_null());

        let stopped = QueuedEvent::output_stopped(
            7,
            "record",
            Some("target"),
            None,
            1.25,
            Some(4096),
            Some("truncated"),
        );
        assert_eq!(stopped.kind, FERROUS_EV_OUTPUT_STOPPED);
        let payload: serde_json::Value =
            serde_json::from_str(stopped.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "output_stopped");
        assert_eq!(payload["elapsed_secs"], 1.25);
        assert_eq!(payload["bytes"], 4096);
        assert_eq!(payload["error"], "truncated");
        // A clean stop reports no error and no known size without inventing one.
        let clean = QueuedEvent::output_stopped(2, "stream", Some("target"), None, 0.0, None, None);
        let payload: serde_json::Value =
            serde_json::from_str(clean.payload_json.as_deref().unwrap()).unwrap();
        assert!(payload["bytes"].is_null());
        assert!(payload["error"].is_null());

        let failed = QueuedEvent::output_failed(3, "replay", "start", FERROUS_E_ENGINE, "boom");
        assert_eq!(failed.kind, FERROUS_EV_OUTPUT_FAILED);
        assert_eq!(failed.code, FERROUS_E_ENGINE);
        assert_eq!(failed.subject_id, 3);
        let payload: serde_json::Value =
            serde_json::from_str(failed.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "output_failed");
        assert_eq!(payload["phase"], "start");
        assert_eq!(payload["message"], "boom");
    }

    #[test]
    fn studio_events_map_to_their_own_codes_and_payloads() {
        let mode =
            QueuedEvent::from_engine_event(EngineEvent::StudioModeStateChanged { enabled: true });
        assert_eq!(mode.kind, FERROUS_EV_STUDIO_MODE_CHANGED);
        assert_eq!(mode.code, FERROUS_OK);
        let payload: serde_json::Value =
            serde_json::from_str(mode.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "studio_mode_state_changed");
        assert_eq!(payload["enabled"], true);

        let named = QueuedEvent::from_engine_event(EngineEvent::CurrentPreviewSceneChanged {
            scene: Some("Intro".into()),
        });
        assert_eq!(named.kind, FERROUS_EV_PREVIEW_SCENE_CHANGED);
        let payload: serde_json::Value =
            serde_json::from_str(named.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "current_preview_scene_changed");
        assert_eq!(payload["scene"], "Intro");

        let cleared =
            QueuedEvent::from_engine_event(EngineEvent::CurrentPreviewSceneChanged { scene: None });
        let payload: serde_json::Value =
            serde_json::from_str(cleared.payload_json.as_deref().unwrap()).unwrap();
        assert!(payload["scene"].is_null());
        // 13 and 14 stay free for the transition events.
        assert!(![13, 14].contains(&FERROUS_EV_STUDIO_MODE_CHANGED));
        assert!(![13, 14].contains(&FERROUS_EV_PREVIEW_SCENE_CHANGED));
    }

    #[test]
    fn queue_preserves_order() {
        let queue = EventQueue::with_capacity(8);
        queue.push(info("one"));
        queue.push(info("two"));
        queue.push(info("three"));

        for expected in ["one", "two", "three"] {
            let event = queue.pop().expect("one event");
            let payload: serde_json::Value =
                serde_json::from_str(event.payload_json.as_deref().unwrap()).unwrap();
            assert_eq!(payload["message"], expected);
        }
        assert!(queue.pop().is_none());
    }

    #[test]
    fn overflow_keeps_the_newest_and_reports_dropped_events() {
        let queue = EventQueue::with_capacity(2);
        queue.push(info("one"));
        queue.push(info("two"));
        queue.push(info("three"));
        assert_eq!(queue.len(), 2);

        let warning = queue.pop().expect("overflow warning first");
        assert_eq!(warning.kind, FERROUS_EV_EVENTS_DROPPED);
        assert_eq!(warning.code, FERROUS_OK);
        let payload: serde_json::Value =
            serde_json::from_str(warning.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["kind"], "events_dropped");
        assert_eq!(payload["dropped"], 1);

        // The oldest event was discarded; the two newest remain, in order.
        let second = queue.pop().expect("two");
        let second: serde_json::Value =
            serde_json::from_str(second.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(second["message"], "two");
        let third = queue.pop().expect("three");
        let third: serde_json::Value =
            serde_json::from_str(third.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(third["message"], "three");
        assert!(queue.pop().is_none());
    }

    #[test]
    fn overflow_warning_coalesces_all_drops_since_the_last_poll() {
        let queue = EventQueue::with_capacity(1);
        for message in ["one", "two", "three", "four"] {
            queue.push(info(message));
        }
        let warning = queue.pop().expect("overflow warning");
        let payload: serde_json::Value =
            serde_json::from_str(warning.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(payload["dropped"], 3);

        let last = queue.pop().expect("four");
        let last: serde_json::Value =
            serde_json::from_str(last.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(last["message"], "four");
    }

    #[test]
    fn a_permanently_full_queue_still_delivers_real_events() {
        let queue = EventQueue::with_capacity(1);
        queue.push(info("one"));
        queue.push(info("two"));
        queue.push(info("three"));

        // The first pop reports the drops.
        let warning = queue.pop().expect("overflow warning");
        assert_eq!(warning.kind, FERROUS_EV_EVENTS_DROPPED);

        // Even if the producer keeps the queue full, the next pop is a real event, not another
        // warning. Alternate after that: event, warning, event...
        queue.push(info("four"));
        let event = queue.pop().expect("a real event after the warning");
        assert_eq!(event.kind, FERROUS_EV_INFO);
        let event: serde_json::Value =
            serde_json::from_str(event.payload_json.as_deref().unwrap()).unwrap();
        assert_eq!(event["message"], "four");
    }
}
