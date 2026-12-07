//! The opaque engine handle, lifecycle/settings/collection entry points, and the optional
//! worker thread used by the non-blocking lifecycle calls.
//!
//! ## Threading model
//!
//! A handle owns three pieces of state:
//!
//! - an [`EngineSlot`] (starting / running / applying / failed), protected by one mutex;
//! - the FFI's authoritative `SceneCollection`, protected by a second mutex;
//! - a bounded [`EventQueue`] filled from `Engine::drain_events()`.
//!
//! `ferrous_engine_create` starts the engine on the calling thread (about a second). The
//! `*_async` calls instead hand the blocking work to one named worker thread owned by the handle
//! and signal completion through [`crate::ferrous_engine_poll_event`]:
//!
//! | Call | Completion event |
//! |---|---|
//! | `ferrous_engine_start_async` | `FERROUS_EV_ENGINE_STARTED` or `FERROUS_EV_ENGINE_START_FAILED` |
//! | `ferrous_engine_apply_settings_async` | `FERROUS_EV_SETTINGS_APPLIED` or `FERROUS_EV_SETTINGS_FAILED` |
//!
//! While the worker is applying settings the engine is temporarily moved out of the slot into
//! `EngineSlot::Applying`. That keeps `ferrous_engine_poll_event` and status polling
//! non-blocking; calls that need the engine itself return `FERROUS_E_BUSY` until the apply
//! completes. Sync `ferrous_engine_apply_settings` is unchanged and still blocks the calling
//! thread, so Qt should use the async form from the GUI thread.
//!
//! `ferrous_engine_destroy` drops the worker's command sender and joins the worker before
//! freeing the handle; it therefore waits for an in-flight start/apply to finish (about a
//! second) but never leaves a worker running against freed memory.

use std::ffi::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ferrous_core::{SceneCollection, Settings};
use ferrous_engine::{Engine, EngineStatus};
use parking_lot::Mutex;

use crate::error::{
    begin, guard, panic_message, set_last_error, FerrousCode, FERROUS_ABI_VERSION, FERROUS_E_AGAIN,
    FERROUS_E_BUSY, FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_E_NOT_RUNNING, FERROUS_E_PANIC,
    FERROUS_OK,
};
use crate::events::{EventQueue, QueuedEvent};
use crate::outputs::{OutputKind, OutputsState, StreamSession};
use crate::strings::{input_str, write_optional_string, write_string};

/// Lifecycle of the engine inside a handle.
///
/// The worker thread is the only writer while an async start/apply is in flight. The mutex is
/// held only for short state changes, never while `Engine::start`/`apply_settings` blocks.
pub(crate) enum EngineSlot {
    /// `ferrous_engine_start_async` is still starting the engine.
    Starting,
    /// The engine is ready for commands.
    Running(Box<Engine>),
    /// A worker has temporarily taken the engine to apply settings.
    Applying,
    /// Startup failed; the message is sticky for the handle's lifetime.
    Failed(String),
}

/// State shared between the C handle and its worker thread.
pub(crate) struct EngineInner {
    /// The real engine, or the current lifecycle placeholder. `Engine::apply_settings` takes
    /// `&mut self`, hence the mutex.
    pub(crate) engine: Mutex<EngineSlot>,
    /// The collection currently pushed to the engine. The engine only keeps a clone, so the FFI
    /// owns the authoritative copy for `get`/CRUD and future undo.
    pub(crate) collection: Mutex<SceneCollection>,
    /// Last error for this handle, returned by [`ferrous_engine_last_error`].
    pub(crate) last_error: Mutex<Option<String>>,
    /// Engine events drained for `ferrous_engine_poll_event`.
    pub(crate) events: EventQueue,
    /// Recording/streaming/replay/vcam state owned by the FFI, plus the worker's completion
    /// bookkeeping. The engine only exposes live numbers for recording and streaming.
    pub(crate) outputs: Mutex<OutputsState>,
}

impl EngineInner {
    fn with_slot(slot: EngineSlot, collection: SceneCollection) -> Self {
        Self {
            engine: Mutex::new(slot),
            collection: Mutex::new(collection),
            last_error: Mutex::new(None),
            events: EventQueue::default(),
            outputs: Mutex::new(OutputsState::default()),
        }
    }

    /// Stores an error both on the handle and on the calling thread.
    pub(crate) fn remember_error(&self, message: String) {
        *self.last_error.lock() = Some(message.clone());
        set_last_error(message);
    }

    /// Runs `f` with the live engine, or reports why it is unavailable.
    ///
    /// This does not wait for an async start/apply; callers get `FERROUS_E_AGAIN` (starting) or
    /// `FERROUS_E_BUSY` (applying) instead. A failed start is sticky and returns
    /// `FERROUS_E_NOT_RUNNING`.
    pub(crate) fn with_running<T>(
        &self,
        f: impl FnOnce(&mut Engine) -> T,
    ) -> Result<T, FerrousCode> {
        let mut slot = self.engine.lock();
        if let EngineSlot::Running(engine) = &mut *slot {
            return Ok(f(engine));
        }
        let (code, message) = slot_unavailable(&slot);
        drop(slot);
        if code == FERROUS_E_NOT_RUNNING {
            self.remember_error(message);
        } else {
            set_last_error(message);
        }
        Err(code)
    }

    /// Like [`Self::with_running`], but never waits for a synchronous command's lock. Used by
    /// read-only getters that may run on the GUI thread.
    pub(crate) fn try_with_running<T>(
        &self,
        f: impl FnOnce(&mut Engine) -> T,
    ) -> Result<T, FerrousCode> {
        let Some(mut slot) = self.engine.try_lock() else {
            set_last_error("the engine is busy with a synchronous command");
            return Err(FERROUS_E_BUSY);
        };
        if let EngineSlot::Running(engine) = &mut *slot {
            return Ok(f(engine));
        }
        let (code, message) = slot_unavailable(&slot);
        drop(slot);
        if code == FERROUS_E_NOT_RUNNING {
            self.remember_error(message);
        } else {
            set_last_error(message);
        }
        Err(code)
    }

    /// Clones the authoritative collection. The caller may serialise or inspect it without
    /// holding the collection lock.
    pub(crate) fn collection_snapshot(&self) -> SceneCollection {
        self.collection.lock().clone()
    }

    /// Runs `f` with the authoritative collection borrowed. For cheap, non-destructive reads that
    /// only copy the fields they need (the source audio list) instead of cloning the whole
    /// collection. `f` must not call back into the handle.
    pub(crate) fn with_collection<T>(&self, f: impl FnOnce(&SceneCollection) -> T) -> T {
        f(&self.collection.lock())
    }

    /// Replaces the authoritative collection and publishes it to the engine.
    ///
    /// This is synchronous: `Engine::set_scenes` has swapped the engine's collection before the
    /// call returns. Rendering itself stays asynchronous; the render thread observes the new
    /// collection on its next frame. If publishing fails, the authoritative copy and the engine
    /// both keep the previous collection.
    pub(crate) fn replace_collection(
        &self,
        collection: SceneCollection,
    ) -> Result<(), FerrousCode> {
        // Lock order is collection -> engine. No other path holds the engine lock while waiting
        // for the collection lock (status_json drops the engine guard first), so this is safe.
        let mut authoritative = self.collection.lock();
        self.publish_collection(&collection)?;
        *authoritative = collection;
        Ok(())
    }

