//! `ferrous-remote-ffi`: the obs-websocket remote-control server for the Qt shell.
//!
//! This crate is a **transport and a queue**. It owns the listener, the clients and a bounded
//! table of calls waiting for the host; it knows nothing about scenes, inputs or outputs. The shell
//! polls calls, runs them against the engine (or refuses them), and replies.
//!
//! Conventions: functions returning `int32_t` return 0 or more, or a negative
//! `FERROUS_REMOTE_E_*` code with the reason in `ferrous_remote_last_error()`. Strings out are
//! Rust-owned and freed with `ferrous_remote_string_free`. Strings in are non-empty NUL-terminated
//! UTF-8. No panic crosses the ABI. Nothing here ever logs or returns the password.

#![allow(clippy::missing_safety_doc)]

mod error;
mod server;
mod strings;

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use error::*;
use server::{lock, Config, Inner, Params, WakeGate};
use strings::{input_str, write_string};

pub use error::{
    FerrousRemoteCode, FERROUS_REMOTE_ABI_VERSION, FERROUS_REMOTE_E_INVALID,
    FERROUS_REMOTE_E_NOT_RUNNING, FERROUS_REMOTE_E_PANIC, FERROUS_REMOTE_E_TOO_LARGE,
    FERROUS_REMOTE_E_UNKNOWN_CALL, FERROUS_REMOTE_OK,
};

/// `ferrous_remote_poll_state`: the listener is being bound on the worker thread.
pub const FERROUS_REMOTE_STATE_STARTING: i32 = 0;
/// `ferrous_remote_poll_state`: listening.
pub const FERROUS_REMOTE_STATE_RUNNING: i32 = 1;
/// `ferrous_remote_poll_state`: the bind failed; see `status_json` `last_error`.
pub const FERROUS_REMOTE_STATE_FAILED: i32 = 2;
/// `ferrous_remote_poll_state`: stopped by `ferrous_remote_stop`.
pub const FERROUS_REMOTE_STATE_STOPPED: i32 = 3;

/// Most calls one `ferrous_remote_poll_call` returns.
pub const FERROUS_REMOTE_POLL_MAX: u32 = 64;

/// Called on the **server's worker thread** (never a client thread) after a call was queued or the
/// state changed to RUNNING or FAILED. Post to the GUI thread and return. Do not block, and do not
/// call any `ferrous_remote_*` function from it. After `ferrous_remote_stop` returns it is never
/// called again.
pub type FerrousRemoteWakeFn = Option<unsafe extern "C" fn(user: *mut c_void)>;

/// One queued request, as filled in by `ferrous_remote_poll_call`.
///
/// Zero the array or set `struct_size = sizeof(FerrousRemoteCall)` before the call.
#[repr(C)]
#[derive(Debug)]
pub struct FerrousRemoteCall {
    /// `sizeof` this struct; 0 is accepted on input.
    pub struct_size: u32,
    /// Always 0.
    pub reserved: u32,
    /// Opaque; pass it to `ferrous_remote_reply`. Valid for 5 seconds.
    pub call_id: u64,
    /// `{"requestType": "...", "requestData": {...}}`. Free with `ferrous_remote_string_free`.
    pub request_json: *mut c_char,
}

/// A started server. Opaque to C.
pub struct FerrousRemote {
    _private: u8,
}

const VERSION_STRING: &CStr = c"ferrous-remote-ffi 1.0.0 (obs-websocket 5.5.0, rpc 1)";

fn registry() -> &'static Mutex<HashMap<usize, Arc<Inner>>> {
    static R: OnceLock<Mutex<HashMap<usize, Arc<Inner>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Looks a handle up. A stale, foreign or null pointer is an error, never a dereference.
fn get(handle: *mut FerrousRemote) -> Result<Arc<Inner>, FerrousRemoteCode> {
    if handle.is_null() {
        return Err(fail(FERROUS_REMOTE_E_INVALID, "null handle"));
    }
    lock(registry())
        .get(&(handle as usize))
        .cloned()
        .ok_or_else(|| fail(FERROUS_REMOTE_E_INVALID, "unknown or already freed handle"))
}

/// ABI generation, `major << 16 | minor` (0x00010000). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_remote_abi_version() -> u32 {
    guard_value(0, || FERROUS_REMOTE_ABI_VERSION)
}

/// Static version text. Do not free.
#[no_mangle]
pub extern "C" fn ferrous_remote_version_string() -> *const c_char {
    VERSION_STRING.as_ptr()
}

