//! C ABI over `ferrous_bench::autotune` for the Qt setup wizard.
//!
//! The auto-tune encodes short test clips with every encoder on the PC and recommends the best
//! settings. It takes tens of seconds and only ever *recommends*: it never changes a live
//! stream or recording.
//!
//! # Model
//! `ferrous_autotune_start` validates the config, starts **one worker thread** and returns at
//! once. The worker reports progress as events in a bounded queue. The shell is told there is
//! something to read through an optional notify callback and reads with
//! `ferrous_autotune_poll_event`. The finished result is available, repeatedly, from
//! `ferrous_autotune_result_json`.
//!
//! # Threading
//! - Every function is callable from any thread. The handle serialises its own state.
//! - The notify callback runs **on the worker thread**, never while an internal lock is held.
//!   It must only *post* (for Qt: `QMetaObject::invokeMethod(obj, ..., Qt::QueuedConnection)` or
//!   `QCoreApplication::postEvent`). It must be quick, must not block, and must not call
//!   `ferrous_autotune_free`. Polling from inside it is allowed but unnecessary.
//! - `ferrous_autotune_free` blocks up to about 3 seconds. After it returns the callback is
//!   never invoked again.
//!
//! # Ownership
//! - The handle comes from `ferrous_autotune_start` and is released exactly once by
//!   `ferrous_autotune_free` (null accepted).
//! - Every `char*` this ABI returns, including each event's `text`, is Rust-allocated: free it
//!   with `ferrous_autotune_string_free` and nothing else. Strings passed in are borrowed for
//!   the call only.
//!
//! # Errors
//! Fallible calls return a [`FerrousAutotuneCode`]; the message is available from
//! `ferrous_autotune_last_error` (thread-local, cleared by the next fallible call). A Rust
//! panic never crosses the boundary: it becomes `FERROUS_AUTOTUNE_E_PANIC`, or, on the worker,
//! a FAILED event.
//!
//! # Cancellation
//! `ferrous_autotune_cancel` is checked between steps. The encode or measurement already in
//! flight finishes first, so a cancel can take up to `per_trial_timeout_secs` (25 s by
//! default) to show up as a CANCELLED event. Temporary files are always removed.

#![deny(unsafe_op_in_unsafe_fn)]
// The ABI functions are `unsafe extern "C"` and document their pointer contracts.
#![allow(clippy::missing_safety_doc)]

mod error;
mod session;
mod strings;

use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::ThreadId;

use ferrous_bench::autotune::{self, AutotuneConfig, Cancelled, Observer};
use parking_lot::Mutex;

use crate::session::{Event, Notify, Outcome, Progress, Session, State};
use error::{begin, fail, guard, guard_value, set_last_error};
pub use error::{
    FerrousAutotuneCode, FERROUS_AUTOTUNE_ABI_VERSION, FERROUS_AUTOTUNE_E_INVALID,
    FERROUS_AUTOTUNE_E_PANIC, FERROUS_AUTOTUNE_E_STATE, FERROUS_AUTOTUNE_OK,
};
use strings::{input_str, write_string};

/// Event kinds (`FerrousAutotuneEvent::kind`).
pub const FERROUS_AUTOTUNE_EV_PROBING: u32 = 1;
pub const FERROUS_AUTOTUNE_EV_PREPARING: u32 = 2;
pub const FERROUS_AUTOTUNE_EV_ENCODING: u32 = 3;
pub const FERROUS_AUTOTUNE_EV_MEASURING: u32 = 4;
pub const FERROUS_AUTOTUNE_EV_VERIFYING: u32 = 5;
pub const FERROUS_AUTOTUNE_EV_DONE: u32 = 6;
pub const FERROUS_AUTOTUNE_EV_FAILED: u32 = 7;
pub const FERROUS_AUTOTUNE_EV_CANCELLED: u32 = 8;

/// Run states (`ferrous_autotune_state`).
pub const FERROUS_AUTOTUNE_STATE_RUNNING: i32 = 0;
pub const FERROUS_AUTOTUNE_STATE_DONE: i32 = 1;
pub const FERROUS_AUTOTUNE_STATE_FAILED: i32 = 2;
pub const FERROUS_AUTOTUNE_STATE_CANCELLED: i32 = 3;