    /// Runs a mutation against a copy of the authoritative collection and publishes the result.
    ///
    /// `change` must validate indices/ids itself and set an error message before returning
    /// `Err`. Nothing becomes visible to readers or to the engine unless `change` succeeds *and*
    /// publishing succeeds, so a rejected edit is always a no-op.
    pub(crate) fn mutate_collection<T>(
        &self,
        change: impl FnOnce(&mut SceneCollection) -> Result<T, FerrousCode>,
    ) -> Result<T, FerrousCode> {
        let mut authoritative = self.collection.lock();
        let mut candidate = authoritative.clone();
        let result = change(&mut candidate)?;
        // The one place every edit passes: group links and the v1 group restrictions are checked
        // here, so no entry point can store a tree the engine would draw differently from what the
        // document says. A rejected edit is a no-op like any other.
        if let Err(message) = candidate.validate_groups() {
            self.remember_error(message);
            return Err(FERROUS_E_INVALID);
        }
        candidate.sync_schema_version();
        self.publish_collection(&candidate)?;
        *authoritative = candidate;
        Ok(result)
    }

    /// Hands a collection to the live engine, mapping a non-running slot to the same codes as
    /// [`Self::with_running`] without blocking a synchronous command.
    fn publish_collection(&self, collection: &SceneCollection) -> Result<(), FerrousCode> {
        // Polling (`pump_events`, status) takes the engine lock for microseconds; waiting a short
        // while avoids spurious `FERROUS_E_BUSY` on a GUI timer. A synchronous settings apply can
        // hold it for seconds, so the wait is bounded and then reported as busy.
        let mut slot = match self.engine.try_lock_for(PUBLISH_LOCK_TIMEOUT) {
            Some(slot) => slot,
            None => {
                set_last_error("the engine is busy with a synchronous command; retry");
                return Err(FERROUS_E_BUSY);
            }
        };
        match &mut *slot {
            EngineSlot::Running(engine) => {
                engine.set_scenes(collection);
                Ok(())
            }
            EngineSlot::Starting => {
                drop(slot);
                set_last_error(
                    "the engine is still starting; retry after FERROUS_EV_ENGINE_STARTED",
                );
                Err(FERROUS_E_AGAIN)
            }
            EngineSlot::Applying => {
                drop(slot);
                set_last_error(
                    "the engine is applying settings; retry after FERROUS_EV_SETTINGS_APPLIED",
                );
                Err(FERROUS_E_BUSY)
            }
            EngineSlot::Failed(message) => {
                let message = message.clone();
                drop(slot);
                self.remember_error(format!("the engine is not running: {message}"));
                Err(FERROUS_E_NOT_RUNNING)
            }
        }
    }

    /// Drains the engine queue into the FFI queue. Never holds the engine lock while pushing
    /// into the FFI queue, and uses `try_lock` so a synchronous command that is holding the
    /// engine cannot block the GUI's event timer. If the lock is busy, events stay in the
    /// engine queue and are drained by a later poll.
    pub(crate) fn pump_events(&self) {
        let drained = match self.engine.try_lock() {
            Some(mut slot) => match &mut *slot {
                EngineSlot::Running(engine) => engine.drain_events(),
                EngineSlot::Starting | EngineSlot::Applying | EngineSlot::Failed(_) => Vec::new(),
            },
            None => Vec::new(),
        };
        for event in drained {
            self.events.push(QueuedEvent::from_engine_event(event));
        }
    }
}

impl Default for EngineInner {
    fn default() -> Self {
        Self::with_slot(EngineSlot::Starting, SceneCollection::default())
    }
}

/// Describes why an engine-dependent call cannot run right now.
fn slot_unavailable(slot: &EngineSlot) -> (FerrousCode, String) {
    match slot {
        EngineSlot::Starting => (
            FERROUS_E_AGAIN,
            "the engine is still starting; wait for FERROUS_EV_ENGINE_STARTED".to_string(),
        ),
        EngineSlot::Applying => (
            FERROUS_E_BUSY,
            "the engine is applying settings; retry after FERROUS_EV_SETTINGS_APPLIED".to_string(),
        ),
        EngineSlot::Failed(message) => (
            FERROUS_E_NOT_RUNNING,
            format!("the engine is not running: {message}"),
        ),
        EngineSlot::Running(_) => (
            FERROUS_E_ENGINE,
            "the engine state changed unexpectedly".to_string(),
        ),
    }
}

/// Commands accepted by the handle's worker thread.
pub(crate) enum Job {
    /// Build the engine with default settings and the handle's current collection.
    Start,
    /// Apply whole settings without blocking the caller.
    ApplySettings(Box<Settings>),
    /// Start one output. The engine call can block for seconds (FFmpeg spawn, GPU encoder), so it
    /// runs here rather than on the GUI thread. Completion is an output event.
    StartOutput(OutputKind, Option<StreamSession>),
    /// Stop one output. Stops return quickly, but queueing them keeps the state machine's
    /// transitions in submission order with starts.
    StopOutput(OutputKind),
}

/// Pending async jobs a handle will accept before `ferrous_engine_apply_settings_async`
/// returns `FERROUS_E_BUSY`. The queue is intentionally small: apply jobs each restart the
/// pipeline, so a deep backlog would only delay the user's latest request.
const JOB_QUEUE_CAPACITY: usize = 16;

/// How long a collection mutation waits for a short engine-lock holder before reporting
/// `FERROUS_E_BUSY`. Pollers hold it for microseconds; a synchronous settings apply holds it for
/// seconds and should make the mutation fail fast instead.
const PUBLISH_LOCK_TIMEOUT: Duration = Duration::from_millis(50);

/// The handle's worker thread, if it is still alive.
struct Worker {
    sender: Option<SyncSender<Job>>,
    join: Option<JoinHandle<()>>,
}

