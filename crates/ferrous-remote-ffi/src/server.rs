//! The server side of the ABI: one [`Inner`] per started server.
//!
//! Threads:
//! - the **worker** (`remote-ffi`): binds the listener, then pumps calls from the server into the
//!   pending table and expires calls the host did not answer;
//! - ferrous-remote's own accept thread and one thread per connected client.
//!
//! The host (Qt) only ever calls `poll`/`reply`/`emit`/`status`, which lock the pending table or
//! the server for a few microseconds. The host's wake-up callback is invoked from the worker thread
//! only, never while any lock is held, and never after `stop` returns.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use ferrous_remote::{RemoteCall, RemoteServer, Reply, TlsConfig};
use serde_json::{json, Value};

/// How long the host has to answer a request before the client gets a 500.
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Calls held (queued or handed to the host and unanswered) at once.
pub(crate) const MAX_PENDING: usize = 64;
/// Largest request, as JSON text, that is queued.
pub(crate) const MAX_REQUEST_BYTES: usize = 256 * 1024;
/// obs-websocket status code sent for a timeout, an overloaded queue and a stopped server.
pub(crate) const STATUS_UNHANDLED: u16 = 500;
const REQUEST_TOO_LARGE: u16 = 400;

pub(crate) const STATE_STARTING: u8 = 0;
pub(crate) const STATE_RUNNING: u8 = 1;
pub(crate) const STATE_FAILED: u8 = 2;
pub(crate) const STATE_STOPPED: u8 = 3;

pub(crate) fn state_name(s: u8) -> &'static str {
    match s {
        STATE_STARTING => "starting",
        STATE_RUNNING => "running",
        STATE_FAILED => "failed",
        _ => "stopped",
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The host's wake-up callback plus the gate that stops it firing after `stop`.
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
                // SAFETY: the host promised `f` and `user` stay valid until `ferrous_remote_free`
                // returns, and `close` (called before that) waits for this call to finish.
                unsafe { f(self.user as *mut c_void) };
            }
        }
        self.inflight.fetch_sub(1, SeqCst);
    }

    /// After this returns the callback is not running and will not run again (bounded wait: a
    /// callback that never returns cannot hold `stop` for more than two seconds).
    pub(crate) fn close(&self) {
        self.alive.store(false, SeqCst);
        let start = Instant::now();
        while self.inflight.load(SeqCst) != 0 && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

struct Pending {
    request_json: String,
    reply: Sender<Reply>,
    received: Instant,
}

#[derive(Default)]
struct Table {
    next_id: u64,
    /// Ids queued and not yet handed to the host, oldest first.
    ready: VecDeque<u64>,
    /// Every call that has not been answered: queued, or handed out and awaiting `reply`.
    map: HashMap<u64, Pending>,
}

pub(crate) struct Params {
    pub capacity: usize,
    pub timeout: Duration,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            capacity: MAX_PENDING,
            timeout: REPLY_TIMEOUT,
        }
    }
}

pub(crate) struct Inner {
    pub state: AtomicU8,
    port: AtomicU64,
    pub allow_network: bool,
    pub has_password: bool,
    pub tls: bool,
    last_error: Mutex<Option<String>>,
    server: Mutex<Option<RemoteServer>>,
    table: Mutex<Table>,
    dropped_total: AtomicU64,
    dropped_unreported: AtomicU64,
    stop_requested: AtomicBool,
    stopped: AtomicBool,
    gate: Arc<WakeGate>,
    worker: Mutex<Option<JoinHandle<()>>>,
    worker_id: Mutex<Option<ThreadId>>,
    params: Params,
}

pub(crate) struct Config {
    pub port: u16,
    pub password: Option<String>,
    pub allow_network: bool,
    /// `None`: plain `ws://`. `Some`: `wss://` with this certificate and key.
    pub tls: Option<TlsConfig>,
}

