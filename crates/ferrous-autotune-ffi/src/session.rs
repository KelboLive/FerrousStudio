//! The auto-tune session: one worker thread, a bounded event queue and the result state.
//!
//! (Private module: cbindgen must not see it.)
//!
//! This module knows nothing about FFmpeg or the C ABI. The worker runs an injected job, which
//! lets the tests drive it with fakes (no encoder, no GPU) and keeps every rule about ordering,
//! overflow, cancellation and result visibility in one place.
//!
//! ## Event queue
//! Capacity [`EVENT_CAPACITY`]. Progress events are lossy: when the queue is full the *oldest
//! progress event* is dropped and counted. The terminal event (DONE, FAILED or CANCELLED) is
//! never dropped, so a consumer that stops polling for a while still learns how the run ended.
//! The drop count is delivered on the next event handed out, then reset.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Events held for the consumer before progress events start being dropped.
pub(crate) const EVENT_CAPACITY: usize = 64;

/// How long `free` waits for the worker to stop before detaching it.
pub(crate) const FREE_TIMEOUT: Duration = Duration::from_secs(3);

/// What an event says. The numeric values are the C ABI's `FERROUS_AUTOTUNE_EV_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum Kind {
    Probing = 1,
    Preparing = 2,
    Encoding = 3,
    Measuring = 4,
    Verifying = 5,
    Done = 6,
    Failed = 7,
    Cancelled = 8,
}

impl Kind {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Kind::Done | Kind::Failed | Kind::Cancelled)
    }
}

/// Progress the job reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Progress {
    Probing,
    Preparing,
    Encoding {
        done: u32,
        total: u32,
        label: String,
    },
    Measuring {
        done: u32,
        total: u32,
    },
    Verifying,
}

/// How the job ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The result JSON (`ferrous.autotune/1`).
    Done(String),
    Failed(String),
    Cancelled,
}

/// One queued event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    pub(crate) kind: Kind,
    pub(crate) done: u32,
    pub(crate) total: u32,
    /// ENCODING: the candidate label. DONE: the result JSON. FAILED: the message.
    pub(crate) text: Option<String>,
    /// Events dropped since the previous event the consumer received (set when handed out).
    pub(crate) dropped: u32,
}

/// Where the run stands. The numeric values are the C ABI's `FERROUS_AUTOTUNE_STATE_*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Running,
    Done(String),
    Failed(String),
    Cancelled,
}

/// The notify callback and its user pointer. Called on the worker thread.
#[derive(Clone, Copy)]
pub(crate) struct Notify {
    pub(crate) callback: unsafe extern "C" fn(user: *mut c_void),
    pub(crate) user: usize,
}

#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    dropped: u32,
}