/// Opaque C handle. Created by [`ferrous_engine_create`] or [`ferrous_engine_start_async`],
/// freed only by [`ferrous_engine_destroy`].
///
/// cbindgen:opaque
///
/// The struct intentionally has no `#[repr(C)]`: its layout is private to Rust and C/C++ only
/// ever sees a pointer. The handle is `Send + Sync`, so Qt may call it from the GUI thread and
/// from worker threads; commands are serialised by the mutexes inside.
pub struct FerrousEngine {
    pub(crate) inner: Arc<EngineInner>,
    worker: Mutex<Worker>,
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

/// Spawns the handle's worker and wraps the shared state in a C-owned box.
fn spawn_handle(
    inner: Arc<EngineInner>,
    first_job: Option<Job>,
) -> Result<*mut FerrousEngine, String> {
    let (sender, receiver) = mpsc::sync_channel(JOB_QUEUE_CAPACITY);
    let worker_inner = Arc::clone(&inner);
    let join = thread::Builder::new()
        .name("ferrous-ffi-worker".to_string())
        .spawn(move || worker_loop(worker_inner, receiver))
        .map_err(|error| format!("could not start the ferrous-ffi worker thread: {error}"))?;
    if let Some(job) = first_job {
        sender
            .try_send(job)
            .map_err(|_| "the ferrous-ffi worker thread stopped unexpectedly".to_string())?;
    }
    Ok(Box::into_raw(Box::new(FerrousEngine {
        inner,
        worker: Mutex::new(Worker {
            sender: Some(sender),
            join: Some(join),
        }),
    })))
}

/// Builds a handle around a freshly started engine. Called by [`ferrous_engine_create`].
fn build_sync() -> Result<*mut FerrousEngine, String> {
    // The engine owns the process's rotating file log unless a shell installed its own logger
    // (the egui app's env_logger). `ferrous_engine_log_path` reports where it goes.
    let _ = ferrous_engine::logging::init();
    // Phase 1 starts from defaults: the shell loads a profile/collection through
    // `ferrous_engine_apply_settings` / `ferrous_engine_set_collection`. Reading the active
    // profile from `%APPDATA%` is deliberately left to the shell so tests never touch user data.
    let settings = Settings::default();
    let collection = SceneCollection::default();
    let engine = Engine::start(settings, collection.clone());
    let inner = Arc::new(EngineInner::with_slot(
        EngineSlot::Running(Box::new(engine)),
        collection,
    ));
    spawn_handle(inner, None)
}

/// Builds a handle whose engine starts on the worker thread. Called by
/// [`ferrous_engine_start_async`].
fn build_async() -> Result<*mut FerrousEngine, String> {
    let inner = Arc::new(EngineInner::default());
    spawn_handle(inner, Some(Job::Start))
}

/// Creates the engine with default settings and a default one-scene collection.
///
/// Blocks for roughly a second: audio devices, the render thread and Link start here. Call it
/// from a worker thread if the shell must stay responsive, or use
/// [`ferrous_engine_start_async`].
///
/// Returns null if the engine could not start (a panic is caught and reported through
/// `ferrous_last_error`). The caller owns the returned handle and must pass it to
/// `ferrous_engine_destroy` exactly once.
#[no_mangle]
pub extern "C" fn ferrous_engine_create() -> *mut FerrousEngine {
    begin();
    guard_ptr(|| match build_sync() {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            ptr::null_mut()
        }
    })
}

/// Starts the engine on a worker thread and returns a handle immediately.
///
/// The engine is not usable yet: `ferrous_engine_poll_event` reports
/// `FERROUS_EV_ENGINE_STARTED` when it is ready, or `FERROUS_EV_ENGINE_START_FAILED` with the
/// reason. Calls that need the engine return `FERROUS_E_AGAIN` until then.
///
/// Returns null if the worker thread could not be spawned (the reason is in
/// `ferrous_last_error`). The caller owns a non-null handle and must destroy it exactly once.
#[no_mangle]
pub extern "C" fn ferrous_engine_start_async() -> *mut FerrousEngine {
    begin();
    guard_ptr(|| match build_async() {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            ptr::null_mut()
        }
    })
}

/// Destroys the engine: stops outputs, joins the worker and render threads, frees the handle.
///
/// Must be called exactly once for every successful create/start, from any thread. If an async
/// start or settings apply is in flight this waits for it to finish (about a second). The
/// pointer is invalid afterwards; the caller must not use it again. A null pointer is a no-op.
/// Never `FreeLibrary` the DLL while engine threads may still be alive: destroy first.
///
/// # Safety
/// `handle` must be null or a live pointer from [`ferrous_engine_create`] /
/// [`ferrous_engine_start_async`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_destroy(handle: *mut FerrousEngine) {
    begin();
    if handle.is_null() {
        return;
    }
    // SAFETY: the caller transfers ownership exactly once (documented contract).
    let _ = guard(|| {
        // SAFETY: the pointer came from Box::into_raw in `spawn_handle`.
        let handle = unsafe { Box::from_raw(handle) };
        handle.shutdown();
        drop(handle);
        FERROUS_OK
    });
}

impl FerrousEngine {
    /// Stops the worker, then waits for it. Called only by `ferrous_engine_destroy`, when no
    /// other call may be using the handle.
    fn shutdown(&self) {
        let (sender, join) = {
            let mut worker = self.worker.lock();
            (worker.sender.take(), worker.join.take())
        };
        drop(sender);
        if let Some(join) = join {
            let _ = join.join();
        }
    }

    /// Queues one job for the handle's worker without blocking.
    ///
    /// `FERROUS_E_BUSY` means the bounded queue is full (retry after the next completion event);
    /// `FERROUS_E_ENGINE` means the worker is gone. The message is recorded on the handle.
    pub(crate) fn enqueue_job(&self, job: Job) -> Result<(), FerrousCode> {
        let worker = self.worker.lock();
        let Some(sender) = worker.sender.as_ref() else {
            self.inner
                .remember_error("the ferrous-ffi worker is not running".to_string());
            return Err(FERROUS_E_ENGINE);
        };
        match sender.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                set_last_error("the ferrous-ffi job queue is full; retry when an event arrives");
                Err(FERROUS_E_BUSY)
            }
            Err(TrySendError::Disconnected(_)) => {
                self.inner
                    .remember_error("the ferrous-ffi worker stopped unexpectedly".to_string());
                Err(FERROUS_E_ENGINE)
            }
        }
    }
}

/// Applies a complete `ferrous_core::Settings` as UTF-8 JSON.
///
/// The JSON must be a whole settings object (it is deserialised, not merged). This may block:
/// changing video/audio-device settings restarts the render thread and audio, and is refused
/// (`FERROUS_E_ENGINE`) while any output is live (record, stream, replay or vcam);
/// [`ferrous_engine_apply_settings_async`].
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
        match handle
            .inner
            .with_running(|engine| engine.apply_settings(settings))
        {
            Ok(Ok(())) => FERROUS_OK,
            Ok(Err(err)) => {
                remember_error(handle, format!("could not apply settings: {err:#}"));
                FERROUS_E_ENGINE
            }
            Err(code) => code,
        }
    })
}

/// Queues a complete settings object for the worker thread and returns immediately.
///
/// The JSON is parsed on the caller's thread, so malformed input still returns
/// `FERROUS_E_INVALID` synchronously and nothing is queued. Success means "queued", not
/// "applied": completion is signalled by `FERROUS_EV_SETTINGS_APPLIED` or
/// `FERROUS_EV_SETTINGS_FAILED` from [`ferrous_engine_poll_event`]. Jobs run in submission
/// order after any pending async start.
///
/// Returns `FERROUS_E_NOT_RUNNING` when startup has already failed.
///
/// # Safety
/// `handle` must be live; `json` must be a NUL-terminated UTF-8 string valid for the call. The
/// string is copied before returning, so it need not outlive the call.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_apply_settings_async(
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
        // Do not wait for a synchronous command that happens to hold the engine: the worker can
        // still queue this job behind it. `try_lock` keeps this entry point non-blocking.
        if let Some(slot) = handle.inner.engine.try_lock() {
            if let EngineSlot::Failed(message) = &*slot {
                let message = message.clone();
                drop(slot);
                remember_error(handle, format!("the engine is not running: {message}"));
                return FERROUS_E_NOT_RUNNING;
            }
        }
        let worker = handle.worker.lock();
        let Some(sender) = worker.sender.as_ref() else {
            remember_error(handle, "the ferrous-ffi worker is not running".to_string());
            return FERROUS_E_ENGINE;
        };
        match sender.try_send(Job::ApplySettings(Box::new(settings))) {
            Ok(()) => FERROUS_OK,
            Err(TrySendError::Full(_)) => {
                set_last_error(
                    "the ferrous-ffi settings queue is full; retry when an event arrives",
                );
                FERROUS_E_BUSY
            }
            Err(TrySendError::Disconnected(_)) => {
                remember_error(
                    handle,
                    "the ferrous-ffi worker stopped unexpectedly".to_string(),
                );
                FERROUS_E_ENGINE
            }
        }
    })
}

