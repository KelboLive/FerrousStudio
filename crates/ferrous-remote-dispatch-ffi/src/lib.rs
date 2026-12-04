//! C ABI over [`ferrous_remote_dispatch`]: one host callback, one shaped reply.
//!
//! The Qt shell already gets `RemoteCall`s from `ferrous_remote_ffi` and answers them with
//! `ferrous_remote_reply`. This crate turns `{ "requestType", "requestData" }` into that reply
//! shape (`{ "ok": true, "data": ... }` or `{ "ok": false, "code": ..., "comment": ... }`) and
//! asks the shell for the host data it needs through a single callback. Nothing here talks to the
//! engine, the network or the window system.
//!
//! ## The callback
//!
//! ```c
//! int32_t host(void *user, const char *op, const char *args_json,
//!              char *result_json, uint32_t result_capacity);
//! ```
//!
//! `op` is a stable name (`app_version`, `stats`, `scenes`, `set_program_scene`, ...) documented
//! in the dispatcher's README; `args_json` is the JSON argument (or `null`). Write the JSON result
//! into `result_json` (NUL-terminated) and return the number of bytes written. Return a negative
//! value on failure and put the message in the same buffer. The buffer is 64 KiB; a longer result
//! is truncated by the shell's own code or reported as an error, never read past the end.
//!
//! The callback runs on the thread that called `ferrous_remote_dispatch_json` (the Qt GUI thread
//! or its poll worker). It must not call back into this library.
//!
//! ## Strings
//!
//! Every `char **out` is Rust-owned: free it with [`ferrous_remote_dispatch_string_free`].
//! [`ferrous_remote_dispatch_last_error`] returns a thread-local message that is valid until the
//! next call on that thread; it is not cleared by a success.

use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use ferrous_remote_dispatch::{dispatch, HostError, JsonHost, StudioInput, Tracker};
use serde_json::{json, Value};

/// `major << 16 | minor`.
pub const FERROUS_DISPATCH_ABI_VERSION: u32 = 0x0001_0000;

pub const FERROUS_DISPATCH_OK: i32 = 0;
pub const FERROUS_DISPATCH_E_INVALID: i32 = -1;
pub const FERROUS_DISPATCH_E_PANIC: i32 = -2;
pub const FERROUS_DISPATCH_E_INTERNAL: i32 = -3;

/// The host callback writes at most this many bytes (including the NUL).
pub const FERROUS_DISPATCH_HOST_BUFFER: usize = 64 * 1024;

/// `int32_t host(void *user, const char *op, const char *args_json, char *result_json,
/// uint32_t result_capacity)`. Returns the bytes written, or a negative value for an error whose
/// message is in `result_json`.
pub type FerrousHostCallFn = unsafe extern "C" fn(
    user: *mut c_void,
    op: *const c_char,
    args_json: *const c_char,
    result_json: *mut c_char,
    result_capacity: u32,
) -> i32;

/// The callback and its opaque user pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FerrousRemoteHostCall {
    pub call: Option<
        unsafe extern "C" fn(
            user: *mut c_void,
            op: *const c_char,
            args_json: *const c_char,
            result_json: *mut c_char,
            result_capacity: u32,
        ) -> i32,
    >,
    pub user: *mut c_void,
}

/// Opaque change tracker handle.
pub struct FerrousRemoteTracker {
    inner: Tracker,
}

#[derive(Clone, Copy)]
struct Callback {
    call: FerrousHostCallFn,
    user: *mut c_void,
}