/// Events kept for the consumer before the oldest progress events are dropped.
pub const FERROUS_AUTOTUNE_EVENT_QUEUE: u32 = 64;

/// Called on the **worker thread** when an event was queued. Post to the GUI thread and return;
/// do not block, do not call `ferrous_autotune_free`.
pub type FerrousAutotuneNotifyFn = Option<unsafe extern "C" fn(user: *mut c_void)>;

/// One event, as filled in by `ferrous_autotune_poll_event`.
///
/// Set `struct_size = sizeof(FerrousAutotuneEvent)` (or zero the array) before the call.
#[repr(C)]
#[derive(Debug)]
pub struct FerrousAutotuneEvent {
    /// `sizeof` this struct; written by the library, checked on input.
    pub struct_size: u32,
    /// One of `FERROUS_AUTOTUNE_EV_*`.
    pub kind: u32,
    /// ENCODING, MEASURING: the 0-based index of the candidate in flight. Otherwise 0.
    pub done: u32,
    /// ENCODING, MEASURING: the number of candidates. Otherwise 0.
    pub total: u32,
    /// Progress events lost to a full queue since the previous event you received. Set on the
    /// first event of each poll that had losses; DONE, FAILED and CANCELLED are never lost.
    pub dropped: u32,
    /// Always 0.
    pub reserved: u32,
    /// ENCODING: the candidate label. DONE: the result JSON (`ferrous.autotune/1`). FAILED: the
    /// message. Otherwise null. Free with `ferrous_autotune_string_free`.
    pub text: *mut c_char,
}

/// A running or finished auto-tune. Opaque to C.
pub struct FerrousAutotune {
    session: Arc<Session>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    worker_id: ThreadId,
}

/// One enabled run at a time per process: the work directory is named after the process id.
static RUN_ACTIVE: AtomicBool = AtomicBool::new(false);

struct RunSlot;

impl RunSlot {
    fn take() -> Option<RunSlot> {
        RUN_ACTIVE
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| RunSlot)
    }
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        RUN_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Bridges the session to the bench crate's observer.
struct SessionObserver<'a>(&'a Session);

impl Observer for SessionObserver<'_> {
    fn progress(&self, p: autotune::Progress) {
        self.0.report(match p {
            autotune::Progress::Probing => Progress::Probing,
            autotune::Progress::Preparing => Progress::Preparing,
            autotune::Progress::Encoding { done, total, label } => {
                Progress::Encoding { done, total, label }
            }
            autotune::Progress::Measuring { done, total } => Progress::Measuring { done, total },
            autotune::Progress::Verifying => Progress::Verifying,
        });
    }

    fn cancelled(&self) -> bool {
        self.0.cancelled()
    }
}

fn run_autotune(cfg: &AutotuneConfig, session: &Session) -> Outcome {
    match autotune::run_observed(cfg, &SessionObserver(session)) {
        Ok(result) => match serde_json::to_string(&result) {
            Ok(json) => Outcome::Done(json),
            Err(e) => Outcome::Failed(format!("could not serialise the result: {e}")),
        },
        Err(e) if e.downcast_ref::<Cancelled>().is_some() => Outcome::Cancelled,
        Err(e) => Outcome::Failed(format!("{e:#}")),
    }
}

/// Starts a handle running `job` on a fresh worker thread.
fn start_job<F>(
    notify: Option<Notify>,
    slot: Option<RunSlot>,
    job: F,
) -> Result<Box<FerrousAutotune>, String>
where
    F: FnOnce(&Session) -> Outcome + Send + 'static,
{
    let session = Session::new(notify);
    let handle = session::spawn(session.clone(), move |s| {
        let _slot = slot; // released when the worker ends, however it ends
        job(s)
    })
    .map_err(|e| format!("could not start the worker thread: {e}"))?;
    let worker_id = handle.thread().id();
    Ok(Box::new(FerrousAutotune {
        session,
        worker: Mutex::new(Some(handle)),
        worker_id,
    }))
}