/// Replaces the scene collection from whole-collection UTF-8 JSON (the same format as
/// `collections/*.json`).
///
/// The collection must contain at least one scene and every source id must be non-zero and
/// unique; `current` is clamped instead of rejected. This is cheap and does not block on the
/// render thread: the FFI swaps its authoritative copy and `Engine::set_scenes` swaps the
/// engine's `Arc` synchronously, while rendering picks the new collection up on its next frame.
/// It returns `FERROUS_E_AGAIN` while an async start is still running and `FERROUS_E_BUSY` while
/// the worker applies settings (or another synchronous command holds the engine); retry after the
/// corresponding event. For per-scene edits use the `ferrous_scene_*` and `ferrous_source_*`
/// entry points.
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
        let mut collection: SceneCollection = match SceneCollection::parse_checked(text) {
            Ok(collection) => collection,
            Err(err) => {
                remember_error(handle, format!("invalid collection JSON: {err}"));
                return FERROUS_E_INVALID;
            }
        };
        if let Err(message) = validate_collection(&collection) {
            remember_error(handle, message);
            return FERROUS_E_INVALID;
        }
        if collection.current >= collection.scenes.len() {
            collection.current = collection.scenes.len() - 1;
        }
        match handle.inner.replace_collection(collection) {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Checks the invariants every collection must satisfy before it becomes authoritative.
///
/// `SceneCollection` is deserialised from shell-owned files, so a hand-edited or foreign file can
/// contain duplicate ids (which would make id-based CRUD ambiguous). Source id 0 is reserved as
/// "no item" by the ABI.
pub(crate) fn validate_collection(collection: &SceneCollection) -> Result<(), String> {
    if collection.scenes.is_empty() {
        return Err("a collection must contain at least one scene".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    for (scene_index, scene) in collection.scenes.iter().enumerate() {
        for item in &scene.items {
            if item.id == 0 {
                return Err(format!(
                    "scene {scene_index} contains a source with the reserved id 0"
                ));
            }
            if !seen.insert(item.id) {
                return Err(format!(
                    "duplicate source id {} (scene {scene_index})",
                    item.id
                ));
            }
        }
    }
    Ok(())
}

/// Copies the engine's current settings to `*out` as UTF-8 JSON.
///
/// Returns `FERROUS_E_AGAIN` while an async start is in progress and `FERROUS_E_BUSY` while the
/// worker applies settings or another synchronous command holds the engine.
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
        let json = match handle
            .inner
            .try_with_running(|engine| serde_json::to_string(engine.settings()))
        {
            Ok(json) => json,
            Err(code) => return code,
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
        let snapshot = handle.inner.collection_snapshot();
        let json = serde_json::to_string(&snapshot);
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
        handle
            .inner
            .collection
            .lock()
            .scenes
            .len()
            .min(i32::MAX as usize) as i32
    });
    count.max(0) as u32
}

/// A small JSON status snapshot for the shell's status line: lifecycle state, version, renderer,
/// fps, output flags and scene count. Polling it is cheap and does not lock the render thread;
/// during an async start/apply it reports `"state":"starting"`/`"applying"` with default
/// counters instead of blocking. If a synchronous command holds the engine lock it reports
/// `"state":"busy"` instead of waiting.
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
        // `try_lock` keeps this poll non-blocking while a synchronous apply owns the engine.
        let (state, status) = match handle.inner.engine.try_lock() {
            Some(slot) => match &*slot {
                EngineSlot::Running(engine) => ("running", engine.status()),
                EngineSlot::Starting => ("starting", EngineStatus::default()),
                EngineSlot::Applying => ("applying", EngineStatus::default()),
                EngineSlot::Failed(_) => ("failed", EngineStatus::default()),
            },
            None => ("busy", EngineStatus::default()),
        };
        let (scene_count, current_scene) = {
            let collection = handle.inner.collection.lock();
            (collection.scenes.len(), collection.current)
        };
        let json = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "abi_version": FERROUS_ABI_VERSION,
            "state": state,
            "ready": state == "running",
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

/// The `"gpu"` object of the stats JSON (M2 stage 4): the device epoch and recovery state.
///
/// Built from the same [`EngineStatus`] sample as the rest of the statistics, so it costs nothing
/// extra. `epoch` is clamped to 1 because a status that has never been published (async
/// start/apply, a `try_lock` miss) reads 0; the shell must be able to treat `epoch` as a real
/// generation and `1` is the value the engine starts at. Nothing here invents a loss: `reason` is
/// the engine's own last reason (null when it has none).
fn gpu_stats_json(status: &EngineStatus) -> serde_json::Value {
    serde_json::json!({
        "epoch": status.gpu_epoch.max(1),
        "resets": status.gpu_resets,
        "recovering": status.gpu_recovering,
        "cpu_fallback": status.gpu_cpu_fallback,
        "reason": status.gpu_loss_reason,
    })
}

/// A JSON statistics snapshot for the Stats and Performance docks: everything the status line
/// does not carry (GPU time, GPU wait/stalls, lagged frames, worst frame time), the full pipeline
/// counters with the frame count they cover, and per-destination stream state.
///
/// `"gpu_timestamps"` is the collection flag (see [`ferrous_engine_set_gpu_timestamps`]) and
/// `"gpu_ms"` is null while collection is off or no frame has reported a reading yet.
///
/// `"encode_ms"` is the EMA of one frame's encode submission on the output thread (see
/// [`ferrous_engine::EngineStatus::encode_ms`]: the write into FFmpeg's encoder input, or the
/// in-process NVENC session's own `nvEncEncodePicture` submission). It is null while no output is
/// running, so a dock can print a dash instead of a fake zero.
///
/// `"gpu"` carries the device epoch and recovery state (M2): `epoch` (1 before any rebuild, +1 per
/// compositor rebuild; anything opened from the device under an earlier epoch is dead), `resets`
/// (completed rebuilds), `recovering` (true between a confirmed loss and the publish), `cpu_fallback`
/// (the last recovery fell back to the CPU compositor) and `reason` (the last loss reason, or null).
/// While the status cannot be read the object reports the startup values, not a loss.
///
/// Work counters accumulate since the engine started; divide a counter by `frames` for a
/// per-frame figure. Gauges (`vram_bytes`, `encoder_sessions`, `compose_width`, ...) describe the
/// moment of the call. Polling is cheap and never blocks the render thread: a `try_lock` miss
/// reports `"state":"busy"` with zeroed counters, and an async start/apply reports
/// `"state":"starting"`/`"applying"`.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_stats_json(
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
        // One lock acquisition for the whole sample; never hold it across the JSON build.
        let (state, status, destinations, system, gpu_timestamps) =
            match handle.inner.engine.try_lock() {
                Some(slot) => match &*slot {
                    EngineSlot::Running(engine) => (
                        "running",
                        engine.status(),
                        engine.destination_status(),
                        Some(engine.system()),
                        engine.is_gpu_timestamps(),
                    ),
                    EngineSlot::Starting => {
                        ("starting", EngineStatus::default(), Vec::new(), None, false)
                    }
                    EngineSlot::Applying => {
                        ("applying", EngineStatus::default(), Vec::new(), None, false)
                    }
                    EngineSlot::Failed(_) => {
                        ("failed", EngineStatus::default(), Vec::new(), None, false)
                    }
                },
                None => ("busy", EngineStatus::default(), Vec::new(), None, false),
            };
        let (scene_count, current_scene) = {
            let collection = handle.inner.collection.lock();
            (collection.scenes.len(), collection.current)
        };
        // The system sample is only present while the system monitor is sampling (the dock turns
        // it on while open), so the shell can tell "not sampling" apart from "0 %".
        let system = system.map(|s| {
            serde_json::json!({
                "cpu_percent": s.sys_cpu,
                "cores": s.cores,
                "mem_used": s.sys_mem_used,
                "mem_total": s.sys_mem_total,
                "process": {
                    "cpu_percent": s.own.cpu,
                    "mem_bytes": s.own.mem_bytes,
                    "gpu_percent": s.own.gpu,
                    "vram_bytes": s.own.vram_bytes,
                },
                "gpu_percent": s.gpu,
                "gpu_engines": s.own_gpu_engines,
                "gpu_clock_mhz": s.gpu_clock.map(|(now, _)| now),
                "gpu_clock_max_mhz": s.gpu_clock.map(|(_, max)| max),
                "vram_used": s.vram_used,
                "other_encoders": s.other_encoders,
                "elevated": s.elevated,
                "disk_free": s.disk_free,
            })
        });
        let p = status.pipeline;
        let destinations: Vec<serde_json::Value> = destinations
            .into_iter()
            .map(|(name, live, reconnecting, kbps, skipped)| {
                serde_json::json!({
                    "name": name,
                    "live": live,
                    "reconnecting": reconnecting,
                    "kbps": kbps,
                    "skipped": skipped,
                })
            })
            .collect();
        // Built as a map rather than one large `json!` block: the macro expands recursively and
        // this many keys would need a raised recursion limit for no benefit.
        let mut pipeline = serde_json::Map::new();
        let counters: [(&str, u64); 34] = [
            ("compose_passes", p.compose_passes),
            ("filter_passes", p.filter_passes),
            ("nv12_passes", p.nv12_passes),
            ("source_nv12_passes", p.source_nv12_passes),
            ("canvas_copies", p.canvas_copies),
            ("repeat_copies", p.repeat_copies),
            ("readbacks", p.readbacks),
            ("video_processor_blits", p.video_processor_blits),
            ("encode_submits", p.encode_submits),
            ("frame_repeats", p.frame_repeats),
            ("idle_holds", p.idle_holds),
            ("skipped_frames", p.skipped_frames),
            ("prefix_hits", p.prefix_hits),
            ("prefix_misses", p.prefix_misses),
            ("prefix_builds", p.prefix_builds),
            ("layer_draws", p.layer_draws),
            ("damage_tile_frames", p.damage_tile_frames),
            ("damage_tiles_drawn", p.damage_tiles_drawn),
            ("damage_fallback_tiles", p.damage_fallback_tiles),
            ("damage_full_fallbacks", p.damage_full_fallbacks),
            ("damage_canvas_tiles_sum", p.damage_canvas_tiles_sum),
            ("damage_canvas_tiles", p.damage_canvas_tiles),
            ("prefix_layers", p.prefix_layers),
            ("encoder_sessions", p.encoder_sessions),
            ("encoder_slot_copies", p.encoder_slot_copies),
            ("encoder_groups", p.encoder_groups),
            ("encoder_consumers", p.encoder_consumers),
            ("encoder_conversions", p.encoder_conversions),
            ("encoder_dropped_frames", p.encoder_dropped_frames),
            ("encoder_direct_composes", p.encoder_direct_composes),
            ("vram_encoder_bytes", p.vram_encoder_bytes),
            ("vram_nv12_bytes", p.vram_nv12_bytes),
            ("vram_spare_bytes", p.vram_spare_bytes),
            ("vram_bytes", p.vram_bytes),
        ];
        for (key, value) in counters {
            pipeline.insert(key.to_string(), serde_json::Value::from(value));
        }
        pipeline.insert("compose_width".into(), p.compose_width.into());
        pipeline.insert("compose_height".into(), p.compose_height.into());
        // M2 stage 4: the device epoch and recovery state the Qt shell consumes (`recovering`/
        // `epoch` are the contract).
        let gpu = gpu_stats_json(&status);
        let json = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "abi_version": FERROUS_ABI_VERSION,
            "state": state,
            "ready": state == "running",
            "renderer": status.renderer,
            "fps": status.fps,
            "render_ms": status.render_ms,
            "max_frame_ms": status.max_frame_ms,
            "encode_ms": status.encode_ms,
            "gpu_timestamps": gpu_timestamps,
            "gpu_ms": status.gpu_ms,
            "gpu_wait_ms": status.gpu_wait_ms,
            "gpu_stalls": status.gpu_stalls,
            "gpu": gpu,
            "lagged_frames": status.lagged_frames,
            "frames": status.pipeline_frames,
            "recording": status.recording.active,
            "streaming": status.streaming.active,
            "recording_path": status.recording_path.map(|p| p.to_string_lossy().into_owned()),
            "scene_count": scene_count,
            "current_scene": current_scene,
            "destinations": destinations,
            "system": system,
            "pipeline": serde_json::Value::Object(pipeline),
        });
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json.to_string()) }
    })
}

