//! One run: a worker thread, a bounded event queue, a result, cancellation.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use crate::checks::{self, Check, Ctx};

pub(crate) const KIND_STARTED: i32 = 1;
pub(crate) const KIND_CHECK: i32 = 2;
pub(crate) const KIND_DONE: i32 = 3;
pub(crate) const KIND_FAILED: i32 = 4;
pub(crate) const KIND_CANCELLED: i32 = 5;

/// Events kept for the host. A run produces at most 7; the bound protects a host that never polls.
pub(crate) const QUEUE_CAPACITY: usize = 32;

pub(crate) const STATE_RUNNING: u8 = 0;
pub(crate) const STATE_DONE: u8 = 1;
pub(crate) const STATE_FAILED: u8 = 2;
pub(crate) const STATE_CANCELLED: u8 = 3;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub seq: u64,
    pub kind: i32,
    /// CHECK: 0 ok, 1 warn, 2 fail. DONE: the worst status. Otherwise 0.
    pub status: i32,
    pub id: String,
    pub message: String,
}

impl Event {
    fn terminal(&self) -> bool {
        matches!(self.kind, KIND_DONE | KIND_FAILED | KIND_CANCELLED)
    }
}

/// A bounded queue. When it is full the oldest event that is not terminal is dropped (and counted);
/// DONE, FAILED and CANCELLED are never dropped.
pub(crate) struct EventQueue {
    cap: usize,
    items: VecDeque<Event>,
    dropped: u64,
}

impl EventQueue {
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            items: VecDeque::new(),
            dropped: 0,
        }
    }

    pub(crate) fn push(&mut self, ev: Event) {
        if self.items.len() >= self.cap {
            match self.items.iter().position(|e| !e.terminal()) {
                Some(i) => {
                    self.items.remove(i);
                    self.dropped += 1;
                }
                None if ev.terminal() => {
                    self.items.pop_front();
                    self.dropped += 1;
                }
                None => {
                    self.dropped += 1;
                    return;
                }
            }
        }
        self.items.push_back(ev);
    }

    pub(crate) fn take(&mut self, max: usize) -> Vec<Event> {
        let n = max.min(self.items.len());
        self.items.drain(..n).collect()
    }

    pub(crate) fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }
}

/// The host's wake-up callback plus the gate that stops it firing once the session is closed.
pub(crate) struct WakeGate {
    f: Option<unsafe extern "C" fn(*mut c_void)>,
    user: usize,
    alive: AtomicBool,
    inflight: AtomicUsize,
}

impl WakeGate {
    pub(crate) fn new(f: Option<unsafe extern "C" fn(*mut c_void)>, user: *mut c_void) -> Self {
        Self {
            f,
            user: user as usize,
            alive: AtomicBool::new(true),
            inflight: AtomicUsize::new(0),
        }
    }

    pub(crate) fn wake(&self) {
        self.inflight.fetch_add(1, SeqCst);
        if self.alive.load(SeqCst) {
            if let Some(f) = self.f {
                // SAFETY: the host promised `f` and `user` stay valid until `ferrous_preflight_free`
                // returns; `close` (called before that) waits for a running call to finish.
                unsafe { f(self.user as *mut c_void) };
            }
        }
        self.inflight.fetch_sub(1, SeqCst);
    }