/// The calling thread's most recent error message, or NULL. Rust-owned: valid until the next call
/// on this thread, do not free. A successful call does NOT clear it.
#[no_mangle]
pub extern "C" fn ferrous_remote_last_error() -> *const c_char {
    thread_local! {
        static HOLD: std::cell::RefCell<Option<CString>> = const { std::cell::RefCell::new(None) };
    }
    guard_value(std::ptr::null(), || {
        HOLD.with(|h| {
            let c = last_error_message().and_then(|m| CString::new(m.replace('\0', " ")).ok());
            *h.borrow_mut() = c;
            h.borrow().as_ref().map_or(std::ptr::null(), |c| c.as_ptr())
        })
    })
}

/// Frees a string returned by this library. NULL is ignored.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

fn parse_config(text: &str) -> Result<Config, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("config is not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("config must be a JSON object")?;
    for k in obj.keys() {
        if !matches!(k.as_str(), "port" | "password" | "allow_network" | "tls") {
            return Err(format!("unknown config key '{k}'"));
        }
    }
    let port = match obj.get("port") {
        None => ferrous_remote::DEFAULT_PORT,
        Some(p) => p
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or("port must be a whole number from 0 to 65535 (0 picks a free port)")?,
    };
    let password = match obj.get("password") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.chars().count() <= 1024 => (!s.is_empty()).then(|| s.clone()),
        Some(Value::String(_)) => return Err("password is longer than 1024 characters".into()),
        Some(_) => return Err("password must be a string or null".into()),
    };
    let allow_network = match obj.get("allow_network") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("allow_network must be true or false".into()),
    };
    if allow_network && password.is_none() {
        return Err("a password is required to let other PCs connect".into());
    }
    let tls = match obj.get("tls") {
        None | Some(Value::Null) => None,
        Some(Value::Object(o)) => {
            for k in o.keys() {
                if !matches!(k.as_str(), "cert_pem" | "key_pem") {
                    return Err(format!("unknown tls key '{k}'"));
                }
            }
            let path = |key: &str| match o.get(key) {
                Some(Value::String(s)) if !s.is_empty() => Ok(std::path::PathBuf::from(s)),
                Some(Value::String(_)) => Err(format!("tls.{key} must not be empty")),
                Some(_) => Err(format!("tls.{key} must be a file path string")),
                None => Err(format!("tls.{key} is required")),
            };
            Some(ferrous_remote::TlsConfig {
                cert_pem: path("cert_pem")?,
                key_pem: path("key_pem")?,
            })
        }
        Some(_) => return Err("tls must be an object with cert_pem and key_pem, or null".into()),
    };
    Ok(Config {
        port,
        password,
        allow_network,
        tls,
    })
}

/// Starts the server and returns at once; the listener is bound on a worker thread. `config_json`:
/// `{"port": 0..65535, "password": "..."|null, "allow_network": bool,
/// "tls": {"cert_pem": "path", "key_pem": "path"}|null}`. Every key is optional (port 4455, no
/// password, this PC only, plain `ws://`); unknown keys are refused. `allow_network` with an empty
/// password is refused. Port 0 picks a free port; the bound port is in `status_json`.
///
/// `tls` switches the listener to `wss://` with the certificate and key in those PEM files. Both
/// paths are required; a missing or unreadable file fails the start (`state` `FAILED` and
/// `last_error` names the file) and the listener is never opened as plain `ws://`.
///
/// Poll `ferrous_remote_poll_state` (or read `status_json`) for STARTING, RUNNING or FAILED; the
/// OS or TLS error is `last_error` there. `wake` is called when the state becomes RUNNING or FAILED
/// and whenever a request is queued; `user` is passed back untouched and must stay valid until
/// `ferrous_remote_free` returns.
///
/// Returns NULL on a bad config (reason in `ferrous_remote_last_error`).
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_start(
    config_json: *const c_char,
    wake: FerrousRemoteWakeFn,
    user: *mut c_void,
) -> *mut FerrousRemote {
    guard_value(std::ptr::null_mut(), || {
        // SAFETY: forwarded contract.
        let text = match unsafe { input_str(config_json) } {
            Ok(t) => t,
            Err(_) => return std::ptr::null_mut(),
        };
        let cfg = match parse_config(text) {
            Ok(c) => c,
            Err(m) => {
                set_last_error(m);
                return std::ptr::null_mut();
            }
        };
        let gate = Arc::new(WakeGate::new(wake, user));
        let inner = Inner::new(&cfg, gate, Params::default());
        if let Err(e) = inner.spawn(cfg) {
            set_last_error(format!("could not start the worker thread: {e}"));
            return std::ptr::null_mut();
        }
        let handle = Box::into_raw(Box::new(FerrousRemote { _private: 0 }));
        lock(registry()).insert(handle as usize, inner);
        handle
    })
}