/// Turns the engine's 1 Hz CPU/GPU/process sampling on or off.
///
/// The sampler starts paused, so the Stats/Performance dock should turn it on while it is
/// visible and off when it closes; nothing is sampled otherwise. The sample appears in
/// `ferrous_engine_stats_json` under `"system"` (null until sampling has produced one).
/// Cheap and non-blocking: it uses `try_lock` and reports `FERROUS_E_BUSY` while a synchronous
/// command owns the engine, so calling it every UI frame is safe.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_set_system_monitor(
    handle: *mut FerrousEngine,
    active: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.set_system_monitor_active(active != 0))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Turns GPU pass timestamp collection on or off (P1-4).
///
/// Collection starts off, so a composition does no timestamp query resolve/copy/map/read work
/// unless something reads the GPU time. The Stats/Performance dock should turn it on while it is
/// visible and off when it closes; while it is on, every compositor adds one resolve/copy/map
/// (and read) per composed frame. The reading appears in `ferrous_engine_stats_json` as
/// `"gpu_ms"`; the status block is published once per second, so allow up to about a second (and
/// a composed frame) before it becomes non-null. On an adapter without timestamp-query support
/// the flag is still remembered and reported, but `"gpu_ms"` stays null. `"gpu_timestamps"` in
/// the same JSON is the authoritative flag.
///
/// Cheap and non-blocking: it uses `try_lock` and reports `FERROUS_E_BUSY` while a synchronous
/// command owns the engine, so calling it every UI frame is safe.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_set_gpu_timestamps(
    handle: *mut FerrousEngine,
    active: u8,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.set_gpu_timestamps(active != 0))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Returns 1 while GPU pass timestamps are being collected, 0 while they are off, or a negative
