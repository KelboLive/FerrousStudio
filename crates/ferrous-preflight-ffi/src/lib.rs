//! `ferrous-preflight-ffi`: the "Pre-flight checks" step of the Qt Setup wizard.
//!
//! One run is one worker thread. `ferrous_preflight_start` returns at once; the host polls events
//! (STARTED, CHECK per finished check, then DONE, FAILED or CANCELLED) and reads the full result
//! with `ferrous_preflight_result_json`. The checks look at FFmpeg, its encoders, the streaming
//! server, the recording folder and the OBS plugin host. They never fix anything themselves (the
//! `fix` of a check is text for a button), except that a missing recording folder is created.
//!
//! Conventions: functions returning `int32_t` return 0 or more, or a negative
//! `FERROUS_PREFLIGHT_E_*` code with the reason in `ferrous_preflight_last_error()`. Strings out are
//! Rust-owned and freed with `ferrous_preflight_string_free`. Strings in are non-empty
//! NUL-terminated UTF-8. No panic crosses the ABI. The server URL, which can hold a stream key, is
//! parsed for scheme, host and port only and is never returned or logged.

#![allow(clippy::missing_safety_doc)]

mod checks;
mod config;
mod error;
mod locate;
mod proc;
mod session;
mod strings;

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, OnceLock};

use error::*;
use session::{lock, Session, WakeGate};
use strings::{input_str, write_string};

pub use error::{
    FerrousPreflightCode, FERROUS_PREFLIGHT_ABI_VERSION, FERROUS_PREFLIGHT_E_INVALID,
    FERROUS_PREFLIGHT_E_PANIC, FERROUS_PREFLIGHT_E_STATE, FERROUS_PREFLIGHT_OK,
};

/// `FerrousPreflightEvent.kind`: the worker started.
pub const FERROUS_PREFLIGHT_EVENT_STARTED: i32 = 1;
/// A check finished. `id` and `status` are set; `message` is its one-line detail.
pub const FERROUS_PREFLIGHT_EVENT_CHECK: i32 = 2;
/// All checks finished. `status` is the worst status. Read the result with
/// `ferrous_preflight_result_json`.
pub const FERROUS_PREFLIGHT_EVENT_DONE: i32 = 3;
/// The run failed internally; `message` says why. There is no result.
pub const FERROUS_PREFLIGHT_EVENT_FAILED: i32 = 4;
/// The run was cancelled. There is no result.
pub const FERROUS_PREFLIGHT_EVENT_CANCELLED: i32 = 5;

/// `FerrousPreflightEvent.status`: the check passed.
pub const FERROUS_PREFLIGHT_STATUS_OK: i32 = 0;
/// The check found something worth fixing; starting is still possible.
pub const FERROUS_PREFLIGHT_STATUS_WARN: i32 = 1;
/// The check found something that will stop recording or streaming.
pub const FERROUS_PREFLIGHT_STATUS_FAIL: i32 = 2;

/// Most events one `ferrous_preflight_poll_event` returns.
pub const FERROUS_PREFLIGHT_POLL_MAX: u32 = 64;

/// Called on the **run's worker thread** after an event was queued. It must only post a wake-up to
/// the GUI thread and return: do not block, and do not call any `ferrous_preflight_*` function
/// from it. After `ferrous_preflight_free` returns it is never called again.
pub type FerrousPreflightNotifyFn = Option<unsafe extern "C" fn(user: *mut c_void)>;

/// One event, as filled in by `ferrous_preflight_poll_event`.
///
/// Zero the array or set `struct_size = sizeof(FerrousPreflightEvent)` before the call.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FerrousPreflightEvent {
    /// `sizeof` this struct; 0 is accepted on input.
    pub struct_size: u32,
    /// One of `FERROUS_PREFLIGHT_EVENT_*`.
    pub kind: i32,
    /// `FERROUS_PREFLIGHT_STATUS_*` for CHECK and DONE; 0 otherwise.
    pub status: i32,
    /// Always 0.
    pub reserved: u32,
    /// 1, 2, 3, ... in the order events were produced. A gap means events were dropped.
    pub seq: u64,
    /// CHECK: the check id (`ffmpeg`, `encoders`, `ingest`, `disk`, `obs_host`). NUL-terminated.
    pub id: [c_char; 32],
    /// CHECK: the check's one-line detail. FAILED: the reason. NUL-terminated, cut at 255 bytes.
    pub message: [c_char; 256],
}