impl Inner {
    pub(crate) fn new(cfg: &Config, gate: Arc<WakeGate>, params: Params) -> Arc<Self> {
        Arc::new(Self {
            state: AtomicU8::new(STATE_STARTING),
            port: AtomicU64::new(u64::from(cfg.port)),
            allow_network: cfg.allow_network,
            has_password: cfg.password.as_deref().is_some_and(|p| !p.is_empty()),
            tls: cfg.tls.is_some(),
            last_error: Mutex::new(None),
            server: Mutex::new(None),
            table: Mutex::new(Table::default()),
            dropped_total: AtomicU64::new(0),
            dropped_unreported: AtomicU64::new(0),
            stop_requested: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            gate,
            worker: Mutex::new(None),
            worker_id: Mutex::new(None),
            params,
        })
    }

    /// Spawns the worker. Returns immediately; the bind happens on the worker.
    pub(crate) fn spawn(self: &Arc<Self>, cfg: Config) -> std::io::Result<()> {
        let me = self.clone();
        let handle = std::thread::Builder::new()
            .name("remote-ffi".into())
            .spawn(move || me.run(cfg))?;
        *lock(&self.worker_id) = Some(handle.thread().id());
        *lock(&self.worker) = Some(handle);
        Ok(())
    }

    fn run(self: Arc<Self>, cfg: Config) {
        let (tx, rx) = crossbeam_channel::unbounded::<RemoteCall>();
        // The server's own wake is a no-op: the host is woken after a call is in the table, so a
        // wake never finds an empty queue.
        let started = RemoteServer::start_on_with_tls(
            cfg.allow_network,
            cfg.port,
            cfg.password,
            cfg.tls,
            tx,
            Arc::new(|| {}),
        );
        match started {
            Ok(server) => {
                self.port.store(u64::from(server.port()), SeqCst);
                if self.stop_requested.load(SeqCst) {
                    drop(server);
                    return;
                }
                log::info!(
                    "remote control listening on port {} ({})",
                    server.port(),
                    if server.is_tls() { "wss" } else { "ws" }
                );
                *lock(&self.server) = Some(server);
                self.state.store(STATE_RUNNING, SeqCst);
                self.gate.wake();
                self.pump(&rx);
            }
            Err(e) => {
                // The OS error ("address in use", ...) or the TLS file problem. Never contains the
                // password.
                let msg = format!("{e:#}");
                log::warn!("remote control failed to start: {msg}");
                *lock(&self.last_error) = Some(msg);
                self.state.store(STATE_FAILED, SeqCst);
                self.gate.wake();
            }
        }
    }