impl Callback {
    /// Runs one host operation. A negative return becomes a generic host failure (205); the
    /// message the host wrote is preserved.
    fn invoke(self, op: &str, args: Value) -> Result<Value, HostError> {
        let op = CString::new(op).map_err(|_| HostError::new("host operation contains a NUL"))?;
        let args = CString::new(args.to_string())
            .map_err(|_| HostError::new("host arguments contain a NUL"))?;
        let mut buffer = vec![0u8; FERROUS_DISPATCH_HOST_BUFFER];
        // SAFETY: the callback contract gives us the buffer and its capacity; the pointers are
        // valid for the duration of the call.
        let written = unsafe {
            (self.call)(
                self.user,
                op.as_ptr(),
                args.as_ptr(),
                buffer.as_mut_ptr().cast::<c_char>(),
                FERROUS_DISPATCH_HOST_BUFFER as u32,
            )
        };
        if written < 0 {
            let message = read_c_text(&buffer);
            return Err(HostError::new(if message.is_empty() {
                format!("host callback failed ({written})")
            } else {
                message
            }));
        }
        let len = (written as usize).min(FERROUS_DISPATCH_HOST_BUFFER - 1);
        let text = std::str::from_utf8(&buffer[..len])
            .map_err(|e| HostError::new(format!("host result is not UTF-8: {e}")))?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text)
            .map_err(|e| HostError::new(format!("host result is not JSON: {e}")))
    }
}

/// Copies a NUL-terminated buffer as text, stopping at the first NUL.
fn read_c_text(buffer: &[u8]) -> String {
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn set_last_error(message: impl AsRef<str>) {
    let text = CString::new(message.as_ref()).unwrap_or_default();
    LAST_ERROR.with(|slot| *slot.borrow_mut() = Some(text));
}

fn guard(body: impl FnOnce() -> i32) -> i32 {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(code) => code,
        Err(_) => {
            set_last_error("panic across the dispatch ABI boundary");
            FERROUS_DISPATCH_E_PANIC
        }
    }
}

/// Writes a Rust string to `out`. Returns `FERROUS_DISPATCH_OK` or an error code.
///
/// # Safety
/// `out` must be null or writable for one `char*`.
unsafe fn write_string(out: *mut *mut c_char, text: &str) -> i32 {
    if out.is_null() {
        set_last_error("null output string pointer");
        return FERROUS_DISPATCH_E_INVALID;
    }
    // SAFETY: out is non-null and writable per the caller's contract.
    unsafe { *out = ptr::null_mut() };
    match CString::new(text) {
        Ok(value) => {
            // SAFETY: out is writable.
            unsafe { *out = value.into_raw() };
            FERROUS_DISPATCH_OK
        }
        Err(_) => {
            set_last_error("reply contains a NUL byte");
            FERROUS_DISPATCH_E_INTERNAL
        }
    }
}

/// The crate's ABI version (`0x00010000`). Refuse to run on a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_remote_dispatch_ffi_abi_version() -> u32 {
    FERROUS_DISPATCH_ABI_VERSION
}

/// A static version string. Do not free it.
#[no_mangle]
pub extern "C" fn ferrous_remote_dispatch_ffi_version_string() -> *const c_char {
    concat!(
        "ferrous-remote-dispatch-ffi ",
        env!("CARGO_PKG_VERSION"),
        " (ABI 1.0)"
    )
    .as_ptr()
    .cast::<c_char>()
}

/// The calling thread's last failure message, valid until the next call on that thread.
/// Returns NULL when nothing has failed there.
#[no_mangle]
pub extern "C" fn ferrous_remote_dispatch_last_error() -> *const c_char {
    LAST_ERROR.with(|slot| match slot.borrow().as_ref() {
        Some(text) => text.as_ptr(),
        None => ptr::null(),
    })
}

/// Frees a string this library returned. `NULL` is ignored.
///
/// # Safety
/// `text` must come from this library and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_dispatch_string_free(text: *mut c_char) {
    if !text.is_null() {
        // SAFETY: the caller passes a pointer this library allocated with CString::into_raw.
        drop(unsafe { CString::from_raw(text) });
    }
}