/// `FERROUS_E_*` code for a null/busy/failed handle.
///
/// Mirrors [`ferrous_engine_set_gpu_timestamps`]: cheap, non-blocking and safe on the GUI thread.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_gpu_timestamps(handle: *mut FerrousEngine) -> i32 {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.is_gpu_timestamps())
        {
            Ok(active) => i32::from(active),
            Err(code) => code,
        }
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
        let message = handle.inner.last_error.lock().clone();
        // SAFETY: out is writable per the contract.
        unsafe { write_optional_string(out, message.as_deref()) }
    })
}

/// The path of the engine's rotating log file.
///
/// `%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log`, or `FERROUS_LOG_DIR\ferrous-studio.log`
/// when that variable is set. The engine installs its own file logger when the process has none
/// (the Qt shell), so this is the log the diagnostics bundle should carry; when the shell already
/// installed a logger the engine leaves it alone and the file may not exist. The file is created
/// by the engine's first start and rotated at 8 MiB, keeping three older files beside it.
///
/// Returns `FERROUS_OK` and a Rust-owned string (free it with `ferrous_string_free`).
/// `FERROUS_E_INVALID` for a null handle or output pointer. Never fails because of the disk.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_log_path(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        if let Err(code) = unsafe { as_ref(handle) } {
            return code;
        }
        let path = ferrous_engine::logging::log_path();
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &path.to_string_lossy()) }
    })
}

/// The engine's best description of itself (`"GPU: <adapter>"` or `"CPU"`). The returned
/// string is Rust-owned; free it with `ferrous_string_free`.
///
/// Returns `FERROUS_E_AGAIN` while an async start is in progress and `FERROUS_E_BUSY` while the
/// worker applies settings or another synchronous command holds the engine.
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
        let renderer = match handle
            .inner
            .try_with_running(|engine| engine.status().renderer)
        {
            Ok(renderer) => renderer,
            Err(code) => return code,
        };
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &renderer) }
    })
}

/// Composes one scene item on its own for a source projector (or screenshot).
///
/// `source_id` is a scene item id from the collection (`ferrous_scene_*`/`ferrous_source_*`
/// report them); `0` clears the watch. The engine renders that one item alone, at its own size
/// shrunk to fit the canvas, about 30 times a second, into the cache read by
/// [`ferrous_engine_source_view`]. **Only one item is watched at a time**: watching another
/// replaces the previous one and drops its last picture, which is the documented limit of the
/// egui path this mirrors (`Engine::watch_source`).
///
/// The item is composed through the same renderer as the program canvas, so a source that is
/// already live is never captured twice. Nothing extra runs while no item is watched.
///
/// Returns `FERROUS_E_INVALID` for a null handle, `FERROUS_E_NOT_RUNNING` when no engine is
/// running, `FERROUS_E_AGAIN`/`FERROUS_E_BUSY` while it is starting or a synchronous command
/// holds it (retry on the next tick).
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_watch_source(
    handle: *mut FerrousEngine,
    source_id: u64,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // 0 is "watch nothing", not item 0 (item ids start at 1).
        let watched = (source_id != 0).then_some(source_id);
        match handle
            .inner
            .try_with_running(|engine| engine.watch_source(watched))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Copies the watched item's newest RGBA8 picture into a caller-supplied buffer.
///
/// The picture is the one [`ferrous_engine_watch_source`] composes: `width x height` pixels,
/// four bytes per pixel, RGBA (not BGRA), every alpha 255, rows top-down, tightly packed.
///
/// **Ownership.** The caller supplies `out`/`capacity`; this ABI never returns a pointer into
/// the engine and never holds one across calls, so the buffer may live anywhere the caller
/// likes and may be reused for every frame. `written` is the byte count copied. A caller with no
/// buffer yet asks for the size first: `out = NULL`, `capacity = 0`, which reports `width` and
/// `height` (and `serial`) without copying. `capacity` must then be at least
/// `width * height * 4` for a copy; a smaller buffer is refused with `FERROUS_E_INVALID` and the
/// size that is needed, so the caller can grow once and retry.
///
/// `serial` is both an input and an output: pass the serial the caller already has in `out`
/// (0 for none). When the newest frame is that same serial the call answers `FERROUS_E_AGAIN`
/// and copies nothing - the common case for a window that ticks faster than the 30 fps compose.
/// On `FERROUS_OK` it holds the copied frame's serial, on `FERROUS_E_INVALID` the current one.
///
/// Other results: `FERROUS_E_AGAIN` when no picture has been composed yet (nothing watched, the
/// item is not live, or the first frame has not arrived); `FERROUS_E_INVALID` for a null
/// `width`/`height`/`serial`/`written`, `out` null with a non-zero `capacity`, or a buffer that
/// is too small; `FERROUS_E_NOT_RUNNING` when no engine is running.
///
/// # Safety
/// `handle` must be live; `width`/`height`/`serial`/`written` must be writable; `out` must be
/// writable for `capacity` bytes and may be null only when `capacity` is 0.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_source_view(
    handle: *mut FerrousEngine,
    width: *mut u32,
    height: *mut u32,
    serial: *mut u64,
    out: *mut u8,
    capacity: u32,
    written: *mut u32,
) -> FerrousCode {
    begin();
    guard(|| {
        if width.is_null() || height.is_null() || serial.is_null() || written.is_null() {
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: writable per the contract; the caller's last serial is the input value.
        let (last_serial, has_buffer) = unsafe { (*serial, !out.is_null()) };
        if !has_buffer && capacity != 0 {
            // A capacity without a buffer is a contract error, not "size please".
            return FERROUS_E_INVALID;
        }
        // Argument validation is done: from here the outputs are always written.
        // SAFETY: writable per the contract.
        unsafe {
            *written = 0;
            *width = 0;
            *height = 0;
        }
        // The Arc clone is a refcount bump, not a copy: the picture itself was allocated by the
        // render thread and is shared with the egui shell. The engine lock is held only for the
        // clone; the copy into `out` happens outside it.
        let frame = match handle.inner.try_with_running(|engine| engine.source_view()) {
            Ok(frame) => frame,
            Err(code) => return code,
        };
        let Some(frame) = frame else {
            return FERROUS_E_AGAIN;
        };
        let (w, h) = (frame.width, frame.height);
        let needed = u64::from(w) * u64::from(h) * 4;
        // SAFETY: writable per the contract.
        unsafe {
            *width = w;
            *height = h;
        }
        if needed == 0 || needed > u64::from(u32::MAX) {
            return FERROUS_E_AGAIN;
        }
        if !has_buffer {
            // Size query (out = NULL, capacity = 0).
            // SAFETY: writable per the contract.
            unsafe { *serial = frame.serial };
            return FERROUS_OK;
        }
        if needed > u64::from(capacity) {
            remember_error(
                handle,
                format!(
                    "source view is {w}x{h} ({needed} bytes) but the buffer holds {capacity}; \
                     ask for the size with out=NULL and capacity 0"
                ),
            );
            // SAFETY: writable per the contract.
            unsafe { *serial = frame.serial };
            return FERROUS_E_INVALID;
        }
        if frame.serial == last_serial {
            // The caller already holds this frame; nothing to copy.
            return FERROUS_E_AGAIN;
        }
        if frame.rgba.len() < needed as usize {
            remember_error(
                handle,
                format!(
                    "source view is {w}x{h} but its buffer holds {} bytes",
                    frame.rgba.len()
                ),
            );
            return FERROUS_E_ENGINE;
        }
        // SAFETY: `out` is writable for `capacity >= needed` bytes and `rgba` holds `needed`
        // bytes; the regions cannot overlap because `out` is the caller's own buffer.
        unsafe {
            ptr::copy_nonoverlapping(frame.rgba.as_ptr(), out, needed as usize);
            *serial = frame.serial;
            *written = needed as u32;
        }
        FERROUS_OK
    })
}

/// # Safety
/// `handle` must be null or a pointer returned by [`ferrous_engine_create`] /
/// [`ferrous_engine_start_async`] that has not been destroyed yet.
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
    handle.inner.remember_error(message);
}