/// A pre-flight run. Opaque to C.
pub struct FerrousPreflight {
    _private: u8,
}

const VERSION_STRING: &CStr = c"ferrous-preflight-ffi 1.0.0 (schema ferrous.preflight/1)";

/// Runs open at once. A wizard has one or two; the cap stops a runaway caller from spawning threads.
const MAX_SESSIONS: usize = 64;

fn registry() -> &'static Mutex<HashMap<usize, Arc<Session>>> {
    static R: OnceLock<Mutex<HashMap<usize, Arc<Session>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Looks a handle up. A stale, foreign or null pointer is an error, never a dereference.
fn get(handle: *mut FerrousPreflight) -> Result<Arc<Session>, FerrousPreflightCode> {
    if handle.is_null() {
        return Err(fail(FERROUS_PREFLIGHT_E_INVALID, "null handle"));
    }
    lock(registry())
        .get(&(handle as usize))
        .cloned()
        .ok_or_else(|| {
            fail(
                FERROUS_PREFLIGHT_E_INVALID,
                "unknown or already freed handle",
            )
        })
}

/// ABI generation, `major << 16 | minor` (0x00010000). The shell refuses a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_preflight_abi_version() -> u32 {
    guard_value(0, || FERROUS_PREFLIGHT_ABI_VERSION)
}

/// Static version text. Do not free.
#[no_mangle]
pub extern "C" fn ferrous_preflight_version_string() -> *const c_char {
    VERSION_STRING.as_ptr()
}