/// Answers one `RemoteCall`.
///
/// `request_json` is `{ "requestType": "...", "requestData": ... }` exactly as
/// `ferrous_remote_poll_call` returned it. `out_reply` receives
/// `{ "ok": true, "data": ... }` or `{ "ok": false, "code": 205, "comment": "..." }`, ready for
/// `ferrous_remote_reply`. Free it with [`ferrous_remote_dispatch_string_free`].
///
/// # Safety
/// `request_json` must be a NUL-terminated UTF-8 string, `call` must point to a live
/// [`FerrousRemoteHostCall`], and `out_reply` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_dispatch_json(
    request_json: *const c_char,
    call: *const FerrousRemoteHostCall,
    out_reply: *mut *mut c_char,
) -> i32 {
    guard(|| {
        if request_json.is_null() || call.is_null() || out_reply.is_null() {
            set_last_error("null request, host callback or output pointer");
            return FERROUS_DISPATCH_E_INVALID;
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let text = match unsafe { CStr::from_ptr(request_json) }.to_str() {
            Ok(text) => text,
            Err(_) => {
                set_last_error("the request is not UTF-8");
                return FERROUS_DISPATCH_E_INVALID;
            }
        };
        let request: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(e) => {
                set_last_error(format!("the request is not JSON: {e}"));
                return FERROUS_DISPATCH_E_INVALID;
            }
        };
        let Some(request_type) = request.get("requestType").and_then(Value::as_str) else {
            set_last_error("the request has no requestType string");
            return FERROUS_DISPATCH_E_INVALID;
        };
        let request_data = request.get("requestData").cloned().unwrap_or(Value::Null);
        // SAFETY: the caller guarantees a live callback struct.
        let host_call = unsafe { &*call };
        let Some(callback) = host_call.call.map(|call| Callback {
            call,
            user: host_call.user,
        }) else {
            set_last_error("the host callback is null");
            return FERROUS_DISPATCH_E_INVALID;
        };
        let host = JsonHost::new(move |op, args| callback.invoke(op, args));
        let reply = dispatch(request_type, &request_data, &host);
        let json = match reply {
            Ok(data) => json!({ "ok": true, "data": data }),
            Err((code, comment)) => json!({ "ok": false, "code": code, "comment": comment }),
        };
        // SAFETY: out_reply is writable per the contract.
        unsafe { write_string(out_reply, &json.to_string()) }
    })
}

/// Creates a change tracker. It holds the last observed state, so the shell can call
/// `ferrous_remote_tracker_poll` once per UI tick and emit what changed.
#[no_mangle]
pub extern "C" fn ferrous_remote_tracker_new() -> *mut FerrousRemoteTracker {
    Box::into_raw(Box::new(FerrousRemoteTracker {
        inner: Tracker::new(),
    }))
}