/// Parses a config. It must be a JSON object (serde would also accept an array of values by
/// position) and every top-level key must be one the config knows, so a typo fails loudly
/// instead of silently using the default.
fn parse_config(text: &str) -> Result<AutotuneConfig, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("invalid config JSON: {e}"))?;
    let Some(object) = value.as_object() else {
        return Err("invalid config JSON: expected an object such as {}".into());
    };
    if let Ok(serde_json::Value::Object(known)) = serde_json::to_value(AutotuneConfig::default()) {
        if let Some(bad) = object.keys().find(|k| !known.contains_key(*k)) {
            return Err(format!("invalid config JSON: unknown field `{bad}`"));
        }
    }
    serde_json::from_value(value).map_err(|e| format!("invalid config JSON: {e}"))
}

// ------------------------------------------------------------------ version and strings

/// ABI generation, `0x00010000` for this header. Compare at startup and refuse a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_autotune_abi_version() -> u32 {
    FERROUS_AUTOTUNE_ABI_VERSION
}

/// Static, NUL-terminated version line. Valid for the process lifetime; do **not** free it.
#[no_mangle]
pub extern "C" fn ferrous_autotune_version_string() -> *const c_char {
    concat!(
        "ferrous-autotune-ffi ",
        env!("CARGO_PKG_VERSION"),
        " (ABI 1.0)\0"
    )
    .as_ptr()
    .cast()
}

/// Releases a string returned by this ABI. Null is accepted.
///
/// # Safety
/// `s` must be null or a pointer returned by this library that was not freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: per the contract, `s` came from `CString::into_raw` in this library.
        drop(unsafe { CString::from_raw(s) });
    });
}

/// The calling thread's last error message, or null if there is none. Free with
/// [`ferrous_autotune_string_free`].
#[no_mangle]
pub extern "C" fn ferrous_autotune_last_error() -> *mut c_char {
    guard_value(std::ptr::null_mut(), || {
        match error::last_error_message().and_then(|m| CString::new(m).ok()) {
            Some(c) => c.into_raw(),
            None => std::ptr::null_mut(),
        }
    })
}

/// Writes the default config as JSON to `*out` (free with [`ferrous_autotune_string_free`]).
/// Every field can be edited and passed back to [`ferrous_autotune_start`]; omitted fields take
/// these defaults.
///
/// # Safety
/// `out` must be writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_default_config_json(
    out: *mut *mut c_char,
) -> FerrousAutotuneCode {
    guard(|| match serde_json::to_string(&AutotuneConfig::default()) {
        // SAFETY: forwarded contract.
        Ok(json) => unsafe { write_string(out, &json) },
        Err(e) => fail(FERROUS_AUTOTUNE_E_INVALID, format!("json: {e}")),
    })
}

// ------------------------------------------------------------------ lifecycle

/// Validates `config_json` and starts the auto-tune on its own worker thread. Returns at once.
///
/// `config_json` is a JSON object mirroring `AutotuneConfig`; every field is optional (`{}` is
/// the default config). `"enabled": false` finishes immediately with a DONE event holding the
/// "disabled" result, without touching FFmpeg. The environment variable `FERROUS_AUTOTUNE=0`
/// does the same.
///
/// `notify` (may be null) is called on the worker thread after each event is queued; see the
/// threading notes. `user` is passed back to it untouched and must stay valid until
/// [`ferrous_autotune_free`] returns.
///
/// Returns null on failure; the reason is in [`ferrous_autotune_last_error`]: a null or
/// non-UTF-8 string, JSON that is not a config object, a value out of range (for example a clip
/// smaller than 320x180), or another auto-tune still running in this process.
///
/// # Safety
/// `config_json` must be null or a NUL-terminated UTF-8 string valid for the call.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_start(
    config_json: *const c_char,
    notify: FerrousAutotuneNotifyFn,
    user: *mut c_void,
) -> *mut FerrousAutotune {
    begin();
    guard_value(std::ptr::null_mut(), || {
        // SAFETY: forwarded contract.
        let text = match unsafe { input_str(config_json) } {
            Ok(t) => t,
            Err(_) => return std::ptr::null_mut(),
        };
        if text.trim().is_empty() {
            set_last_error("config is empty; pass {} for the defaults");
            return std::ptr::null_mut();
        }
        let cfg = match parse_config(text) {
            Ok(c) => c,
            Err(m) => {
                set_last_error(m);
                return std::ptr::null_mut();
            }
        };
        // A disabled config never runs, so it is not validated (same as the library).
        if cfg.enabled {
            if let Err(e) = cfg.validate() {
                set_last_error(format!("invalid config: {e:#}"));
                return std::ptr::null_mut();
            }
        }
        let slot = if cfg.enabled {
            match RunSlot::take() {
                Some(s) => Some(s),
                None => {
                    set_last_error("an auto-tune is already running in this process");
                    return std::ptr::null_mut();
                }
            }
        } else {
            None
        };
        let notify = notify.map(|callback| Notify {
            callback,
            user: user as usize,
        });
        match start_job(notify, slot, move |s| run_autotune(&cfg, s)) {
            Ok(h) => Box::into_raw(h),
            Err(m) => {
                set_last_error(m);
                std::ptr::null_mut()
            }
        }
    })
}