/// Stops the listener and every client, and answers every unanswered call with a 500. Returns when
/// that is done (the listener within about 50 ms; clients close within about 50 ms unless one is
/// inside a long `Sleep` batch). After it returns the wake callback is never called again. Safe to
/// call twice, and on a failed server. Do not call it from the wake callback.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_stop(handle: *mut FerrousRemote) -> FerrousRemoteCode {
    guard(|| {
        let inner = match get(handle) {
            Ok(i) => i,
            Err(c) => return c,
        };
        if inner.on_worker_thread() {
            return fail(
                FERROUS_REMOTE_E_INVALID,
                "do not stop the server from its wake callback",
            );
        }
        inner.stop();
        FERROUS_REMOTE_OK
    })
}

/// Stops (as `ferrous_remote_stop`) then frees the handle. The handle is invalid afterwards;
/// freeing it again, or using it, returns `FERROUS_REMOTE_E_INVALID` rather than crashing.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_free(handle: *mut FerrousRemote) {
    guard_value((), || {
        let Ok(inner) = get(handle) else { return };
        if inner.on_worker_thread() {
            set_last_error("do not free the server from its wake callback");
            return;
        }
        inner.stop();
        if lock(registry()).remove(&(handle as usize)).is_some() {
            // SAFETY: allocated by `Box::new` in `ferrous_remote_start`, removed from the
            // registry exactly once, so this is the only owner.
            drop(unsafe { Box::from_raw(handle) });
        }
    })
}

/// The current state, one of `FERROUS_REMOTE_STATE_*`, or a negative error. Cheap; safe to call
/// from a timer.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_poll_state(handle: *mut FerrousRemote) -> i32 {
    guard(|| match get(handle) {
        Ok(i) => i32::from(i.state.load(SeqCst)),
        Err(c) => c,
    })
}

/// `{"state":"starting|running|failed|stopped","port":N,"clients":N,"allow_network":bool,
/// "has_password":bool,"tls":bool,"last_error":string|null,"pending_calls":N,"dropped_calls":N}`.
/// `tls` is true when the config asked for `wss://`: while `state` is `running` that is the bound
/// scheme, and otherwise `last_error` says why it is not listening. Never contains the password.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_status_json(
    handle: *mut FerrousRemote,
    out: *mut *mut c_char,
) -> FerrousRemoteCode {
    guard(|| {
        let inner = match get(handle) {
            Ok(i) => i,
            Err(c) => return c,
        };
        // SAFETY: forwarded contract.
        unsafe { write_string(out, &inner.status_json().to_string()) }
    })
}

/// Drains up to `max` (1 to 64) queued requests, oldest first, into `out[0..count]`. Returns the
/// count (0 when none are waiting), or a negative error. Each `request_json` is
/// `{"requestType": "...", "requestData": {...}}`; free it with `ferrous_remote_string_free`.
///
/// `dropped` (may be NULL) receives the number of requests refused with a 500 because the queue was
/// full since the previous poll. You must answer each call with `ferrous_remote_reply` within 5
/// seconds of it being queued.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_poll_call(
    handle: *mut FerrousRemote,
    out: *mut FerrousRemoteCall,
    max: u32,
    dropped: *mut u64,
) -> i32 {
    guard(|| {
        let inner = match get(handle) {
            Ok(i) => i,
            Err(c) => return c,
        };
        if out.is_null() || max == 0 || max > FERROUS_REMOTE_POLL_MAX {
            return fail(
                FERROUS_REMOTE_E_INVALID,
                format!("out must not be null and max must be 1 to {FERROUS_REMOTE_POLL_MAX}"),
            );
        }
        let size = std::mem::size_of::<FerrousRemoteCall>() as u32;
        // SAFETY: the caller provides `max` writable elements.
        let first = unsafe { &*out };
        if first.struct_size != 0 && first.struct_size != size {
            return fail(
                FERROUS_REMOTE_E_INVALID,
                "struct_size does not match this library",
            );
        }
        if !dropped.is_null() {
            // SAFETY: non-null and writable per the contract.
            unsafe { *dropped = inner.take_dropped() };
        }
        let calls = inner.take_calls(max as usize);
        for (i, (id, json)) in calls.iter().enumerate() {
            let text = CString::new(json.replace('\0', " ")).unwrap_or_default();
            // SAFETY: i < max, and the caller provides `max` writable elements.
            unsafe {
                out.add(i).write(FerrousRemoteCall {
                    struct_size: size,
                    reserved: 0,
                    call_id: *id,
                    request_json: text.into_raw(),
                });
            }
        }
        calls.len() as i32
    })
}