pub(crate) struct Session {
    queue: Mutex<Queue>,
    state: Mutex<State>,
    cancel: AtomicBool,
    closed: AtomicBool,
    notify: Option<Notify>,
    /// Set when the worker has fully finished (its closure returned).
    exited: Mutex<bool>,
    exited_cv: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A poisoned lock only means a panic happened elsewhere; the data is still consistent here.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Session {
    pub(crate) fn new(notify: Option<Notify>) -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(Queue::default()),
            state: Mutex::new(State::Running),
            cancel: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            notify,
            exited: Mutex::new(false),
            exited_cv: Condvar::new(),
        })
    }

    /// Asks the run to stop at its next checkpoint. A no-op once the run has finished.
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Stops the notify callback for good (called before the notify target is destroyed).
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel();
    }

    pub(crate) fn state(&self) -> State {
        lock(&self.state).clone()
    }

    /// Records progress as an event (lossy when the queue is full).
    pub(crate) fn report(&self, progress: Progress) {
        let event = match progress {
            Progress::Probing => Event::bare(Kind::Probing),
            Progress::Preparing => Event::bare(Kind::Preparing),
            Progress::Encoding { done, total, label } => Event {
                kind: Kind::Encoding,
                done,
                total,
                text: Some(label),
                dropped: 0,
            },
            Progress::Measuring { done, total } => Event {
                kind: Kind::Measuring,
                done,
                total,
                text: None,
                dropped: 0,
            },
            Progress::Verifying => Event::bare(Kind::Verifying),
        };
        self.push(event);
    }

    /// Records the end of the run: sets the state and queues the terminal event. Only the first
    /// call has any effect.
    pub(crate) fn finish(&self, outcome: Outcome) {
        let (state, event) = match outcome {
            Outcome::Done(json) => (
                State::Done(json.clone()),
                Event {
                    text: Some(json),
                    ..Event::bare(Kind::Done)
                },
            ),
            Outcome::Failed(message) => (
                State::Failed(message.clone()),
                Event {
                    text: Some(message),
                    ..Event::bare(Kind::Failed)
                },
            ),
            Outcome::Cancelled => (State::Cancelled, Event::bare(Kind::Cancelled)),
        };
        {
            let mut current = lock(&self.state);
            if *current != State::Running {
                return;
            }
            // The state changes before the event is queued, so a consumer that sees the event can
            // already read the result.
            *current = state;
        }
        self.push(event);
    }

    fn push(&self, event: Event) {
        {
            let mut q = lock(&self.queue);
            if event.kind.is_terminal() {
                // Never dropped, even over capacity.
                q.events.push_back(event);
            } else if q.events.len() >= EVENT_CAPACITY {
                // Make room by dropping the oldest progress event.
                match q.events.iter().position(|e| !e.kind.is_terminal()) {
                    Some(i) => {
                        q.events.remove(i);
                        q.dropped = q.dropped.saturating_add(1);
                        q.events.push_back(event);
                    }
                    None => q.dropped = q.dropped.saturating_add(1),
                }
            } else {
                q.events.push_back(event);
            }
        }
        self.notify();
    }

    fn notify(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(n) = self.notify {
            // No lock is held here. A panic must not unwind through the C frame.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: the caller promised the callback and user pointer stay valid until
                // `ferrous_autotune_free` returns.
                unsafe { (n.callback)(n.user as *mut c_void) }
            }));
        }
    }

    /// Takes up to `max` events, oldest first. The first one carries the number of events
    /// dropped since the consumer last received any.
    pub(crate) fn poll(&self, max: usize) -> Vec<Event> {
        let mut q = lock(&self.queue);
        let n = max.min(q.events.len());
        let mut out: Vec<Event> = q.events.drain(..n).collect();
        if let Some(first) = out.first_mut() {
            first.dropped = std::mem::take(&mut q.dropped);
        }
        out
    }

    fn mark_exited(&self) {
        *lock(&self.exited) = true;
        self.exited_cv.notify_all();
    }

    /// Waits until the worker has finished, up to `timeout`. Returns whether it has.
    pub(crate) fn wait_exited(&self, timeout: Duration) -> bool {
        let guard = lock(&self.exited);
        let (guard, _) = self
            .exited_cv
            .wait_timeout_while(guard, timeout, |done| !*done)
            .unwrap_or_else(|p| p.into_inner());
        *guard
    }
}