/// Asks the run to stop. Safe at any time: after the run has finished it does nothing. The
/// stop is noticed between steps (see the module notes), then a CANCELLED event follows.
///
/// # Safety
/// `handle` must be null or a live handle from [`ferrous_autotune_start`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_cancel(
    handle: *mut FerrousAutotune,
) -> FerrousAutotuneCode {
    guard(|| match unsafe { handle.as_ref() } {
        Some(h) => {
            h.session.cancel();
            FERROUS_AUTOTUNE_OK
        }
        None => fail(FERROUS_AUTOTUNE_E_INVALID, "null handle"),
    })
}

/// Cancels the run if it is still going, waits up to about 3 seconds for the worker to stop,
/// then releases the handle. If the worker is mid-encode past that time it is detached: it
/// finishes by itself, removes its temporary files and never calls `notify` again. Safe if the
/// run already finished. Null is accepted. Do not call it from the notify callback, and do not
/// use the handle afterwards.
///
/// # Safety
/// `handle` must be null or a live handle from [`ferrous_autotune_start`], released once.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_free(handle: *mut FerrousAutotune) {
    if handle.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: per the contract the handle is live and released exactly once here.
        let h = unsafe { Box::from_raw(handle) };
        h.session.close();
        let worker = h.worker.lock().take();
        if let Some(w) = worker {
            if std::thread::current().id() == h.worker_id {
                return; // freed from the notify callback: cannot join ourselves
            }
            if h.session.wait_exited(session::FREE_TIMEOUT) {
                let _ = w.join();
            }
            // else: dropping the JoinHandle detaches the worker.
        }
    }));
}

/// The run state: `FERROUS_AUTOTUNE_STATE_RUNNING`, `_DONE`, `_FAILED` or `_CANCELLED`, or a
/// negative code for a null handle.
///
/// # Safety
/// `handle` must be null or a live handle from [`ferrous_autotune_start`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_state(handle: *mut FerrousAutotune) -> i32 {
    guard(|| match unsafe { handle.as_ref() } {
        Some(h) => match h.session.state() {
            State::Running => FERROUS_AUTOTUNE_STATE_RUNNING,
            State::Done(_) => FERROUS_AUTOTUNE_STATE_DONE,
            State::Failed(_) => FERROUS_AUTOTUNE_STATE_FAILED,
            State::Cancelled => FERROUS_AUTOTUNE_STATE_CANCELLED,
        },
        None => fail(FERROUS_AUTOTUNE_E_INVALID, "null handle"),
    })
}

// ------------------------------------------------------------------ events and result

fn write_event(slot: *mut FerrousAutotuneEvent, e: Event) {
    let text = match e.text {
        Some(t) => {
            let cleaned: String = t.chars().filter(|c| *c != '\0').collect();
            CString::new(cleaned).map_or(std::ptr::null_mut(), CString::into_raw)
        }
        None => std::ptr::null_mut(),
    };
    // SAFETY: `slot` is inside the caller's array of `max` events (checked by the caller of this
    // helper); the write does not read the old, possibly uninitialised, contents.
    unsafe {
        slot.write(FerrousAutotuneEvent {
            struct_size: std::mem::size_of::<FerrousAutotuneEvent>() as u32,
            kind: e.kind as u32,
            done: e.done,
            total: e.total,
            dropped: e.dropped,
            reserved: 0,
            text,
        });
    }
}