    fn pump(&self, rx: &Receiver<RemoteCall>) {
        while !self.stop_requested.load(SeqCst) {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(call) => {
                    if self.admit(call) {
                        self.gate.wake();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.expire();
        }
        // Anything the server already handed over gets an answer rather than a 10 s wait.
        while let Ok(call) = rx.try_recv() {
            let _ = call
                .reply
                .send(Err((STATUS_UNHANDLED, "remote control stopped".into())));
        }
    }

    /// Queues a call. Returns whether the host should be woken.
    pub(crate) fn admit(&self, call: RemoteCall) -> bool {
        let request = json!({ "requestType": call.request_type, "requestData": call.data });
        let text = request.to_string();
        if text.len() > MAX_REQUEST_BYTES {
            let _ = call
                .reply
                .send(Err((REQUEST_TOO_LARGE, "the request is too large".into())));
            return false;
        }
        let mut t = lock(&self.table);
        if t.map.len() >= self.params.capacity {
            drop(t);
            self.dropped_total.fetch_add(1, SeqCst);
            self.dropped_unreported.fetch_add(1, SeqCst);
            let _ = call
                .reply
                .send(Err((STATUS_UNHANDLED, "the app is busy; try again".into())));
            return false;
        }
        t.next_id += 1;
        let id = t.next_id;
        t.ready.push_back(id);
        t.map.insert(
            id,
            Pending {
                request_json: text,
                reply: call.reply,
                received: Instant::now(),
            },
        );
        true
    }

    /// Answers calls the host left unanswered past the timeout.
    pub(crate) fn expire(&self) {
        let expired: Vec<Pending> = {
            let mut t = lock(&self.table);
            let late: Vec<u64> = t
                .map
                .iter()
                .filter(|(_, p)| p.received.elapsed() >= self.params.timeout)
                .map(|(id, _)| *id)
                .collect();
            late.iter().filter_map(|id| t.map.remove(id)).collect()
        };
        for p in expired {
            let _ = p.reply.send(Err((
                STATUS_UNHANDLED,
                "the app did not handle the request".into(),
            )));
        }
    }

    /// Takes up to `max` queued calls (oldest first) as `(call_id, request_json)`.
    pub(crate) fn take_calls(&self, max: usize) -> Vec<(u64, String)> {
        let mut t = lock(&self.table);
        let mut out = Vec::new();
        while out.len() < max {
            let Some(id) = t.ready.pop_front() else { break };
            if let Some(p) = t.map.get(&id) {
                out.push((id, p.request_json.clone()));
            }
        }
        out
    }

    /// Returns the calls dropped since the last time this was asked.
    pub(crate) fn take_dropped(&self) -> u64 {
        self.dropped_unreported.swap(0, SeqCst)
    }

    /// Delivers the host's answer. `false`: no such pending call.
    pub(crate) fn answer(&self, call_id: u64, reply: Reply) -> bool {
        let pending = lock(&self.table).map.remove(&call_id);
        match pending {
            Some(p) => {
                let _ = p.reply.send(reply);
                true
            }
            None => false,
        }
    }

    pub(crate) fn emit(&self, event_type: &str, intent: u64, data: Value) -> bool {
        match lock(&self.server).as_ref() {
            Some(s) => {
                s.emit(event_type, intent, data);
                true
            }
            None => false,
        }
    }

    pub(crate) fn status_json(&self) -> Value {
        let state = self.state.load(SeqCst);
        let clients = lock(&self.server).as_ref().map_or(0, |s| s.client_count());
        let pending = lock(&self.table).map.len();
        json!({
            "state": state_name(state),
            "port": self.port.load(SeqCst),
            "clients": clients,
            "allow_network": self.allow_network,
            "has_password": self.has_password,
            "tls": self.tls,
            "last_error": *lock(&self.last_error),
            "pending_calls": pending,
            "dropped_calls": self.dropped_total.load(SeqCst),
        })
    }

    pub(crate) fn on_worker_thread(&self) -> bool {
        *lock(&self.worker_id) == Some(std::thread::current().id())
    }

    /// Stops the listener and every client, answers every unanswered call, and silences the wake
    /// callback. Idempotent; safe after a failed start.
    pub(crate) fn stop(&self) {
        if self.stopped.swap(true, SeqCst) {
            return;
        }
        self.stop_requested.store(true, SeqCst);
        self.gate.close();
        if let Some(w) = lock(&self.worker).take() {
            let _ = w.join();
        }
        // Dropping the server stops its accept thread; client threads see the stop flag within
        // about 50 ms and close their sockets.
        drop(lock(&self.server).take());
        let leftovers: Vec<Pending> = {
            let mut t = lock(&self.table);
            t.ready.clear();
            t.map.drain().map(|(_, p)| p).collect()
        };
        for p in leftovers {
            let _ = p
                .reply
                .send(Err((STATUS_UNHANDLED, "remote control stopped".into())));
        }
        if self.state.load(SeqCst) != STATE_FAILED {
            self.state.store(STATE_STOPPED, SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner(capacity: usize, timeout: Duration) -> Arc<Inner> {
        Inner::new(
            &Config {
                port: 0,
                password: None,
                allow_network: false,
                tls: None,
            },
            Arc::new(WakeGate::new(None, std::ptr::null_mut())),
            Params { capacity, timeout },
        )
    }

    fn call(name: &str) -> (RemoteCall, Receiver<Reply>) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        (
            RemoteCall {
                request_type: name.into(),
                data: json!({}),
                reply: tx,
            },
            rx,
        )
    }

    #[test]
    fn overflow_drops_and_counts_instead_of_growing() {
        let i = inner(3, Duration::from_secs(60));
        let mut rejected = Vec::new();
        for n in 0..10 {
            let (c, rx) = call(&format!("R{n}"));
            if !i.admit(c) {
                rejected.push(rx);
            }
        }
        assert_eq!(rejected.len(), 7);
        for rx in rejected {
            let r = rx.try_recv().expect("a dropped call is answered at once");
            assert_eq!(r.unwrap_err().0, 500);
        }
        assert_eq!(
            lock(&i.table).map.len(),
            3,
            "the table never grows past its bound"
        );
        assert_eq!(i.take_dropped(), 7);
        assert_eq!(i.take_dropped(), 0, "the unreported count resets");
        assert_eq!(i.status_json()["dropped_calls"], 7, "the total does not");
    }

    #[test]
    fn answered_and_polled_calls_free_their_slot() {
        let i = inner(2, Duration::from_secs(60));
        let (a, ra) = call("A");
        let (b, _rb) = call("B");
        assert!(i.admit(a) && i.admit(b));
        let taken = i.take_calls(10);
        assert_eq!(taken.len(), 2);
        // Handed out but unanswered still counts against the bound.
        let (c, _rc) = call("C");
        assert!(!i.admit(c));
        assert!(i.answer(taken[0].0, Ok(json!({"x": 1}))));
        assert_eq!(ra.try_recv().unwrap().unwrap()["x"], 1);
        let (d, _rd) = call("D");
        assert!(i.admit(d));
        assert!(!i.answer(taken[0].0, Ok(Value::Null)), "answered twice");
        assert!(!i.answer(9999, Ok(Value::Null)), "never existed");
    }

    #[test]
    fn unanswered_calls_expire_with_a_500() {
        let i = inner(8, Duration::from_millis(40));
        let (c, rx) = call("Slow");
        assert!(i.admit(c));
        i.expire();
        assert!(rx.try_recv().is_err(), "not yet");
        std::thread::sleep(Duration::from_millis(60));
        i.expire();
        let (code, msg) = rx.try_recv().unwrap().unwrap_err();
        assert_eq!(
            (code, msg.as_str()),
            (500, "the app did not handle the request")
        );
        assert!(!i.answer(1, Ok(Value::Null)), "a late answer is refused");
    }

    #[test]
    fn oversized_requests_are_rejected_not_queued() {
        let i = inner(8, Duration::from_secs(60));
        let (tx, rx) = crossbeam_channel::bounded(1);
        let big = RemoteCall {
            request_type: "X".into(),
            data: json!({ "blob": "a".repeat(MAX_REQUEST_BYTES) }),
            reply: tx,
        };
        assert!(!i.admit(big));
        assert_eq!(rx.try_recv().unwrap().unwrap_err().0, 400);
        assert_eq!(lock(&i.table).map.len(), 0);
    }

    #[test]
    fn polling_is_oldest_first_and_bounded_by_max() {
        let i = inner(8, Duration::from_secs(60));
        for n in 0..5 {
            let (c, rx) = call(&format!("R{n}"));
            std::mem::forget(rx);
            assert!(i.admit(c));
        }
        let first = i.take_calls(2);
        let rest = i.take_calls(10);
        assert_eq!((first.len(), rest.len()), (2, 3));
        assert!(first[0].1.contains("R0") && rest[2].1.contains("R4"));
        assert!(i.take_calls(10).is_empty(), "a call is handed out once");
    }

    #[test]
    fn wake_gate_never_fires_after_close() {
        static FIRED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn f(_: *mut c_void) {
            FIRED.fetch_add(1, SeqCst);
        }
        let g = WakeGate::new(Some(f), std::ptr::null_mut());
        g.wake();
        g.close();
        g.wake();
        assert_eq!(FIRED.load(SeqCst), 1);
    }
}