    /// After this returns the callback is not running and will not run again (a callback that
    /// never returns cannot hold the caller for more than two seconds).
    pub(crate) fn close(&self) {
        self.alive.store(false, SeqCst);
        let start = Instant::now();
        while self.inflight.load(SeqCst) != 0 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub(crate) struct Session {
    pub state: AtomicU8,
    events: Mutex<EventQueue>,
    result: Mutex<Option<String>>,
    seq: AtomicU64,
    pub cancel: Arc<AtomicBool>,
    gate: Arc<WakeGate>,
    worker: Mutex<Option<JoinHandle<()>>>,
    worker_id: Mutex<Option<ThreadId>>,
}

impl Session {
    pub(crate) fn new(gate: Arc<WakeGate>, cap: usize) -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(STATE_RUNNING),
            events: Mutex::new(EventQueue::new(cap)),
            result: Mutex::new(None),
            seq: AtomicU64::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
            gate,
            worker: Mutex::new(None),
            worker_id: Mutex::new(None),
        })
    }

    fn emit(&self, kind: i32, status: i32, id: &str, message: &str) {
        let ev = Event {
            seq: self.seq.fetch_add(1, SeqCst) + 1,
            kind,
            status,
            id: id.to_string(),
            message: message.to_string(),
        };
        lock(&self.events).push(ev);
        self.gate.wake();
    }

    /// Starts the worker, which runs `ctx` and reports through events.
    pub(crate) fn spawn(self: &Arc<Self>, ctx: Ctx) -> std::io::Result<()> {
        let me = self.clone();
        let h = std::thread::Builder::new()
            .name("ferrous-preflight".into())
            .spawn(move || me.work(ctx))?;
        *lock(&self.worker_id) = Some(h.thread().id());
        *lock(&self.worker) = Some(h);
        Ok(())
    }

    fn work(&self, ctx: Ctx) {
        let started = Instant::now();
        self.emit(KIND_STARTED, 0, "", "");
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            checks::run_all(&ctx, &|c: &Check| {
                self.emit(KIND_CHECK, c.status.code(), c.id, &c.detail);
            })
        }));
        match run {
            _ if self.cancel.load(SeqCst) => {
                self.state.store(STATE_CANCELLED, SeqCst);
                self.emit(KIND_CANCELLED, 0, "", "");
            }
            Ok(list) => {
                let worst = list.iter().map(|c| c.status.code()).max().unwrap_or(0);
                let json = checks::result_json(&list, started.elapsed()).to_string();
                *lock(&self.result) = Some(json);
                self.state.store(STATE_DONE, SeqCst);
                self.emit(KIND_DONE, worst, "", "");
            }
            Err(_) => {
                self.state.store(STATE_FAILED, SeqCst);
                self.emit(
                    KIND_FAILED,
                    0,
                    "",
                    "The pre-flight run hit an internal error.",
                );
            }
        }
    }

    pub(crate) fn take_events(&self, max: usize) -> Vec<Event> {
        lock(&self.events).take(max)
    }

    pub(crate) fn take_dropped(&self) -> u64 {
        lock(&self.events).take_dropped()
    }

    pub(crate) fn result(&self) -> Option<String> {
        lock(&self.result).clone()
    }

    pub(crate) fn on_worker_thread(&self) -> bool {
        *lock(&self.worker_id) == Some(std::thread::current().id())
    }

    /// Cancels, stops the wake callback and waits (bounded) for the worker. Safe to repeat.
    pub(crate) fn close(&self) {
        self.cancel.store(true, SeqCst);
        self.gate.close();
        let h = lock(&self.worker).take();
        if let Some(h) = h {
            let t = Instant::now();
            while !h.is_finished() && t.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(2));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: i32, n: u64) -> Event {
        Event {
            seq: n,
            kind,
            status: 0,
            id: format!("e{n}"),
            message: String::new(),
        }
    }

    #[test]
    fn overflow_drops_oldest_non_terminal_and_counts() {
        let mut q = EventQueue::new(3);
        for n in 1..=3 {
            q.push(ev(KIND_CHECK, n));
        }
        q.push(ev(KIND_CHECK, 4));
        q.push(ev(KIND_CHECK, 5));
        assert_eq!(q.take_dropped(), 2);
        assert_eq!(q.take_dropped(), 0, "reported once");
        let ids: Vec<_> = q.take(10).into_iter().map(|e| e.seq).collect();
        assert_eq!(ids, [3, 4, 5]);
    }

    #[test]
    fn terminal_events_survive_overflow() {
        let mut q = EventQueue::new(2);
        q.push(ev(KIND_CHECK, 1));
        q.push(ev(KIND_DONE, 2));
        q.push(ev(KIND_CHECK, 3)); // evicts the CHECK, keeps DONE
        q.push(ev(KIND_CHECK, 4)); // evicts CHECK 3
        let got: Vec<_> = q.take(10).into_iter().map(|e| (e.kind, e.seq)).collect();
        assert_eq!(got, [(KIND_DONE, 2), (KIND_CHECK, 4)]);
        // a full queue of terminal events drops the new non-terminal event
        let mut q = EventQueue::new(1);
        q.push(ev(KIND_DONE, 1));
        q.push(ev(KIND_CHECK, 2));
        assert_eq!(q.take(10).len(), 1);
        assert_eq!(q.take_dropped(), 1);
    }

    #[test]
    fn take_respects_max() {
        let mut q = EventQueue::new(8);
        for n in 1..=5 {
            q.push(ev(KIND_CHECK, n));
        }
        assert_eq!(q.take(2).len(), 2);
        assert_eq!(q.take(10).len(), 3);
        assert!(q.take(10).is_empty());
    }
}