/// Copies up to `max` queued events, oldest first, into `out[0..max]` and returns how many were
/// written (0 when none). Never blocks. Returns a negative code on error.
///
/// Zero the array first, or set `out[0].struct_size = sizeof(FerrousAutotuneEvent)`; a non-zero
/// smaller value is rejected as `INVALID`. Free each non-null `text` with
/// [`ferrous_autotune_string_free`].
///
/// Order is the order the run produced them. If you fall behind, the oldest *progress* events
/// are dropped and counted in the next event's `dropped` field; the final DONE, FAILED or
/// CANCELLED event is always kept.
///
/// # Safety
/// `handle` must be a live handle; `out` must point to writable storage for `max` events.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_poll_event(
    handle: *mut FerrousAutotune,
    out: *mut FerrousAutotuneEvent,
    max: u32,
) -> i32 {
    guard(|| {
        let Some(h) = (unsafe { handle.as_ref() }) else {
            return fail(FERROUS_AUTOTUNE_E_INVALID, "null handle");
        };
        if out.is_null() {
            return fail(FERROUS_AUTOTUNE_E_INVALID, "null event array");
        }
        // SAFETY: `out` is non-null and the caller promised at least one element when max > 0.
        let declared = unsafe { (*out.cast::<u32>()).to_owned() };
        if max > 0
            && declared != 0
            && (declared as usize) < std::mem::size_of::<FerrousAutotuneEvent>()
        {
            return fail(
                FERROUS_AUTOTUNE_E_INVALID,
                format!(
                    "struct_size {declared} is smaller than {}",
                    std::mem::size_of::<FerrousAutotuneEvent>()
                ),
            );
        }
        let events = h.session.poll(max as usize);
        let n = events.len();
        for (i, e) in events.into_iter().enumerate() {
            // SAFETY: i < n <= max, inside the caller's array.
            write_event(unsafe { out.add(i) }, e);
        }
        n as i32
    })
}