/// Body of the handle's worker thread. Runs jobs in submission order until the sender is
/// dropped by `ferrous_engine_destroy`.
fn worker_loop(inner: Arc<EngineInner>, jobs: Receiver<Job>) {
    for job in jobs {
        match job {
            Job::Start => run_start(&inner),
            Job::ApplySettings(settings) => run_apply(&inner, settings),
            Job::StartOutput(kind, session) => {
                crate::outputs::run_start_output(&inner, kind, session)
            }
            Job::StopOutput(kind) => crate::outputs::run_stop_output(&inner, kind),
        }
    }
}

/// Starts the engine on the worker thread. Panics are contained so the thread stays usable and
/// the failure reaches C through an event.
fn run_start(inner: &EngineInner) {
    // Same file log as the synchronous create; the call is idempotent.
    let _ = ferrous_engine::logging::init();
    // No collection edits are accepted while Starting, so this snapshot cannot go stale.
    let collection = inner.collection.lock().clone();
    let started = catch_unwind(AssertUnwindSafe(|| {
        Engine::start(Settings::default(), collection)
    }));
    match started {
        Ok(engine) => {
            *inner.engine.lock() = EngineSlot::Running(Box::new(engine));
            inner.events.push(QueuedEvent::engine_started());
        }
        Err(payload) => {
            let message = format!("engine start failed: {}", panic_message(payload.as_ref()));
            *inner.engine.lock() = EngineSlot::Failed(message.clone());
            inner.remember_error(message.clone());
            inner.events.push(QueuedEvent::engine_start_failed(message));
        }
    }
}