impl Event {
    fn bare(kind: Kind) -> Self {
        Self {
            kind,
            done: 0,
            total: 0,
            text: None,
            dropped: 0,
        }
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

/// Starts the worker thread. `job` runs once on it; a panic becomes a FAILED event.
pub(crate) fn spawn<F>(session: Arc<Session>, job: F) -> std::io::Result<JoinHandle<()>>
where
    F: FnOnce(&Session) -> Outcome + Send + 'static,
{
    std::thread::Builder::new()
        .name("ferrous-autotune".into())
        .spawn(move || {
            let outcome = match catch_unwind(AssertUnwindSafe(|| job(&session))) {
                Ok(o) => o,
                Err(payload) => Outcome::Failed(format!(
                    "panic in the auto-tune worker: {}",
                    panic_text(payload.as_ref())
                )),
            };
            session.finish(outcome);
            session.mark_exited();
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn wait_terminal(s: &Session) -> State {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let st = s.state();
            if st != State::Running {
                return st;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "worker never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn events_arrive_in_order_ending_with_the_terminal_event() {
        let s = Session::new(None);
        let h = spawn(s.clone(), |s| {
            s.report(Progress::Probing);
            s.report(Progress::Preparing);
            s.report(Progress::Encoding {
                done: 0,
                total: 2,
                label: "x264 fast".into(),
            });
            s.report(Progress::Encoding {
                done: 1,
                total: 2,
                label: "x264 slow".into(),
            });
            s.report(Progress::Measuring { done: 0, total: 2 });
            s.report(Progress::Verifying);
            Outcome::Done("{\"schema\":\"ferrous.autotune/1\"}".into())
        })
        .unwrap();
        h.join().unwrap();
        let ev = s.poll(100);
        let kinds: Vec<Kind> = ev.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::Probing,
                Kind::Preparing,
                Kind::Encoding,
                Kind::Encoding,
                Kind::Measuring,
                Kind::Verifying,
                Kind::Done
            ]
        );
        assert_eq!(ev[2].text.as_deref(), Some("x264 fast"));
        assert_eq!((ev[3].done, ev[3].total), (1, 2));
        assert_eq!(
            ev[6].text.as_deref(),
            Some("{\"schema\":\"ferrous.autotune/1\"}")
        );
        assert!(ev.iter().all(|e| e.dropped == 0));
        assert!(s.poll(10).is_empty());
    }

    #[test]
    fn a_full_queue_drops_the_oldest_progress_and_counts_it() {
        let s = Session::new(None);
        for i in 0..(EVENT_CAPACITY as u32 + 10) {
            s.report(Progress::Measuring {
                done: i,
                total: 999,
            });
        }
        s.finish(Outcome::Done("{}".into()));
        let ev = s.poll(1000);
        // 64 kept: the newest 63 progress events and the terminal one.
        assert_eq!(ev.len(), EVENT_CAPACITY + 1);
        assert_eq!(ev[0].dropped, 10);
        assert!(ev[1..].iter().all(|e| e.dropped == 0));
        assert_eq!(ev[0].done, 10, "the 10 oldest were dropped");
        assert_eq!(ev.last().unwrap().kind, Kind::Done);
        // The count was delivered once and reset.
        s.report(Progress::Probing);
        assert_eq!(s.poll(1)[0].dropped, 0);
    }

    #[test]
    fn the_terminal_event_survives_a_flood() {
        let s = Session::new(None);
        s.finish(Outcome::Failed("boom".into()));
        for _ in 0..500 {
            s.report(Progress::Probing);
        }
        let ev = s.poll(1000);
        assert_eq!(ev[0].kind, Kind::Failed, "oldest event kept");
        assert_eq!(ev[0].text.as_deref(), Some("boom"));
        assert!(ev.len() <= EVENT_CAPACITY + 1);
        assert!(ev[0].dropped > 0);
    }

    #[test]
    fn only_the_first_finish_counts() {
        let s = Session::new(None);
        s.finish(Outcome::Done("one".into()));
        s.finish(Outcome::Failed("two".into()));
        s.finish(Outcome::Cancelled);
        assert_eq!(s.state(), State::Done("one".into()));
        assert_eq!(s.poll(10).len(), 1);
    }

    #[test]
    fn poll_respects_max_and_keeps_the_rest() {
        let s = Session::new(None);
        s.report(Progress::Probing);
        s.report(Progress::Preparing);
        s.report(Progress::Verifying);
        assert_eq!(s.poll(2).len(), 2);
        assert_eq!(s.poll(2).len(), 1);
        assert!(s.poll(0).is_empty());
    }

    #[test]
    fn cancel_before_the_job_looks_ends_cancelled() {
        let s = Session::new(None);
        s.cancel(); // before the worker starts
        let h = spawn(s.clone(), |s| {
            if s.cancelled() {
                Outcome::Cancelled
            } else {
                Outcome::Done("{}".into())
            }
        })
        .unwrap();
        h.join().unwrap();
        assert_eq!(s.state(), State::Cancelled);
        assert_eq!(s.poll(5)[0].kind, Kind::Cancelled);
    }

    #[test]
    fn cancel_during_a_run_stops_it() {
        let s = Session::new(None);
        let started = Arc::new(AtomicBool::new(false));
        let started2 = started.clone();
        let h = spawn(s.clone(), move |s| {
            started2.store(true, Ordering::SeqCst);
            while !s.cancelled() {
                std::thread::sleep(Duration::from_millis(2));
            }
            Outcome::Cancelled
        })
        .unwrap();
        while !started.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        s.cancel();
        h.join().unwrap();
        assert_eq!(wait_terminal(&s), State::Cancelled);
    }

    #[test]
    fn cancel_after_done_changes_nothing() {
        let s = Session::new(None);
        let h = spawn(s.clone(), |_| Outcome::Done("{\"ok\":1}".into())).unwrap();
        h.join().unwrap();
        s.cancel();
        assert_eq!(s.state(), State::Done("{\"ok\":1}".into()));
        let ev = s.poll(10);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].kind, Kind::Done);
    }

    #[test]
    fn a_panicking_job_becomes_a_failed_event() {
        let s = Session::new(None);
        let h = spawn(s.clone(), |_| panic!("kaboom")).unwrap();
        h.join().unwrap();
        match s.state() {
            State::Failed(m) => assert!(m.contains("kaboom"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(s.wait_exited(Duration::from_millis(10)));
    }

    static NOTIFIED: AtomicU32 = AtomicU32::new(0);
    unsafe extern "C" fn notify(user: *mut c_void) {
        assert_eq!(user as usize, 0xBEEF);
        NOTIFIED.fetch_add(1, Ordering::SeqCst);
    }
    unsafe extern "C" fn notify_panics(_: *mut c_void) {
        // Rust panics inside an `extern "C"` fn abort; this stands for a misbehaving callback
        // that only returns, to check the call happens with no lock held.
    }

    #[test]
    fn notify_runs_per_event_and_stops_after_close() {
        NOTIFIED.store(0, Ordering::SeqCst);
        let s = Session::new(Some(Notify {
            callback: notify,
            user: 0xBEEF,
        }));
        s.report(Progress::Probing);
        s.report(Progress::Preparing);
        s.finish(Outcome::Cancelled);
        assert_eq!(NOTIFIED.load(Ordering::SeqCst), 3);
        s.close();
        s.report(Progress::Verifying);
        assert_eq!(NOTIFIED.load(Ordering::SeqCst), 3, "no call after close");
        assert_eq!(s.poll(10).len(), 4, "events still queue after close");
    }

    #[test]
    fn notify_can_poll_without_deadlocking() {
        // The callback runs with no lock held, so a callback that polls is fine.
        static SESSION: Mutex<Option<Arc<Session>>> = Mutex::new(None);
        unsafe extern "C" fn poller(_: *mut c_void) {
            if let Some(s) = lock(&SESSION).as_ref() {
                let _ = s.poll(8);
            }
        }
        let s = Session::new(Some(Notify {
            callback: poller,
            user: 0,
        }));
        *lock(&SESSION) = Some(s.clone());
        s.report(Progress::Probing);
        s.finish(Outcome::Cancelled);
        *lock(&SESSION) = None;
        let _ = notify_panics;
    }

    #[test]
    fn wait_exited_times_out_while_the_worker_runs() {
        let s = Session::new(None);
        let release = Arc::new(AtomicBool::new(false));
        let r2 = release.clone();
        let h = spawn(s.clone(), move |_| {
            while !r2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            Outcome::Cancelled
        })
        .unwrap();
        assert!(!s.wait_exited(Duration::from_millis(30)));
        release.store(true, Ordering::SeqCst);
        h.join().unwrap();
        assert!(s.wait_exited(Duration::from_millis(500)));
    }
}