/// Writes the finished result as JSON (`ferrous.autotune/1`) to `*out`; free with
/// [`ferrous_autotune_string_free`]. Non-destructive: call it as often as you like after DONE.
///
/// Returns `E_STATE` while the run is going, and after FAILED or CANCELLED (the message says
/// which); `*out` is null then.
///
/// # Safety
/// `handle` must be a live handle; `out` must be writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_autotune_result_json(
    handle: *mut FerrousAutotune,
    out: *mut *mut c_char,
) -> FerrousAutotuneCode {
    guard(|| {
        let Some(h) = (unsafe { handle.as_ref() }) else {
            return fail(FERROUS_AUTOTUNE_E_INVALID, "null handle");
        };
        if out.is_null() {
            return fail(FERROUS_AUTOTUNE_E_INVALID, "null output string pointer");
        }
        // SAFETY: out is non-null and writable per the contract.
        unsafe { *out = std::ptr::null_mut() };
        match h.session.state() {
            State::Done(json) => unsafe { write_string(out, &json) },
            State::Running => fail(FERROUS_AUTOTUNE_E_STATE, "the auto-tune is still running"),
            State::Failed(m) => fail(
                FERROUS_AUTOTUNE_E_STATE,
                format!("the auto-tune failed: {m}"),
            ),
            State::Cancelled => fail(FERROUS_AUTOTUNE_E_STATE, "the auto-tune was cancelled"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Kind;
    use std::time::{Duration, Instant};

    /// `RUN_ACTIVE` is process-wide, so tests that start a job must not overlap: the harness runs
    /// them on parallel threads and a gated or detached job would make another test see a busy
    /// slot. Every test that calls `start_job` or `RunSlot::take` holds this first.
    static SLOT_LOCK: Mutex<()> = Mutex::new(());

    fn slot_guard() -> parking_lot::MutexGuard<'static, ()> {
        SLOT_LOCK.lock()
    }

    fn wait_state(h: &FerrousAutotune) {
        let end = Instant::now() + Duration::from_secs(5);
        while h.session.state() == State::Running {
            assert!(Instant::now() < end, "worker never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn handle_with_a_fake_job_reports_in_order() {
        let _slot = slot_guard();
        let h = start_job(None, None, |s| {
            s.report(Progress::Probing);
            s.report(Progress::Preparing);
            Outcome::Done("{\"schema\":\"ferrous.autotune/1\"}".into())
        })
        .unwrap();
        wait_state(&h);
        let kinds: Vec<Kind> = h.session.poll(10).iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [Kind::Probing, Kind::Preparing, Kind::Done]);
        let raw = Box::into_raw(h);
        unsafe { ferrous_autotune_free(raw) };
    }

    #[test]
    fn free_cancels_a_running_job_and_joins() {
        let _slot = slot_guard();
        let h = start_job(None, None, |s| {
            while !s.cancelled() {
                std::thread::sleep(Duration::from_millis(2));
            }
            Outcome::Cancelled
        })
        .unwrap();
        let started = Instant::now();
        unsafe { ferrous_autotune_free(Box::into_raw(h)) };
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_stuck_job_is_detached_after_the_timeout() {
        let _slot = slot_guard();
        let release = Arc::new(AtomicBool::new(false));
        let r = release.clone();
        let h = start_job(None, None, move |_| {
            while !r.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Outcome::Cancelled
        })
        .unwrap();
        let started = Instant::now();
        unsafe { ferrous_autotune_free(Box::into_raw(h)) };
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(2) && took < Duration::from_secs(6),
            "{took:?}"
        );
        release.store(true, Ordering::SeqCst);
        // The detached worker still owns the slot until it observes the release; wait for it so
        // the next test (which holds SLOT_LOCK after this one) starts from a free slot.
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(slot) = RunSlot::take() {
                drop(slot);
                break;
            }
            assert!(
                Instant::now() < end,
                "the detached worker never released the run slot"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_run_slot_is_exclusive_and_released() {
        let _slot = slot_guard();
        let a = RunSlot::take().expect("free at first");
        assert!(RunSlot::take().is_none());
        drop(a);
        assert!(RunSlot::take().is_some());
    }

    #[test]
    fn the_slot_is_released_when_the_worker_ends() {
        let _slot = slot_guard();
        let slot = RunSlot::take().unwrap();
        let h = start_job(None, Some(slot), |_| Outcome::Cancelled).unwrap();
        wait_state(&h);
        assert!(h.session.wait_exited(Duration::from_secs(2)));
        assert!(RunSlot::take().is_some());
        unsafe { ferrous_autotune_free(Box::into_raw(h)) };
    }

    fn zeroed_events(n: usize) -> Vec<FerrousAutotuneEvent> {
        (0..n)
            .map(|_| FerrousAutotuneEvent {
                struct_size: 0,
                kind: 0,
                done: 0,
                total: 0,
                dropped: 0,
                reserved: 0,
                text: std::ptr::null_mut(),
            })
            .collect()
    }

    fn take_text(e: &mut FerrousAutotuneEvent) -> Option<String> {
        if e.text.is_null() {
            return None;
        }
        let s = unsafe { std::ffi::CStr::from_ptr(e.text) }
            .to_string_lossy()
            .into_owned();
        unsafe { ferrous_autotune_string_free(e.text) };
        e.text = std::ptr::null_mut();
        Some(s)
    }

    fn result_of(h: *mut FerrousAutotune) -> (FerrousAutotuneCode, Option<String>) {
        let mut out: *mut c_char = std::ptr::null_mut();
        let code = unsafe { ferrous_autotune_result_json(h, &mut out) };
        let text = if out.is_null() {
            None
        } else {
            let s = unsafe { std::ffi::CStr::from_ptr(out) }
                .to_string_lossy()
                .into_owned();
            unsafe { ferrous_autotune_string_free(out) };
            Some(s)
        };
        (code, text)
    }

    fn last_error() -> String {
        let p = ferrous_autotune_last_error();
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned();
        unsafe { ferrous_autotune_string_free(p) };
        s
    }

    /// A job that waits for `gate` (so the test controls when it runs), then does `body`.
    fn gated<F>(gate: &Arc<AtomicBool>, body: F) -> *mut FerrousAutotune
    where
        F: FnOnce(&Session) -> Outcome + Send + 'static,
    {
        let g = gate.clone();
        let h = start_job(None, None, move |s| {
            while !g.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            body(s)
        })
        .unwrap();
        Box::into_raw(h)
    }

    #[test]
    fn result_json_obeys_the_state_rules() {
        let _slot = slot_guard();
        let gate = Arc::new(AtomicBool::new(false));
        // Running.
        let running = gated(&gate, |_| Outcome::Done("{\"ok\":true}".into()));
        let (code, text) = result_of(running);
        assert_eq!(code, FERROUS_AUTOTUNE_E_STATE);
        assert!(text.is_none());
        assert!(last_error().contains("still running"));
        assert_eq!(
            unsafe { ferrous_autotune_state(running) },
            FERROUS_AUTOTUNE_STATE_RUNNING
        );
        // Done: non-destructive.
        gate.store(true, Ordering::SeqCst);
        wait_state(unsafe { &*running });
        assert_eq!(
            result_of(running),
            (FERROUS_AUTOTUNE_OK, Some("{\"ok\":true}".into()))
        );
        assert_eq!(
            result_of(running),
            (FERROUS_AUTOTUNE_OK, Some("{\"ok\":true}".into()))
        );
        assert_eq!(
            unsafe { ferrous_autotune_state(running) },
            FERROUS_AUTOTUNE_STATE_DONE
        );
        unsafe { ferrous_autotune_free(running) };

        // Failed.
        let failed = gated(&Arc::new(AtomicBool::new(true)), |_| {
            Outcome::Failed("no ffmpeg".into())
        });
        wait_state(unsafe { &*failed });
        let (code, text) = result_of(failed);
        assert_eq!(code, FERROUS_AUTOTUNE_E_STATE);
        assert!(text.is_none());
        assert!(last_error().contains("no ffmpeg"));
        assert_eq!(
            unsafe { ferrous_autotune_state(failed) },
            FERROUS_AUTOTUNE_STATE_FAILED
        );
        unsafe { ferrous_autotune_free(failed) };
    }

    #[test]
    fn cancel_before_the_worker_starts_ends_cancelled() {
        let _slot = slot_guard();
        let gate = Arc::new(AtomicBool::new(false));
        let h = gated(&gate, |s| {
            if s.cancelled() {
                Outcome::Cancelled
            } else {
                Outcome::Done("{}".into())
            }
        });
        assert_eq!(unsafe { ferrous_autotune_cancel(h) }, FERROUS_AUTOTUNE_OK);
        gate.store(true, Ordering::SeqCst);
        wait_state(unsafe { &*h });
        assert_eq!(
            unsafe { ferrous_autotune_state(h) },
            FERROUS_AUTOTUNE_STATE_CANCELLED
        );
        let (code, _) = result_of(h);
        assert_eq!(code, FERROUS_AUTOTUNE_E_STATE);
        assert!(last_error().contains("cancelled"));
        let mut ev = zeroed_events(4);
        assert_eq!(
            unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 4) },
            1
        );
        assert_eq!(ev[0].kind, FERROUS_AUTOTUNE_EV_CANCELLED);
        unsafe { ferrous_autotune_free(h) };
    }

    #[test]
    fn cancel_after_done_changes_nothing() {
        let _slot = slot_guard();
        let h =
            Box::into_raw(start_job(None, None, |_| Outcome::Done("{\"d\":1}".into())).unwrap());
        wait_state(unsafe { &*h });
        assert_eq!(unsafe { ferrous_autotune_cancel(h) }, FERROUS_AUTOTUNE_OK);
        assert_eq!(unsafe { ferrous_autotune_cancel(h) }, FERROUS_AUTOTUNE_OK);
        assert_eq!(
            unsafe { ferrous_autotune_state(h) },
            FERROUS_AUTOTUNE_STATE_DONE
        );
        assert_eq!(result_of(h).0, FERROUS_AUTOTUNE_OK);
        unsafe { ferrous_autotune_free(h) };
    }

    #[test]
    fn events_cross_the_abi_in_order_with_labels_and_counts() {
        let _slot = slot_guard();
        let h = Box::into_raw(
            start_job(None, None, |s| {
                s.report(Progress::Probing);
                s.report(Progress::Preparing);
                s.report(Progress::Encoding {
                    done: 2,
                    total: 9,
                    label: "NVENC H.264 p5".into(),
                });
                s.report(Progress::Measuring { done: 2, total: 9 });
                s.report(Progress::Verifying);
                Outcome::Done("{\"r\":1}".into())
            })
            .unwrap(),
        );
        wait_state(unsafe { &*h });
        let mut ev = zeroed_events(16);
        let n = unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 16) };
        assert_eq!(n, 6);
        let kinds: Vec<u32> = ev[..6].iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                FERROUS_AUTOTUNE_EV_PROBING,
                FERROUS_AUTOTUNE_EV_PREPARING,
                FERROUS_AUTOTUNE_EV_ENCODING,
                FERROUS_AUTOTUNE_EV_MEASURING,
                FERROUS_AUTOTUNE_EV_VERIFYING,
                FERROUS_AUTOTUNE_EV_DONE
            ]
        );
        assert!(ev[..6]
            .iter()
            .all(|e| e.struct_size as usize == std::mem::size_of::<FerrousAutotuneEvent>()));
        assert_eq!((ev[2].done, ev[2].total), (2, 9));
        assert_eq!(take_text(&mut ev[2]).as_deref(), Some("NVENC H.264 p5"));
        assert!(ev[0].text.is_null());
        assert_eq!(take_text(&mut ev[5]).as_deref(), Some("{\"r\":1}"));
        assert_eq!(
            unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 16) },
            0
        );
        unsafe { ferrous_autotune_free(h) };
    }

    #[test]
    fn overflow_reports_dropped_and_keeps_the_final_event() {
        let _slot = slot_guard();
        let h = Box::into_raw(
            start_job(None, None, |s| {
                for i in 0..200 {
                    s.report(Progress::Measuring {
                        done: i,
                        total: 200,
                    });
                }
                Outcome::Done("{}".into())
            })
            .unwrap(),
        );
        wait_state(unsafe { &*h });
        let mut got = 0u32;
        let mut dropped = 0u32;
        let mut last_kind = 0;
        let mut ev = zeroed_events(7);
        loop {
            let n = unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 7) };
            assert!(n >= 0);
            if n == 0 {
                break;
            }
            for e in ev.iter_mut().take(n as usize) {
                got += 1;
                dropped += e.dropped;
                last_kind = e.kind;
                take_text(e);
            }
        }
        assert_eq!(last_kind, FERROUS_AUTOTUNE_EV_DONE);
        assert!(dropped > 0);
        assert_eq!(
            got + dropped,
            201,
            "every event is either delivered or counted"
        );
        unsafe { ferrous_autotune_free(h) };
    }

    #[test]
    fn a_panic_in_the_job_is_a_failed_event_not_a_crash() {
        let _slot = slot_guard();
        let h = Box::into_raw(start_job(None, None, |_| panic!("kaboom")).unwrap());
        wait_state(unsafe { &*h });
        let mut ev = zeroed_events(2);
        assert_eq!(
            unsafe { ferrous_autotune_poll_event(h, ev.as_mut_ptr(), 2) },
            1
        );
        assert_eq!(ev[0].kind, FERROUS_AUTOTUNE_EV_FAILED);
        assert!(take_text(&mut ev[0]).unwrap().contains("kaboom"));
        unsafe { ferrous_autotune_free(h) };
    }

    #[test]
    fn exported_constants_match_the_internal_ones() {
        assert_eq!(FERROUS_AUTOTUNE_EV_PROBING, Kind::Probing as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_PREPARING, Kind::Preparing as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_ENCODING, Kind::Encoding as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_MEASURING, Kind::Measuring as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_VERIFYING, Kind::Verifying as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_DONE, Kind::Done as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_FAILED, Kind::Failed as u32);
        assert_eq!(FERROUS_AUTOTUNE_EV_CANCELLED, Kind::Cancelled as u32);
        assert_eq!(
            FERROUS_AUTOTUNE_EVENT_QUEUE as usize,
            session::EVENT_CAPACITY
        );
    }

    #[test]
    fn event_layout_is_stable() {
        assert_eq!(
            std::mem::size_of::<FerrousAutotuneEvent>(),
            24 + std::mem::size_of::<usize>()
        );
    }
}