/// The calling thread's most recent error message, or NULL. Rust-owned: valid until the next call
/// on this thread, do not free. A successful call does NOT clear it.
#[no_mangle]
pub extern "C" fn ferrous_preflight_last_error() -> *const c_char {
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

/// Frees a string returned through an `out` parameter. NULL is ignored.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_string_free(s: *mut c_char) {
    guard_value((), || {
        if !s.is_null() {
            // SAFETY: the pointer came from `CString::into_raw` in this library.
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// Starts one run on a worker thread and returns at once. `config_json` is
/// `{"ffmpeg_path":"","record_folder":"","server":"","video":{"width","height","fps"},
/// "encoder":{"bitrate_kbps"},"checks":["ffmpeg",...]}`. Every key is optional; unknown keys and
/// out-of-range values are refused. `checks` limits the run to those checks (to re-run one).
///
/// `notify` is called on the worker thread after each event is queued; `user` is passed back
/// untouched and must stay valid until `ferrous_preflight_free` returns. Either may be NULL (poll
/// on a timer instead).
///
/// Returns NULL on a bad config (reason in `ferrous_preflight_last_error`).
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_start(
    config_json: *const c_char,
    notify: FerrousPreflightNotifyFn,
    user: *mut c_void,
) -> *mut FerrousPreflight {
    guard_value(std::ptr::null_mut(), || {
        // SAFETY: forwarded contract.
        let text = match unsafe { input_str(config_json) } {
            Ok(t) => t,
            Err(_) => return std::ptr::null_mut(),
        };
        let cfg = match config::parse(text) {
            Ok(c) => c,
            Err(m) => {
                set_last_error(m);
                return std::ptr::null_mut();
            }
        };
        if lock(registry()).len() >= MAX_SESSIONS {
            set_last_error("too many pre-flight runs are open; free one first");
            return std::ptr::null_mut();
        }
        let gate = Arc::new(WakeGate::new(notify, user));
        let session = Session::new(gate, session::QUEUE_CAPACITY);
        let ctx = checks::Ctx::from_env(cfg, session.cancel.clone());
        if let Err(e) = session.spawn(ctx) {
            set_last_error(format!("could not start the worker thread: {e}"));
            return std::ptr::null_mut();
        }
        let handle = Box::into_raw(Box::new(FerrousPreflight { _private: 0 }));
        lock(registry()).insert(handle as usize, session);
        handle
    })
}

fn put(dst: &mut [c_char], s: &str, max: usize) {
    let mut n = s.len().min(max).min(dst.len() - 1);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    for (d, b) in dst
        .iter_mut()
        .zip(s.as_bytes()[..n].iter().chain(std::iter::once(&0u8)))
    {
        *d = *b as c_char;
    }
}

/// Drains up to `max` (1 to 64) queued events, oldest first, into `out[0..count]`. Returns the
/// count (0 when none are waiting) or a negative error. `dropped` (may be NULL) receives how many
/// events were dropped since the last poll because the queue was full (DONE, FAILED and CANCELLED
/// are never dropped). Cheap: poll from one 10 to 20 Hz timer, or when `notify` fires.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_poll_event(
    handle: *mut FerrousPreflight,
    out: *mut FerrousPreflightEvent,
    max: u32,
    dropped: *mut u64,
) -> i32 {
    guard(|| {
        let s = match get(handle) {
            Ok(s) => s,
            Err(c) => return c,
        };
        if out.is_null() || max == 0 || max > FERROUS_PREFLIGHT_POLL_MAX {
            return fail(
                FERROUS_PREFLIGHT_E_INVALID,
                format!("out must not be null and max must be 1 to {FERROUS_PREFLIGHT_POLL_MAX}"),
            );
        }
        let size = std::mem::size_of::<FerrousPreflightEvent>() as u32;
        // SAFETY: the caller provides `max` writable elements.
        let first = unsafe { &*out };
        if first.struct_size != 0 && first.struct_size != size {
            return fail(
                FERROUS_PREFLIGHT_E_INVALID,
                "struct_size does not match this library",
            );
        }
        if !dropped.is_null() {
            // SAFETY: non-null and writable per the contract.
            unsafe { *dropped = s.take_dropped() };
        }
        let events = s.take_events(max as usize);
        for (i, e) in events.iter().enumerate() {
            let mut ev = FerrousPreflightEvent {
                struct_size: size,
                kind: e.kind,
                status: e.status,
                reserved: 0,
                seq: e.seq,
                id: [0; 32],
                message: [0; 256],
            };
            put(&mut ev.id, &e.id, 31);
            put(&mut ev.message, &e.message.replace('\0', " "), 255);
            // SAFETY: i < max, and the caller provides `max` writable elements.
            unsafe { out.add(i).write(ev) };
        }
        events.len() as i32
    })
}

/// The finished run's result:
/// `{"schema","ok","worst","summary":{ok,warn,fail},"elapsed_ms","checks":[{id,label,status,detail,
/// fix,fix_action,data}]}`. Non-destructive: it can be read any number of times after DONE.
/// `FERROUS_PREFLIGHT_E_STATE` while the run is still going, after CANCELLED or FAILED.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_result_json(
    handle: *mut FerrousPreflight,
    out: *mut *mut c_char,
) -> FerrousPreflightCode {
    guard(|| {
        let s = match get(handle) {
            Ok(s) => s,
            Err(c) => return c,
        };
        match s.result() {
            // SAFETY: forwarded contract.
            Some(json) if s.state.load(SeqCst) == session::STATE_DONE => unsafe {
                write_string(out, &json)
            },
            _ => {
                let why = match s.state.load(SeqCst) {
                    session::STATE_RUNNING => "the run has not finished yet",
                    session::STATE_CANCELLED => "the run was cancelled and has no result",
                    _ => "the run failed and has no result",
                };
                fail(FERROUS_PREFLIGHT_E_STATE, why)
            }
        }
    })
}

/// Asks the run to stop. Returns at once; a CANCELLED event follows (unless the run had already
/// finished, in which case this does nothing). Running commands are killed within about 50 ms.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_cancel(
    handle: *mut FerrousPreflight,
) -> FerrousPreflightCode {
    guard(|| match get(handle) {
        Ok(s) => {
            s.cancel.store(true, SeqCst);
            FERROUS_PREFLIGHT_OK
        }
        Err(c) => c,
    })
}

/// Cancels, waits (at most about 3 s) for the worker, then frees the handle. Safe after DONE.
/// The handle is invalid afterwards; freeing it again, or using it, returns
/// `FERROUS_PREFLIGHT_E_INVALID` rather than crashing. After it returns `notify` is never called
/// again. Do not call it from `notify`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_preflight_free(handle: *mut FerrousPreflight) {
    guard_value((), || {
        let Ok(s) = get(handle) else { return };
        if s.on_worker_thread() {
            set_last_error("do not free a pre-flight run from its notify callback");
            return;
        }
        s.close();
        if lock(registry()).remove(&(handle as usize)).is_some() {
            // SAFETY: allocated by `Box::new` in `ferrous_preflight_start`, removed from the
            // registry exactly once, so this is the only owner.
            drop(unsafe { Box::from_raw(handle) });
        }
    })
}