/// Polls the host for state changes.
///
/// Writes `{ "events": [ { "eventType", "eventIntent", "eventData" } ] }`; `eventIntent` is the
/// obs-websocket subscription bit. The first poll after creation (or after reset) returns an empty
/// list: there is no baseline yet. Free the string with [`ferrous_remote_dispatch_string_free`].
///
/// # Safety
/// `tracker` must come from [`ferrous_remote_tracker_new`], `call` must point to a live
/// [`FerrousRemoteHostCall`], and `out_events` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_tracker_poll(
    tracker: *mut FerrousRemoteTracker,
    call: *const FerrousRemoteHostCall,
    out_events: *mut *mut c_char,
) -> i32 {
    guard(|| {
        if tracker.is_null() || call.is_null() || out_events.is_null() {
            set_last_error("null tracker, host callback or output pointer");
            return FERROUS_DISPATCH_E_INVALID;
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let host_call = unsafe { &*call };
        let Some(callback) = host_call.call.map(|call| Callback {
            call,
            user: host_call.user,
        }) else {
            set_last_error("the host callback is null");
            return FERROUS_DISPATCH_E_INVALID;
        };
        let host = JsonHost::new(move |op, args| callback.invoke(op, args));
        // SAFETY: the pointer came from Box::into_raw in tracker_new and is live.
        let tracker = unsafe { &mut *tracker };
        let events: Vec<Value> = tracker
            .inner
            .observe_host(&host)
            .into_iter()
            .map(|event| event.to_json())
            .collect();
        let json = json!({ "events": events });
        // SAFETY: out_events is writable per the contract.
        unsafe { write_string(out_events, &json.to_string()) }
    })
}

/// `kind` for [`ferrous_remote_tracker_studio_event`]: studio mode was switched; `enabled` is the
/// new state.
pub const FERROUS_DISPATCH_STUDIO_MODE: i32 = 1;
/// `kind` for [`ferrous_remote_tracker_studio_event`]: the preview scene changed; `scene` is its
/// name, or NULL when studio mode went off.
pub const FERROUS_DISPATCH_STUDIO_PREVIEW: i32 = 2;

/// Feeds one engine-reported studio change (`FERROUS_EV_STUDIO_MODE_CHANGED`,
/// `FERROUS_EV_PREVIEW_SCENE_CHANGED`) to the tracker and writes the events it makes, in the same
/// `{ "events": [...] }` shape as [`ferrous_remote_tracker_poll`] (often an empty list).
///
/// Optional: the poll reads the same state and never repeats a change this call already reported.
/// Nothing is emitted before the first poll (no baseline). `kind` is one of
/// `FERROUS_DISPATCH_STUDIO_MODE` / `FERROUS_DISPATCH_STUDIO_PREVIEW`; anything else is
/// `FERROUS_DISPATCH_E_INVALID`. `enabled` is read for the mode kind, `scene` (NUL-terminated UTF-8,
/// may be NULL) for the preview kind.
///
/// # Safety
/// `tracker` must come from [`ferrous_remote_tracker_new`]; `scene` must be NULL or NUL-terminated;
/// `out_events` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_tracker_studio_event(
    tracker: *mut FerrousRemoteTracker,
    kind: i32,
    enabled: u8,
    scene: *const c_char,
    out_events: *mut *mut c_char,
) -> i32 {
    guard(|| {
        if tracker.is_null() || out_events.is_null() {
            set_last_error("null tracker or output pointer");
            return FERROUS_DISPATCH_E_INVALID;
        }
        let input = match kind {
            FERROUS_DISPATCH_STUDIO_MODE => StudioInput::Mode {
                enabled: enabled != 0,
            },
            FERROUS_DISPATCH_STUDIO_PREVIEW => {
                let scene = if scene.is_null() {
                    None
                } else {
                    // SAFETY: non-null and NUL-terminated per the contract.
                    match unsafe { CStr::from_ptr(scene) }.to_str() {
                        Ok(text) => Some(text.to_owned()),
                        Err(_) => {
                            set_last_error("the scene name is not valid UTF-8");
                            return FERROUS_DISPATCH_E_INVALID;
                        }
                    }
                };
                StudioInput::Preview { scene }
            }
            _ => {
                set_last_error("unknown studio event kind");
                return FERROUS_DISPATCH_E_INVALID;
            }
        };
        // SAFETY: the pointer came from Box::into_raw in tracker_new and is live.
        let tracker = unsafe { &mut *tracker };
        let events: Vec<Value> = tracker
            .inner
            .observe_studio(input)
            .into_iter()
            .map(|event| event.to_json())
            .collect();
        // SAFETY: out_events is writable per the contract.
        unsafe { write_string(out_events, &json!({ "events": events }).to_string()) }
    })
}

/// Forgets the last observed state; the next poll emits nothing. Call when the server restarts.
///
/// # Safety
/// `tracker` must come from [`ferrous_remote_tracker_new`] and not be freed.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_tracker_reset(tracker: *mut FerrousRemoteTracker) {
    if !tracker.is_null() {
        // SAFETY: the pointer is live per the contract.
        unsafe { &mut *tracker }.inner.reset();
    }
}