fn parse_response(text: &str) -> Result<ferrous_remote::Reply, String> {
    if text.len() > 1024 * 1024 {
        return Err("response is larger than 1 MiB".into());
    }
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("response is not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("response must be a JSON object")?;
    let ok = obj
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or("response needs \"ok\": true or false")?;
    let allowed: &[&str] = if ok {
        &["ok", "data"]
    } else {
        &["ok", "code", "comment"]
    };
    if let Some(k) = obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!("unexpected key '{k}' in the response"));
    }
    if ok {
        return Ok(Ok(obj.get("data").cloned().unwrap_or(Value::Null)));
    }
    let code = obj
        .get("code")
        .and_then(Value::as_u64)
        .filter(|c| (101..=999).contains(c))
        .ok_or("an error response needs \"code\" from 101 to 999")? as u16;
    let comment = match obj.get("comment") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.chars().count() <= 1024 => s.clone(),
        Some(_) => return Err("comment must be a string of at most 1024 characters".into()),
    };
    Ok(Err((code, comment)))
}

/// Answers a polled call. `response_json` is `{"ok":true,"data":{...}}` (`data` optional) or
/// `{"ok":false,"code":401,"comment":"..."}` (`code` 101 to 999, an obs-websocket request status).
/// A malformed response is refused and the call stays pending. Returns
/// `FERROUS_REMOTE_E_UNKNOWN_CALL` for an id that never existed, was already answered, or timed
/// out; that is not a failure of the host.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_reply(
    handle: *mut FerrousRemote,
    call_id: u64,
    response_json: *const c_char,
) -> FerrousRemoteCode {
    guard(|| {
        let inner = match get(handle) {
            Ok(i) => i,
            Err(c) => return c,
        };
        // SAFETY: forwarded contract.
        let text = match unsafe { input_str(response_json) } {
            Ok(t) => t,
            Err(c) => return c,
        };
        let reply = match parse_response(text) {
            Ok(r) => r,
            Err(m) => {
                let code = if text.len() > 1024 * 1024 {
                    FERROUS_REMOTE_E_TOO_LARGE
                } else {
                    FERROUS_REMOTE_E_INVALID
                };
                return fail(code, m);
            }
        };
        if inner.answer(call_id, reply) {
            FERROUS_REMOTE_OK
        } else {
            fail(
                FERROUS_REMOTE_E_UNKNOWN_CALL,
                format!("no pending call {call_id} (answered already, or timed out after 5 s)"),
            )
        }
    })
}

/// Sends an obs-websocket event to every connected client that subscribed to `intent`.
/// `event_type` is the event name (`"CurrentProgramSceneChanged"`), `intent` is exactly one
/// obs-websocket `EventSubscription` bit (General 1, Config 2, Scenes 4, Inputs 8, Transitions 16,
/// Filters 32, Outputs 64, SceneItems 128, MediaInputs 256, Vendors 512, Ui 1024): a client
/// receives the event only if it requested that bit when it identified. `data_json` is a JSON
/// object (or `null`). `FERROUS_REMOTE_E_NOT_RUNNING` while the server is not listening.
#[no_mangle]
pub unsafe extern "C" fn ferrous_remote_emit(
    handle: *mut FerrousRemote,
    event_type: *const c_char,
    intent: u64,
    data_json: *const c_char,
) -> FerrousRemoteCode {
    guard(|| {
        let inner = match get(handle) {
            Ok(i) => i,
            Err(c) => return c,
        };
        // SAFETY: forwarded contract.
        let (name, data) = match unsafe { (input_str(event_type), input_str(data_json)) } {
            (Ok(n), Ok(d)) => (n, d),
            (Err(c), _) | (_, Err(c)) => return c,
        };
        if name.chars().count() > 128 || name.chars().any(|c| c.is_control()) {
            return fail(
                FERROUS_REMOTE_E_INVALID,
                "event_type is too long or has control characters",
            );
        }
        if intent == 0 || !intent.is_power_of_two() || intent & !ferrous_remote::intent::ALL != 0 {
            return fail(
                FERROUS_REMOTE_E_INVALID,
                "intent must be exactly one obs-websocket EventSubscription bit (1 to 1024)",
            );
        }
        if data.len() > 64 * 1024 {
            return fail(
                FERROUS_REMOTE_E_TOO_LARGE,
                "event data is larger than 64 KiB",
            );
        }
        let value: Value = match serde_json::from_str(data) {
            Ok(v @ (Value::Object(_) | Value::Null)) => v,
            Ok(_) => {
                return fail(
                    FERROUS_REMOTE_E_INVALID,
                    "event data must be a JSON object or null",
                )
            }
            Err(e) => {
                return fail(
                    FERROUS_REMOTE_E_INVALID,
                    format!("event data is not valid JSON: {e}"),
                )
            }
        };
        if inner.state.load(SeqCst) != server::STATE_RUNNING {
            return fail(FERROUS_REMOTE_E_NOT_RUNNING, "the server is not running");
        }
        if inner.emit(name, intent, value) {
            FERROUS_REMOTE_OK
        } else {
            fail(FERROUS_REMOTE_E_NOT_RUNNING, "the server is not running")
        }
    })
}