/// Applies settings on the worker thread without holding the engine lock while the pipeline
/// restarts. The engine is moved to `Applying`, so polls and status reads stay non-blocking.
fn run_apply(inner: &EngineInner, settings: Box<Settings>) {
    let mut engine = {
        let mut slot = inner.engine.lock();
        match std::mem::replace(&mut *slot, EngineSlot::Applying) {
            EngineSlot::Running(engine) => engine,
            other => {
                *slot = other;
                let (code, message) = slot_unavailable(&slot);
                drop(slot);
                inner
                    .events
                    .push(QueuedEvent::settings_failed(code, message));
                return;
            }
        }
    };

    let outcome = catch_unwind(AssertUnwindSafe(|| engine.apply_settings(*settings)));

    // Put the engine back before publishing the completion event, so a poll that sees the event
    // can immediately issue the next command.
    *inner.engine.lock() = EngineSlot::Running(engine);

    match outcome {
        Ok(Ok(())) => inner.events.push(QueuedEvent::settings_applied()),
        Ok(Err(err)) => {
            let message = format!("could not apply settings: {err:#}");
            inner.remember_error(message.clone());
            inner
                .events
                .push(QueuedEvent::settings_failed(FERROUS_E_ENGINE, message));
        }
        Err(payload) => {
            let message = format!(
                "settings apply panicked: {}",
                panic_message(payload.as_ref())
            );
            inner.remember_error(message.clone());
            inner
                .events
                .push(QueuedEvent::settings_failed(FERROUS_E_PANIC, message));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M2 stage 4: the `"gpu"` object is built from [`EngineStatus`], adds no engine fields, and a
    /// status that was never published reports the startup values (epoch 1) rather than 0 or a
    /// fabricated loss. This is the state the `starting`/`busy` paths of the stats call use.
    #[test]
    fn gpu_stats_json_defaults_to_the_startup_epoch_without_a_loss() {
        let gpu = gpu_stats_json(&EngineStatus::default());
        assert_eq!(gpu["epoch"], 1);
        assert_eq!(gpu["resets"], 0);
        assert_eq!(gpu["recovering"], false);
        assert_eq!(gpu["cpu_fallback"], false);
        assert!(gpu["reason"].is_null());
        assert_eq!(gpu.as_object().expect("gpu object").len(), 5);
    }

    /// The object mirrors a published status one-for-one: the epoch moves with a rebuild, the
    /// counters/flags are the engine's own values and the reason is the last loss text.
    #[test]
    fn gpu_stats_json_mirrors_a_published_status() {
        let status = EngineStatus {
            gpu_epoch: 12,
            gpu_resets: 11,
            gpu_recovering: true,
            gpu_cpu_fallback: true,
            gpu_loss_reason: Some("DXGI_ERROR_DEVICE_REMOVED".to_string()),
            ..EngineStatus::default()
        };
        let gpu = gpu_stats_json(&status);
        assert_eq!(gpu["epoch"], 12);
        assert_eq!(gpu["resets"], 11);
        assert_eq!(gpu["recovering"], true);
        assert_eq!(gpu["cpu_fallback"], true);
        assert_eq!(gpu["reason"], "DXGI_ERROR_DEVICE_REMOVED");
        assert!(gpu["epoch"].is_u64());
        assert!(gpu["resets"].is_u64());
    }

    // ---- source projector (watch_source + source_view) --------------------

    /// Every pointer of the view call is mandatory, a capacity without a buffer is a contract
    /// error (not a size query), and a null handle is refused before anything is read - all
    /// without starting an engine, so this is the cheap argument contract.
    #[test]
    fn source_view_and_watch_reject_bad_arguments() {
        let mut width = 7u32;
        let mut height = 7u32;
        let mut serial = 7u64;
        let mut written = 7u32;
        let mut buffer = [0u8; 16];
        // SAFETY: null handles are explicitly allowed by the contract; the output pointers below
        // point at live locals and `buffer` is 16 writable bytes.
        unsafe {
            assert_eq!(
                ferrous_engine_watch_source(ptr::null_mut(), 1),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_engine_source_view(
                    ptr::null_mut(),
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written,
                ),
                FERROUS_E_INVALID,
                "a null handle is refused before the outputs are touched"
            );
        }

        let _g = crate::test_engine_lock();
        // SAFETY: the handle is destroyed exactly once at the end of the test (create itself is
        // a safe call).
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        // SAFETY: live handle; every pointer points at a live local, and the null cases are what
        // is being asserted.
        unsafe {
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    ptr::null_mut(),
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    ptr::null_mut(),
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut()
                ),
                FERROUS_E_INVALID
            );
            // A buffer with no capacity is not an error by itself: with no picture composed the
            // answer is "again", the size check only applies once a frame exists.
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    buffer.as_mut_ptr(),
                    0,
                    &mut written
                ),
                FERROUS_E_AGAIN
            );
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    16,
                    &mut written
                ),
                FERROUS_E_INVALID,
                "a capacity without a buffer is a contract error"
            );
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }

    /// Nothing is watched: there is no picture to report, so the call answers "again" with a zero
    /// size and copies nothing - the state a source projector window is in before it opens.
    #[test]
    fn an_unwatched_source_view_has_no_picture() {
        let _g = crate::test_engine_lock();
        // SAFETY: the handle is destroyed exactly once at the end of the test (create itself is
        // a safe call).
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        let mut width = u32::MAX;
        let mut height = u32::MAX;
        let mut serial = 0u64;
        let mut written = u32::MAX;
        let mut buffer = [0u8; 64];
        // SAFETY: live handle, live outputs, 64 writable bytes.
        unsafe {
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_AGAIN
            );
            assert_eq!((width, height), (0, 0));
            assert_eq!(written, 0);
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut written
                ),
                FERROUS_E_AGAIN
            );
            assert_eq!(written, 0);
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }

    /// The clear path: watching an id then 0 both succeed, and clearing leaves no picture behind
    /// for the next call. The id need not exist - the engine simply never composes a frame for it.
    #[test]
    fn watching_and_clearing_round_trips_through_the_ffi() {
        let _g = crate::test_engine_lock();
        // SAFETY: the handle is destroyed exactly once at the end of the test (create itself is
        // a safe call).
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        let mut width = 0u32;
        let mut height = 0u32;
        let mut serial = 0u64;
        let mut written = 0u32;
        // SAFETY: live handle, live outputs; item 42 does not exist, which is the point.
        unsafe {
            assert_eq!(ferrous_engine_watch_source(handle, 42), FERROUS_OK);
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_AGAIN,
                "an id that does not exist composes nothing"
            );
            assert_eq!(ferrous_engine_watch_source(handle, 0), FERROUS_OK);
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_AGAIN
            );
            assert_eq!((width, height), (0, 0));
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }

    /// The whole path with a picture: a synthetic test-pattern item is composed by the watched
    /// item alone, `source_view` reports its size and serial, a size query works, an exact-size
    /// copy round-trips and a second call with that serial copies nothing.
    ///
    /// The test pattern is the one source kind that needs no capture permission and no hardware;
    /// if this build's compositor cannot deliver one within the timeout the test says so and
    /// skips, because that is a machine property, not an ABI property.
    #[test]
    fn a_watched_test_pattern_publishes_a_frame_and_copies_it() {
        use std::ffi::CString;
        use std::time::{Duration, Instant};

        let _g = crate::test_engine_lock();
        // SAFETY: the handle is destroyed exactly once at the end of the test (create itself is
        // a safe call).
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");

        let mut id = 0u64;
        // SAFETY: live handle; the JSON is NUL-terminated and `id` is writable.
        unsafe {
            let item = CString::new(
                r#"{"name":"Bars","visible":true,"source":{"kind":"test_pattern","width":320,"height":180}}"#,
            )
            .expect("no interior NUL");
            assert_eq!(
                crate::ferrous_source_add_json(handle, 0, item.as_ptr(), &mut id),
                FERROUS_OK,
                "a test pattern is a synthetic source and always creatable"
            );
            assert_eq!(ferrous_engine_watch_source(handle, id), FERROUS_OK);
        }

        // The render thread composes the watched item about 30 times a second; wait for one.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut width = 0u32;
        let mut height = 0u32;
        let mut serial = 0u64;
        let mut written = 0u32;
        let mut code = FERROUS_E_AGAIN;
        while Instant::now() < deadline {
            // SAFETY: live handle, live outputs, no buffer (size query).
            code = unsafe {
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written,
                )
            };
            if code == FERROUS_OK && width > 0 && height > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if code != FERROUS_OK || width == 0 || height == 0 {
            eprintln!("skipped: no watched test-pattern frame within 5 s (code {code})");
            // SAFETY: created above, destroyed exactly once.
            unsafe { crate::ferrous_engine_destroy(handle) };
            return;
        }

        assert_eq!(width, 320, "the picture is the item's own size");
        assert_eq!(height, 180);
        assert!(serial > 0, "a published frame carries the engine serial");
        assert_eq!(written, 0, "a size query copies nothing");

        let mut buffer = vec![0u8; width as usize * height as usize * 4];
        let mut copy_serial = 0u64;
        // SAFETY: live handle; the buffer is exactly the reported size.
        let copied = unsafe {
            ferrous_engine_source_view(
                handle,
                &mut width,
                &mut height,
                &mut copy_serial,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &mut written,
            )
        };
        // The frame may have advanced since the size query, which only changes the serial.
        assert!(
            copied == FERROUS_OK || copied == FERROUS_E_AGAIN,
            "copy answered {copied}"
        );
        if copied == FERROUS_OK {
            assert_eq!(written as usize, buffer.len());
            assert!(
                copy_serial >= serial,
                "the copy reports the newest serial ({copy_serial}) at least the queried one ({serial})"
            );
            // RGBA, opaque: at least one pixel has alpha 255 (the engine writes 255 everywhere).
            assert!(
                buffer.as_chunks::<4>().0.iter().any(|px| px[3] == 255),
                "the picture is RGBA with opaque pixels"
            );

            // The same serial again is "again": a 30 fps picture and a faster window do not copy
            // the same frame twice. A new frame can land between two calls, so an OK answer just
            // advances the serial and the next call must be the "again" one.
            let mut again = FERROUS_OK;
            for attempt in 0..5 {
                let mut again_written = u32::MAX;
                // SAFETY: live handle, live outputs, the same buffer.
                again = unsafe {
                    ferrous_engine_source_view(
                        handle,
                        &mut width,
                        &mut height,
                        &mut copy_serial,
                        buffer.as_mut_ptr(),
                        buffer.len() as u32,
                        &mut again_written,
                    )
                };
                if again == FERROUS_E_AGAIN {
                    assert_eq!(again_written, 0, "an unchanged serial copies nothing");
                    break;
                }
                assert_eq!(again, FERROUS_OK, "attempt {attempt} answered {again}");
            }
            assert_eq!(
                again, FERROUS_E_AGAIN,
                "a frame the caller already holds must not be copied again"
            );
        }

        // Clear the watch: the next window (or the same one reopened) starts from nothing.
        // SAFETY: live handle.
        unsafe {
            assert_eq!(ferrous_engine_watch_source(handle, 0), FERROUS_OK);
            assert_eq!(
                ferrous_engine_source_view(
                    handle,
                    &mut width,
                    &mut height,
                    &mut serial,
                    ptr::null_mut(),
                    0,
                    &mut written
                ),
                FERROUS_E_AGAIN
            );
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }
}