/// Frees a tracker. `NULL` is ignored.
///
/// # Safety
/// `tracker` must come from [`ferrous_remote_tracker_new`] and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_tracker_free(tracker: *mut FerrousRemoteTracker) {
    if !tracker.is_null() {
        // SAFETY: the pointer came from Box::into_raw and is not used again.
        drop(unsafe { Box::from_raw(tracker) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Mutex;

    static MODE: AtomicU8 = AtomicU8::new(0);
    /// Serialises the tests that write [`MODE`]; the process-wide fake host reads it.
    static MODE_LOCK: Mutex<()> = Mutex::new(());

    fn mode_guard() -> std::sync::MutexGuard<'static, ()> {
        MODE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe extern "C" fn fake_host(
        _user: *mut c_void,
        op: *const c_char,
        _args: *const c_char,
        out: *mut c_char,
        capacity: u32,
    ) -> i32 {
        let op = unsafe { CStr::from_ptr(op) }.to_str().unwrap_or_default();
        if MODE.load(Ordering::SeqCst) == 2 {
            let message = b"host exploded";
            let cap = capacity as usize;
            for (i, byte) in message.iter().take(cap.saturating_sub(1)).enumerate() {
                unsafe { *out.add(i) = *byte as c_char };
            }
            return -1;
        }
        let changed = MODE.load(Ordering::SeqCst) == 1;
        let text = match op {
            "app_version" => "\"1.1.6\"".to_string(),
            "stats" => "{}".to_string(),
            "scenes" => format!(
                "[{{\"name\":\"{}\",\"uuid\":\"ferrous-scene-0\"}}]",
                if changed { "Second" } else { "Main" }
            ),
            "program_scene" => {
                if changed {
                    "\"Second\"".to_string()
                } else {
                    "\"Main\"".to_string()
                }
            }
            "studio" => match MODE.load(Ordering::SeqCst) {
                3 => "{\"enabled\":true,\"preview\":\"Main\"}".to_string(),
                4 => "{\"enabled\":true,\"preview\":\"Second\"}".to_string(),
                _ => "{\"enabled\":false,\"preview\":null}".to_string(),
            },
            "audio_inputs" => "[]".to_string(),
            "outputs" => "{}".to_string(),
            _ => "null".to_string(),
        };
        let cap = capacity as usize;
        let bytes = text.as_bytes();
        let len = bytes.len().min(cap.saturating_sub(1));
        for (i, byte) in bytes.iter().take(len).enumerate() {
            unsafe { *out.add(i) = *byte as c_char };
        }
        if cap > 0 {
            unsafe { *out.add(len) = 0 };
        }
        len as i32
    }

    fn callback() -> FerrousRemoteHostCall {
        FerrousRemoteHostCall {
            call: Some(fake_host),
            user: ptr::null_mut(),
        }
    }

    fn request(text: &str) -> CString {
        CString::new(text).unwrap()
    }

    fn reply(out: *mut c_char) -> Value {
        let text = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_owned();
        unsafe { ferrous_remote_dispatch_string_free(out) };
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn null_arguments_are_rejected() {
        let call = callback();
        let mut out: *mut c_char = ptr::null_mut();
        unsafe {
            assert_eq!(
                ferrous_remote_dispatch_json(ptr::null(), &call, &mut out),
                FERROUS_DISPATCH_E_INVALID
            );
            let req = request("{}");
            assert_eq!(
                ferrous_remote_dispatch_json(req.as_ptr(), ptr::null(), &mut out),
                FERROUS_DISPATCH_E_INVALID
            );
            assert_eq!(
                ferrous_remote_dispatch_json(req.as_ptr(), &call, ptr::null_mut()),
                FERROUS_DISPATCH_E_INVALID
            );
        }
        assert!(out.is_null());
    }

    #[test]
    fn get_version_is_shaped_for_reply() {
        let call = callback();
        let req = request(r#"{"requestType":"GetVersion","requestData":null}"#);
        let mut out: *mut c_char = ptr::null_mut();
        let code = unsafe { ferrous_remote_dispatch_json(req.as_ptr(), &call, &mut out) };
        assert_eq!(code, FERROUS_DISPATCH_OK);
        let json = reply(out);
        assert_eq!(json["ok"], true);
        assert!(json["data"]["obsVersion"].is_string());
    }

    #[test]
    fn the_new_requests_are_listed_and_an_unreported_transition_is_a_205() {
        let _guard = mode_guard();
        MODE.store(0, Ordering::SeqCst);
        let call = callback();
        let mut out: *mut c_char = ptr::null_mut();
        let req = request(r#"{"requestType":"GetVersion","requestData":{}}"#);
        let code = unsafe { ferrous_remote_dispatch_json(req.as_ptr(), &call, &mut out) };
        assert_eq!(code, FERROUS_DISPATCH_OK);
        let json = reply(out);
        let listed = json["data"]["availableRequests"].as_array().unwrap();
        assert_eq!(listed.len(), 49);
        assert!(listed.iter().any(|r| r == "SetSceneItemTransform"));
        // The fake host answers `null` to `current_transition`: the host does not report one.
        let mut out: *mut c_char = ptr::null_mut();
        let req = request(r#"{"requestType":"GetCurrentSceneTransition","requestData":{}}"#);
        let code = unsafe { ferrous_remote_dispatch_json(req.as_ptr(), &call, &mut out) };
        assert_eq!(code, FERROUS_DISPATCH_OK);
        let json = reply(out);
        assert_eq!(json["ok"], false);
        assert_eq!(json["code"], 205);
    }

    #[test]
    fn unknown_request_reports_not_supported() {
        let call = callback();
        let req = request(r#"{"requestType":"NoSuchRequest"}"#);
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_remote_dispatch_json(req.as_ptr(), &call, &mut out) },
            FERROUS_DISPATCH_OK
        );
        let json = reply(out);
        assert_eq!(json["ok"], false);
        assert_eq!(json["code"], 204);
    }

    #[test]
    fn host_failure_becomes_a_reply_code() {
        let _guard = mode_guard();
        MODE.store(2, Ordering::SeqCst);
        let call = callback();
        let req = request(
            r#"{"requestType":"SetCurrentProgramScene","requestData":{"sceneName":"Main"}}"#,
        );
        let mut out: *mut c_char = ptr::null_mut();
        assert_eq!(
            unsafe { ferrous_remote_dispatch_json(req.as_ptr(), &call, &mut out) },
            FERROUS_DISPATCH_OK
        );
        let json = reply(out);
        assert_eq!(json["ok"], false);
        assert!(json["code"].as_u64().unwrap() >= 101);
        MODE.store(0, Ordering::SeqCst);
    }

    #[test]
    fn tracker_emits_a_scene_change_after_the_baseline() {
        let _guard = mode_guard();
        MODE.store(0, Ordering::SeqCst);
        let call = callback();
        let tracker = ferrous_remote_tracker_new();
        let mut out: *mut c_char = ptr::null_mut();
        unsafe {
            assert_eq!(
                ferrous_remote_tracker_poll(tracker, &call, &mut out),
                FERROUS_DISPATCH_OK
            );
        }
        assert_eq!(reply(out)["events"].as_array().unwrap().len(), 0);

        MODE.store(1, Ordering::SeqCst);
        unsafe {
            assert_eq!(
                ferrous_remote_tracker_poll(tracker, &call, &mut out),
                FERROUS_DISPATCH_OK
            );
        }
        let events = reply(out);
        let list = events["events"].as_array().unwrap();
        assert!(!list.is_empty(), "a scene change must emit an event");
        assert_eq!(list[0]["eventType"], "CurrentProgramSceneChanged");
        assert_eq!(list[0]["eventData"]["sceneName"], "Second");

        unsafe { ferrous_remote_tracker_free(tracker) };
        MODE.store(0, Ordering::SeqCst);
    }

    #[test]
    fn tracker_emits_a_preview_scene_change_after_the_baseline() {
        let _guard = mode_guard();
        MODE.store(0, Ordering::SeqCst);
        let call = callback();
        let tracker = ferrous_remote_tracker_new();
        let mut out: *mut c_char = ptr::null_mut();
        let poll = |out: &mut *mut c_char| {
            unsafe {
                assert_eq!(
                    ferrous_remote_tracker_poll(tracker, &call, out),
                    FERROUS_DISPATCH_OK
                );
            }
            reply(*out)
        };

        // The baseline only records: studio off is no preview scene, so nothing is emitted.
        assert_eq!(poll(&mut out)["events"].as_array().unwrap().len(), 0);

        // Studio mode on starts the preview at the program scene ("Main"): both are new.
        MODE.store(3, Ordering::SeqCst);
        let events = poll(&mut out);
        let list = events["events"].as_array().unwrap();
        let kinds: Vec<_> = list
            .iter()
            .map(|e| e["eventType"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            ["CurrentPreviewSceneChanged", "StudioModeStateChanged"]
        );
        assert_eq!(list[0]["eventIntent"], 4, "preview scene is a Scenes event");
        assert_eq!(list[0]["eventData"]["sceneName"], "Main");

        // Only the preview moves: exactly one event, not one per poll.
        MODE.store(4, Ordering::SeqCst);
        let events = poll(&mut out);
        let list = events["events"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["eventType"], "CurrentPreviewSceneChanged");
        assert_eq!(list[0]["eventData"]["sceneName"], "Second");

        let events = poll(&mut out);
        assert_eq!(events["events"].as_array().unwrap().len(), 0);

        unsafe { ferrous_remote_tracker_free(tracker) };
        MODE.store(0, Ordering::SeqCst);
    }

    #[test]
    fn studio_events_feed_the_tracker_without_duplicates() {
        let _guard = mode_guard();
        MODE.store(0, Ordering::SeqCst);
        let call = callback();
        let tracker = ferrous_remote_tracker_new();
        let mut out: *mut c_char = ptr::null_mut();
        let scene = CString::new("Main").unwrap();
        unsafe {
            // No baseline yet: nothing is emitted.
            assert_eq!(
                ferrous_remote_tracker_studio_event(
                    tracker,
                    FERROUS_DISPATCH_STUDIO_MODE,
                    1,
                    ptr::null(),
                    &mut out
                ),
                FERROUS_DISPATCH_OK
            );
            assert_eq!(reply(out)["events"].as_array().unwrap().len(), 0);
            assert_eq!(
                ferrous_remote_tracker_poll(tracker, &call, &mut out),
                FERROUS_DISPATCH_OK
            );
            assert_eq!(reply(out)["events"].as_array().unwrap().len(), 0);

            // Studio on, as the engine reports it: mode, then preview.
            assert_eq!(
                ferrous_remote_tracker_studio_event(
                    tracker,
                    FERROUS_DISPATCH_STUDIO_MODE,
                    1,
                    ptr::null(),
                    &mut out
                ),
                FERROUS_DISPATCH_OK
            );
            let mode = reply(out);
            assert_eq!(mode["events"][0]["eventType"], "StudioModeStateChanged");
            assert_eq!(
                ferrous_remote_tracker_studio_event(
                    tracker,
                    FERROUS_DISPATCH_STUDIO_PREVIEW,
                    0,
                    scene.as_ptr(),
                    &mut out
                ),
                FERROUS_DISPATCH_OK
            );
            let preview = reply(out);
            assert_eq!(
                preview["events"][0]["eventType"],
                "CurrentPreviewSceneChanged"
            );
            assert_eq!(preview["events"][0]["eventData"]["sceneName"], "Main");

            // The poll that follows sees the same state and adds nothing.
            MODE.store(3, Ordering::SeqCst);
            assert_eq!(
                ferrous_remote_tracker_poll(tracker, &call, &mut out),
                FERROUS_DISPATCH_OK
            );
            assert_eq!(reply(out)["events"].as_array().unwrap().len(), 0);

            // Bad kind and null arguments.
            assert_eq!(
                ferrous_remote_tracker_studio_event(tracker, 99, 0, ptr::null(), &mut out),
                FERROUS_DISPATCH_E_INVALID
            );
            assert_eq!(
                ferrous_remote_tracker_studio_event(
                    ptr::null_mut(),
                    FERROUS_DISPATCH_STUDIO_MODE,
                    0,
                    ptr::null(),
                    &mut out
                ),
                FERROUS_DISPATCH_E_INVALID
            );
            ferrous_remote_tracker_free(tracker);
        }
        MODE.store(0, Ordering::SeqCst);
    }
}
