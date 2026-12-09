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
use ferrous_engine::{
    CanvasTarget, Engine, EngineStatus, FilterPreview, FilterPreviewSide, FilterPreviewStatus,
    MultiviewFit, MultiviewGrid, MultiviewStatus, MultiviewTileRequest, MultiviewTileSource,
    SharedPreviewSupport,
};
use parking_lot::Mutex;
use serde::Deserialize;

use crate::error::{
    begin, guard, panic_message, set_last_error, FerrousCode, FERROUS_ABI_VERSION, FERROUS_E_AGAIN,
    FERROUS_E_BUSY, FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_E_NOT_RUNNING, FERROUS_E_PANIC,
    FERROUS_E_UNSUPPORTED, FERROUS_OK,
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
    // Phase 1 starts from defaults: the shell loads a profile/collection through
    // `ferrous_engine_apply_settings` / `ferrous_engine_set_collection`. Reading the active
    // profile from `%APPDATA%` is deliberately left to the shell so tests never touch user data.
    build_with(Settings::default(), SceneCollection::default())
}

/// [`build_sync`] with explicit start settings. Shared with [`create_with_settings`].
fn build_with(
    settings: Settings,
    collection: SceneCollection,
) -> Result<*mut FerrousEngine, String> {
    // The engine owns the process's rotating file log unless a shell installed its own logger
    // (the egui app's env_logger). `ferrous_engine_log_path` reports where it goes.
    let _ = ferrous_engine::logging::init();
    let engine = Engine::start(settings, collection.clone());
    let inner = Arc::new(EngineInner::with_slot(
        EngineSlot::Running(Box::new(engine)),
        collection,
    ));
    spawn_handle(inner, None)
}

/// Test support: the handle [`ferrous_engine_create`] builds, around an engine started from
/// `settings` instead of `Settings::default()`.
///
/// **Not part of the C ABI**: no `#[no_mangle]`, no `include/ferrous.h` entry. A host is meant to
/// create with defaults and then apply its profile, which is the wrong order for an ABI test that
/// is not about audio: `Engine::start` opens the desktop loopback, the microphone and the monitor
/// output before the first ABI call can turn them off, and 33 of the 39 `tests/abi.rs` tests never
/// look at a stream. Starting from settings with the two capture streams disabled is the only way
/// to skip those device opens without changing the engine (the ABI has no create-with-settings
/// call). Every subsequent call is the real C ABI, on the same engine type.
///
/// The monitor output still opens: `AudioEngine::start` keeps it open unconditionally so a
/// monitoring toggle never tears down and reopens a WASAPI stream from the mixer thread (see
/// `crates/ferrous-audio/src/lib.rs`, "Monitoring output"). That is a product decision; this
/// constructor does not - and cannot - skip it.
#[doc(hidden)]
pub fn create_with_settings(settings: Settings, collection: SceneCollection) -> *mut FerrousEngine {
    begin();
    guard_ptr(|| match build_with(settings, collection) {
        Ok(handle) => handle,
        Err(message) => {
            set_last_error(message);
            ptr::null_mut()
        }
    })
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

/// Copies what this machine can do to `*out` as UTF-8 JSON (`ferrous.hardware/1`):
/// `{"schema":"ferrous.hardware/1","nvenc":true,"vendor":"NVIDIA","adapter":"GPU: NVIDIA GeForce
/// RTX 4070 Ti SUPER (Dx12)","encoder":"h264_nvenc","encoder_preset":"p5"}`.
///
/// The shell asks once, for the first-run sheet and for a new profile's defaults. Cheap: the engine
/// caches the NVENC probe for the process (loading the driver's DLL and querying its API version —
/// no device, no encode session), and the adapter is the renderer's own name.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_hardware_json(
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
        let facts = match handle
            .inner
            .try_with_running(|engine| engine.hardware_facts())
        {
            Ok(facts) => facts,
            Err(code) => return code,
        };
        let (encoder, preset) = ferrous_core::Settings::encoder_for(facts.nvenc);
        let json = serde_json::json!({
            "schema": "ferrous.hardware/1",
            "nvenc": facts.nvenc,
            "vendor": facts.vendor.label(),
            "adapter": facts.adapter,
            "encoder": encoder,
            "encoder_preset": preset,
        })
        .to_string();
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json) }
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

/// Duplicates scene `from` as an independent scene and makes the copy the program scene.
///
/// The copy is inserted directly after the original; the original, its index and every other
/// scene are untouched. Item state is deep-copied with fresh ids: transforms, crop, filters,
/// visibility, lock/keep-running, the per-source audio block, colour, show/hide transitions and
/// group membership (remapped to the copy's ids). Vertical-canvas placements are remapped the
/// same way. Live captures (display/window/game/camera/browser/Link/plugin sources) become
/// `Clone` items of the originals, exactly as [`ferrous_core::SceneCollection::duplicate_scene`]
/// does, so nothing is captured or opened twice; those clones start muted so the same audio is
/// not mixed twice. Images, colours, text and other cheap sources are copied outright.
///
/// `name` is the new scene's name, or null/empty for the default `"<name> copy"` rule
/// (`"<name> copy 2"`, `"<name> copy 3"`, … when taken). An explicit name that another scene
/// already uses is refused (`FERROUS_E_INVALID`): scene names are unique because nested scenes
/// are referenced by name. An out-of-range `from` is refused the same way; a rejected call
/// changes nothing.
///
/// `out` receives a UTF-8 JSON summary `{"index":N,"name":"..."}` on success (free it with
/// `ferrous_string_free`) and is left null on failure; it may be null when the caller only wants
/// the mutation. The new scene is the program scene when the call returns `FERROUS_OK`.
///
/// Like the other scene mutations this is cheap and synchronous (the FFI and the engine both hold
/// the new collection when it returns): `FERROUS_E_AGAIN` while an async start is in flight,
/// `FERROUS_E_BUSY` while a synchronous command owns the engine, `FERROUS_E_NOT_RUNNING` after a
/// failed start.
///
/// # Safety
/// `handle` must be live; `name` must be null or NUL-terminated UTF-8; `out` must be null or
/// writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_scene_duplicate_json(
    handle: *mut FerrousEngine,
    from: u32,
    name: *const c_char,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out = ptr::null_mut() };
        }
        // SAFETY: the caller guarantees the pointer contracts.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let requested = if name.is_null() {
            None
        } else {
            // SAFETY: see above.
            match unsafe { input_str(name) } {
                Ok(text) => (!text.is_empty()).then(|| text.to_owned()),
                Err(code) => return code,
            }
        };
        let from = from as usize;
        let result = handle.inner.mutate_collection(|collection| {
            let at = collection
                .duplicate_scene_as(from, requested.as_deref())
                .map_err(|message| {
                    remember_error(handle, message);
                    FERROUS_E_INVALID
                })?;
            collection.current = at;
            Ok((at, collection.scenes[at].name.clone()))
        });
        match result {
            Ok((index, name)) => {
                if out.is_null() {
                    FERROUS_OK
                } else {
                    let json = serde_json::json!({ "index": index, "name": name }).to_string();
                    // SAFETY: `out` is writable per the contract.
                    unsafe { write_string(out, &json) }
                }
            }
            Err(code) => code,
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

// ---------------------------------------------------------------------------------------------
// FILTERS-AB: the filters pane's before/after preview on the `preview` target
// ---------------------------------------------------------------------------------------------

/// The request document [`ferrous_engine_filter_preview_set`] accepts.
///
/// `videoFilters` is the *staged* chain in exactly the schema `ferrous_source_update_json` takes
/// under `video_filters` — an array of `{"kind":…, "enabled":…, <that kind's settings>}` entries
/// (`ferrous_core::filters::VideoFilters`). Either spelling of the key is accepted; there is no
/// second chain format.
///
/// Every key is optional, like `ItemPatch`: a document without `itemId` (or with `itemId: 0`) is
/// the clear, a document without `side` is the original picture (side 0, the engine's own
/// default) and a document without `videoFilters` is an empty staged chain.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct FilterPreviewRequest {
    item_id: u64,
    /// The ABI's side selector: `0` = the original picture, `1` = the staged chain. `None` (key
    /// absent) is `0`. Anything else is refused rather than guessed.
    side: Option<u32>,
    serial: u64,
    #[serde(alias = "video_filters")]
    video_filters: Option<ferrous_core::filters::VideoFilters>,
}

impl FilterPreviewRequest {
    /// The engine's side, or why the number is not one of the two pictures. `None` is the clear (no
    /// side is needed, and a bad side on a clear is still refused: the document is malformed).
    fn side(&self) -> Result<FilterPreviewSide, String> {
        match self.side.unwrap_or(0) {
            0 => Ok(FilterPreviewSide::Original),
            1 => Ok(FilterPreviewSide::Filtered),
            other => Err(format!(
                "filter preview side must be 0 (original) or 1 (filtered), got {other}"
            )),
        }
    }

    /// The engine request. The caller has checked that `item_id` names a scene item and that the
    /// renderer can host a ring.
    fn request(self, side: FilterPreviewSide) -> FilterPreview {
        FilterPreview {
            item_id: self.item_id,
            chain: self.video_filters.unwrap_or_default(),
            side,
            serial: self.serial,
        }
    }
}

/// Parses a request document. `Ok(None)` is the clear: the JSON literal `null` (a document that
/// says "no request") deserialises to `None`, like `{"itemId":0}`.
fn parse_filter_preview(text: &str) -> Result<Option<FilterPreviewRequest>, String> {
    serde_json::from_str::<Option<FilterPreviewRequest>>(text)
        .map_err(|err| format!("invalid filter preview request: {err}"))
}

/// Why this renderer cannot show a filtered preview, if it cannot — the same rule
/// [`crate::preview::ferrous_preview_shared_enable_target`] applies before it creates a ring. A
/// renderer that has not answered yet is "not ready", which is a refusal too: enabling the ring
/// fails the same way, so a request set now could never be composed.
fn filter_preview_unsupported(support: &SharedPreviewSupport) -> Option<String> {
    (!support.supported).then(|| {
        format!(
            "the shared preview is unavailable: {}",
            support
                .reason
                .clone()
                .unwrap_or_else(|| "the renderer is not ready".to_string())
        )
    })
}

/// Asks the preview target to show one scene item alone — the filters pane's A/B picture — until
/// cleared.
///
/// `json` is a request document:
///
/// ```json
/// {"itemId":12,"side":1,"serial":7,
///  "videoFilters":[{"kind":"color_correction","enabled":true,"gamma":0.1,"contrast":0.0,
///                   "brightness":0.05,"saturation":0.2,"hue_shift":0.0,"opacity":1.0}]}
/// ```
///
/// - `itemId` is a scene item id from the collection (`ferrous_scene_*`/`ferrous_source_*` report
///   them); it must name an item, or the call is `FERROUS_E_INVALID`. The item does not have to be
///   visible or on air: its source is kept running while the request is live.
/// - `side` is `0` for the original picture and `1` for the staged chain; absent means `0`.
/// - `videoFilters` is the *staged* chain — what the user is editing, not the applied document —
///   in the same schema `ferrous_source_update_json` takes under `video_filters`. Both spellings
///   are accepted.
/// - `serial` is the caller's edit counter. The engine keys its preview memo on it, so an accepted
///   edit that leaves the filter plan equal (a `.cube` rewritten in place) still redraws. Bump it
///   for every accepted edit, never for a refused one.
/// - `{"itemId":0}`, `null` or a null pointer clears the request (the preview target goes back to
///   studio mode, or to nothing).
///
/// This only stores the request; the render thread composes it on the shared `preview` ring, which
/// the shell must enable first with [`crate::ferrous_preview_shared_enable_target`] (`"preview"`,
/// `consumers = 1`, `max_fps = 30`) and hold with
/// [`crate::ferrous_preview_shared_acquire_target`]. Poll
/// [`ferrous_engine_filter_preview_status`] for the picture's serial and its stale reason.
///
/// A new item or side is applied at once; a new chain for the same item and side at most once per
/// 100 ms (the last edit wins), so the status serial can trail the caller's by up to one interval.
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle, malformed JSON, a side other than
/// 0/1, an item id that is not in the collection, or a filter entry the schema rejects;
/// `FERROUS_E_UNSUPPORTED` when this renderer cannot share a preview ring at all (the message says
/// why — Direct3D 12 is required); `FERROUS_E_NOT_RUNNING` when the engine is not running;
/// `FERROUS_E_AGAIN`/`FERROUS_E_BUSY` while it is starting or a synchronous command holds it
/// (retry on the next tick).
///
/// # Safety
/// `handle` must be live; `json` must be null or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_filter_preview_set(
    handle: *mut FerrousEngine,
    json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let clear = |handle: &FerrousEngine| match handle
            .inner
            .try_with_running(|engine| engine.set_filter_preview(None))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        };
        // A null document is the clear, like the literal `null` (a shell that wants the request
        // gone can pass either).
        if json.is_null() {
            return clear(handle);
        }
        // SAFETY: `json` is non-null and NUL-terminated per the contract.
        let text = match unsafe { input_str(json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let request = match parse_filter_preview(text) {
            Ok(request) => request,
            Err(message) => {
                remember_error(handle, message);
                return FERROUS_E_INVALID;
            }
        };
        let Some(request) = request else {
            return clear(handle);
        };
        let side = match request.side() {
            Ok(side) => side,
            Err(message) => {
                remember_error(handle, message);
                return FERROUS_E_INVALID;
            }
        };
        if request.item_id == 0 {
            return clear(handle);
        }
        // The id is checked against the FFI's authoritative collection, like every other
        // id-taking call: a typo is refused now instead of producing a picture that never comes.
        let known = handle.inner.with_collection(|collection| {
            collection
                .scenes
                .iter()
                .any(|scene| scene.items.iter().any(|item| item.id == request.item_id))
        });
        if !known {
            remember_error(
                handle,
                format!("source id {} was not found", request.item_id),
            );
            return FERROUS_E_INVALID;
        }
        // A renderer that cannot host a preview ring can never show this picture.
        let support = match handle
            .inner
            .try_with_running(|engine| engine.shared_preview_support())
        {
            Ok(support) => support,
            Err(code) => return code,
        };
        if let Some(message) = filter_preview_unsupported(&support) {
            remember_error(handle, message);
            return FERROUS_E_UNSUPPORTED;
        }
        let request = request.request(side);
        match handle
            .inner
            .try_with_running(|engine| engine.set_filter_preview(Some(request)))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// What the render loop last did with the request set by
/// [`ferrous_engine_filter_preview_set`], as UTF-8 JSON:
///
/// ```json
/// {"itemId":12,"side":1,"serial":7,"active":true,"stale":false,"reason":null,
///  "state":"running",
///  "target":{"enabled":true,"supported":true,"supportReason":null,
///            "generation":4,"serial":91,"consumers":1,"width":1920,"height":1080}}
/// ```
///
/// - `itemId`/`side`/`serial` describe the picture that was **composed**, not the newest request:
///   `serial` is the edit serial the picture was drawn for. Compare it with the caller's serial —
///   a same-item chain edit is coalesced to one update per 100 ms, so a newer edit can be one
///   interval behind. `itemId: 0` means no picture has been composed for a request yet (or the
///   request was cleared; clearing resets this document to zeros).
/// - `active` is true while the preview target is composing this request.
/// - `stale` is true when the picture is not the requested chain's result, and `reason` says why:
///   a plugin filter (CPU only), a LUT that did not load, a background-removal model without a
///   mask yet, no frame from the source yet, **the studio preview owning the target** ("the studio
///   preview is showing the staging scene"), no ring, a coalesced edit not composed yet, or the
///   engine not running. Show the reason; never present a stale picture as the chain's result.
/// - `state` is this poll's engine lifecycle (`running`/`starting`/`applying`/`failed`/`busy`).
/// - `target` is the ring: `enabled` (a `preview` ring is requested), `supported`/`supportReason`
///   (whether this renderer can share one, and the engine's own words when it cannot),
///   `generation`/`serial`/`consumers`/`width`/`height` of the newest publication (`null` until
///   the first frame). `target.serial` is the ring's publication counter — not the edit serial; on
///   a generation change (resize, re-enable, device loss) open the new texture and clear to the
///   empty state.
///
/// Polling is cheap and never blocks: a `try_lock` miss reports `"state":"busy"` with
/// `active:false` instead of waiting, and nothing is recorded as an error. The returned string is
/// owned by Rust; free it with [`crate::ferrous_string_free`] exactly once.
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle or `out`; `FERROUS_E_ENGINE` if the
/// document cannot be serialised (practically impossible; JSON escapes everything a C string
/// cannot hold).
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_engine_filter_preview_status(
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
        // One non-blocking look at the engine: the pane polls this at 4 Hz while it is holding a
        // ring, so it must never wait on a synchronous command or record a spurious error.
        let (state, status, support, enabled, published) = match handle.inner.engine.try_lock() {
            Some(slot) => match &*slot {
                EngineSlot::Running(engine) => (
                    "running",
                    engine.filter_preview_status(),
                    engine.shared_preview_support(),
                    engine
                        .shared_preview_config_for(CanvasTarget::Preview)
                        .is_some(),
                    engine.shared_target(CanvasTarget::Preview),
                ),
                EngineSlot::Starting => (
                    "starting",
                    FilterPreviewStatus::default(),
                    SharedPreviewSupport::default(),
                    false,
                    None,
                ),
                EngineSlot::Applying => (
                    "applying",
                    FilterPreviewStatus::default(),
                    SharedPreviewSupport::default(),
                    false,
                    None,
                ),
                EngineSlot::Failed(_) => (
                    "failed",
                    FilterPreviewStatus::default(),
                    SharedPreviewSupport::default(),
                    false,
                    None,
                ),
            },
            None => (
                "busy",
                FilterPreviewStatus::default(),
                SharedPreviewSupport::default(),
                false,
                None,
            ),
        };
        let running = state == "running";
        // A poll while the engine is unavailable is stale for the same reason a refused request
        // is: there is no picture, and the pane must say why rather than keep showing the old one.
        let mut reason = status.reason.clone();
        if !running && reason.is_none() {
            reason = Some(
                match state {
                    "starting" => "the engine is still starting",
                    "applying" => "the engine is applying settings",
                    "failed" => "the engine is not running",
                    _ => "the engine is busy with a synchronous command",
                }
                .to_string(),
            );
        }
        let target = serde_json::json!({
            "enabled": enabled,
            "supported": support.supported,
            "supportReason": support.reason,
            "generation": published.as_ref().map(|p| p.generation),
            "serial": published.as_ref().map(|p| p.serial),
            "consumers": published.as_ref().map(|p| p.consumers),
            "width": published.as_ref().map(|p| p.width),
            "height": published.as_ref().map(|p| p.height),
        });
        let json = serde_json::json!({
            "itemId": status.item_id,
            "side": match status.side {
                FilterPreviewSide::Original => 0,
                FilterPreviewSide::Filtered => 1,
            },
            "serial": status.serial,
            "active": running && status.active,
            "stale": !running || status.stale,
            "reason": reason,
            "state": state,
            "target": target,
        });
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json.to_string()) }
    })
}

// ---------------------------------------------------------------------------------------------
// Multiview grid (tier (b) of docs/wip/perf/MULTIVIEW-DESIGN.md §10): per-tile composes
// ---------------------------------------------------------------------------------------------

/// The largest grid a request may describe (`ferrous_multiview::config::MAX_TILES`, repeated
/// numerically so this crate does not link the multiview rlib).
const MULTIVIEW_MAX_TILES: u32 = 36;
/// The largest columns or rows (`ferrous_multiview::config::MAX_GRID`).
const MULTIVIEW_MAX_GRID: u32 = 6;
/// The smallest and largest tile picture width the render path composes
/// (`ferrous_multiview::sheet::{MIN_TILE_W, MAX_TILE_W}`).
const MULTIVIEW_MIN_TILE_W: u32 = 16;
const MULTIVIEW_MAX_TILE_W: u32 = 4096;

/// One tile of the grid request [`ferrous_multiview_grid_enable`] accepts.
///
/// A tile names **either** a scene (`scene`, the scene's first drawable item is its picture — tier
/// (b)'s shape) **or** one item (`itemId`). Both is an error, neither is an error.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MultiviewTileDoc {
    /// Row-major cell index (`index % columns` picks the column). Cells are laid out the same way
    /// the shell's geometry lays them out, so the tile the UI labels "cell 4" samples cell 4.
    index: u32,
    scene: Option<String>,
    #[serde(alias = "item_id")]
    item_id: Option<u64>,
    /// `"contain"` (default), `"cover"` or `"stretch"`: how the source is fitted to its cell.
    fit: Option<String>,
    /// The caller's per-tile serial. Bump it when the tile's picture must be redrawn even though
    /// its layers compare equal (the same rule as the filters pane's A/B chain serial).
    serial: u64,
}

/// The request document [`ferrous_multiview_grid_enable`] accepts:
///
/// ```json
/// {"tileWidth":480,"tileHeight":0,"columns":3,"rows":3,"maxFps":30,"consumers":1,
///  "tiles":[{"index":0,"scene":"Scene 1","fit":"contain","serial":7},
///           {"index":1,"itemId":4200000001,"serial":7}]}
/// ```
///
/// Every key is optional: `tileWidth` defaults to 320, `tileHeight` to `0` (derived from the canvas
/// aspect, so a tile is a scaled copy of the canvas rather than a crop), `maxFps` to 30,
/// `consumers` to 1, and a document without `tiles` is an empty grid (nothing is composed, which is
/// the same as no request).
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MultiviewGridRequest {
    #[serde(alias = "tile_width")]
    tile_width: u32,
    #[serde(alias = "tile_height")]
    tile_height: u32,
    columns: u32,
    rows: u32,
    #[serde(alias = "max_fps")]
    max_fps: u32,
    consumers: u32,
    tiles: Vec<MultiviewTileDoc>,
}

/// Builds the engine request from a document, or says what is wrong with it.
///
/// Everything is checked against the collection here, like every other id-taking call in this ABI:
/// a typo'd scene name or item id is refused now instead of producing a tile picture that never
/// comes. The message is what `ferrous_engine_last_error` carries.
fn build_multiview_grid(
    mut request: MultiviewGridRequest,
    collection: &SceneCollection,
) -> Result<MultiviewGrid, String> {
    if request.columns == 0 || request.rows == 0 {
        return Err(format!(
            "the grid needs columns and rows (got {}x{})",
            request.columns, request.rows
        ));
    }
    if request.columns > MULTIVIEW_MAX_GRID || request.rows > MULTIVIEW_MAX_GRID {
        return Err(format!(
            "the grid is at most {MULTIVIEW_MAX_GRID}x{MULTIVIEW_MAX_GRID}, got {}x{}",
            request.columns, request.rows
        ));
    }
    let cells = request.columns.saturating_mul(request.rows);
    if cells > MULTIVIEW_MAX_TILES {
        return Err(format!("a grid holds at most {MULTIVIEW_MAX_TILES} tiles"));
    }
    if request.tile_width == 0 {
        request.tile_width = 320;
    }
    if !(MULTIVIEW_MIN_TILE_W..=MULTIVIEW_MAX_TILE_W).contains(&request.tile_width) {
        return Err(format!(
            "tileWidth is {MULTIVIEW_MIN_TILE_W} to {MULTIVIEW_MAX_TILE_W}, got {}",
            request.tile_width
        ));
    }
    if request.tile_height != 0 && !(2..=MULTIVIEW_MAX_TILE_W).contains(&request.tile_height) {
        return Err(format!(
            "tileHeight is 0 (derive it) or 2 to {MULTIVIEW_MAX_TILE_W}, got {}",
            request.tile_height
        ));
    }
    if request.max_fps > 240 {
        return Err(format!("maxFps is 0 (30) to 240, got {}", request.max_fps));
    }
    if request.consumers > 4 {
        return Err(format!(
            "consumers is 0 (1) to 4, got {}",
            request.consumers
        ));
    }
    if request.tiles.len() > cells as usize {
        return Err(format!(
            "{} tiles do not fit a {}x{} grid",
            request.tiles.len(),
            request.columns,
            request.rows
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(request.tiles.len());
    let mut tiles = Vec::with_capacity(request.tiles.len());
    for tile in &request.tiles {
        if tile.index >= cells {
            return Err(format!(
                "tile index {} is outside a {}x{} grid",
                tile.index, request.columns, request.rows
            ));
        }
        if !seen.insert(tile.index) {
            return Err(format!("tile index {} appears twice", tile.index));
        }
        let source = match (&tile.scene, tile.item_id) {
            (Some(name), None) => {
                if name.trim().is_empty() {
                    return Err(format!("tile {} has an empty scene name", tile.index));
                }
                if !collection.scenes.iter().any(|scene| scene.name == *name) {
                    return Err(format!("scene \"{name}\" was not found"));
                }
                MultiviewTileSource::Scene(name.clone())
            }
            (None, Some(id)) => {
                if id == 0 {
                    return Err(format!("tile {} names item 0", tile.index));
                }
                if !collection
                    .scenes
                    .iter()
                    .any(|scene| scene.items.iter().any(|item| item.id == id))
                {
                    return Err(format!("source id {id} was not found"));
                }
                MultiviewTileSource::Item(id)
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "tile {} names both a scene and an itemId; use one",
                    tile.index
                ))
            }
            (None, None) => {
                return Err(format!(
                    "tile {} needs a scene name or an itemId",
                    tile.index
                ))
            }
        };
        let fit = match tile.fit.as_deref().unwrap_or("contain") {
            "contain" => MultiviewFit::Contain,
            "cover" => MultiviewFit::Cover,
            "stretch" => MultiviewFit::Stretch,
            other => {
                return Err(format!(
                    "tile {} has fit \"{other}\": use contain, cover or stretch",
                    tile.index
                ))
            }
        };
        tiles.push(MultiviewTileRequest {
            index: tile.index,
            source,
            fit,
            serial: tile.serial,
        });
    }
    Ok(MultiviewGrid {
        tile_width: request.tile_width,
        tile_height: request.tile_height,
        columns: request.columns,
        rows: request.rows,
        max_fps: if request.max_fps == 0 {
            30
        } else {
            request.max_fps
        },
        consumers: request.consumers.clamp(1, 4),
        tiles,
    })
}

/// Parses a grid document; the JSON literal `null` is the clear (see
/// [`ferrous_multiview_grid_disable`]).
fn parse_multiview_grid(text: &str) -> Result<Option<MultiviewGridRequest>, String> {
    serde_json::from_str::<Option<MultiviewGridRequest>>(text)
        .map_err(|err| format!("invalid multiview grid request: {err}"))
}

/// Whether this renderer can host the grid's sheet ring, with the engine's own reason when it
/// cannot. The sheet is a shared D3D12 ring like the preview targets, so the rule is the same one
/// [`crate::ferrous_preview_shared_enable_target`] applies.
fn multiview_unsupported(support: &SharedPreviewSupport) -> Option<String> {
    (!support.supported).then(|| {
        format!(
            "the multiview tile sheet is unavailable: {}",
            support
                .reason
                .clone()
                .unwrap_or_else(|| "the renderer is not ready".to_string())
        )
    })
}

/// Asks the engine for the multiview grid: one picture per tile, composed alone at tile size into
/// one sheet ring. This is **tier (b)** of `docs/wip/perf/MULTIVIEW-DESIGN.md` §10.
///
/// `json` is a request document (see the struct docs above):
///
/// ```json
/// {"tileWidth":480,"tileHeight":0,"columns":3,"rows":3,"maxFps":30,"consumers":1,
///  "tiles":[{"index":0,"scene":"Scene 1","fit":"contain","serial":7}]}
/// ```
///
/// - `tileWidth` is the picture composed per tile. The design's rule is at most
///   `canvas_width / 4` (the reduction the compositor's area-average kernel covers).
/// - `tileHeight` `0` derives it from the canvas aspect (rounded to even).
/// - `columns`/`rows` are the sheet's cell grid, `1..=6`; a tile's cell is
///   `(index % columns, index / columns)`. The shell must sample the same cell.
/// - each tile names a `scene` (its first drawable item) or an `itemId`, and a `fit`.
/// - `maxFps` is the compose rate (0 = 30). The sheet composes only while a consumer holds it.
/// - `consumers` is the ring's fence count (`0`/`1`..`4`); the dock's grid item takes one.
///
/// The sheet is **not** a canvas target: it is allocated at `columns * tileWidth` by
/// `rows * tileHeight`, it never joins `force_base`, and it never publishes into the program or
/// preview ring — so opening the dock cannot put the programme compose back at the base size.
///
/// The request is cheap and asynchronous: the render thread creates or retires the sheet ring on
/// its next frame. Hold the ring with [`ferrous_multiview_grid_acquire`] (one lease per painted
/// frame, released from `afterFrameEnd`), and poll [`ferrous_multiview_grid_status`].
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle, malformed JSON, a grid outside its
/// limits, a duplicate/out-of-range tile index, an unknown scene or item, an unknown `fit`, or a
/// tile that names both sources or neither; `FERROUS_E_UNSUPPORTED` when this renderer cannot share
/// a ring at all (the message says why — Direct3D 12 is required); `FERROUS_E_NOT_RUNNING` when the
/// engine is not running; `FERROUS_E_AGAIN`/`FERROUS_E_BUSY` while it is starting or a synchronous
/// command holds it (retry on the next tick). `null` (the JSON literal) or a null pointer clears
/// the request, like [`ferrous_multiview_grid_disable`].
///
/// # Safety
/// `handle` must be live; `json` must be null or NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_grid_enable(
    handle: *mut FerrousEngine,
    json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let clear = |handle: &FerrousEngine| match handle
            .inner
            .try_with_running(|engine| engine.set_multiview_grid(None))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        };
        if json.is_null() {
            return clear(handle);
        }
        // SAFETY: `json` is non-null and NUL-terminated per the contract.
        let text = match unsafe { input_str(json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let request = match parse_multiview_grid(text) {
            Ok(Some(request)) => request,
            Ok(None) => return clear(handle),
            Err(message) => {
                remember_error(handle, message);
                return FERROUS_E_INVALID;
            }
        };
        // Ids and scene names are checked against the FFI's authoritative collection, like every
        // other id-taking call.
        let grid = match handle
            .inner
            .with_collection(|collection| build_multiview_grid(request, collection))
        {
            Ok(grid) => grid,
            Err(message) => {
                remember_error(handle, message);
                return FERROUS_E_INVALID;
            }
        };
        // A renderer that cannot share a texture can never publish the sheet.
        let support = match handle
            .inner
            .try_with_running(|engine| engine.shared_preview_support())
        {
            Ok(support) => support,
            Err(code) => return code,
        };
        if let Some(message) = multiview_unsupported(&support) {
            remember_error(handle, message);
            return FERROUS_E_UNSUPPORTED;
        }
        match handle
            .inner
            .try_with_running(|engine| engine.set_multiview_grid(Some(grid)))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Withdraws the multiview grid request: the render thread retires the sheet ring and composes
/// nothing more. Idempotent — disabling a grid that was never enabled is `FERROUS_OK`, so the
/// shell's close path never has to remember whether it opened one.
///
/// A ring a consumer still holds lives until it releases: the dock's item releases its last lease
/// before it stops painting, and the engine keeps that generation alive until then.
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle; `FERROUS_E_NOT_RUNNING` when the
/// engine is not running; `FERROUS_E_BUSY` while a synchronous command holds it.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_grid_disable(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle
            .inner
            .try_with_running(|engine| engine.set_multiview_grid(None))
        {
            Ok(()) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// Acquires the newest slot of the multiview sheet ring, as UTF-8 JSON (the same fields
/// [`crate::ferrous_preview_shared_acquire_target`] fills — this is the same 3-slot shared-ring
/// protocol, one texture per tile cell instead of one canvas):
///
/// ```json
/// {"width":1440,"height":810,"format":1,"ringSize":3,"consumerIndex":0,"consumers":1,"slot":1,
///  "generation":5,"textureHandle":"0x1a2b3c4","fenceHandle":"0x1a2b3c5","adapterLuid":123456,
///  "signalValue":7,"freeValue":8,"serial":12}
/// ```
///
/// `textureHandle`/`fenceHandle` are NT handles as **hex strings**, because a 64-bit handle does
/// not survive a JSON number through a double-precision reader (`QJsonValue`); parse them as
/// unsigned 64-bit. They are borrowed from the engine and stay valid while the generation is
/// acquired: never `CloseHandle` them and never keep them past [`ferrous_multiview_grid_release`].
/// Open them on the adapter whose `adapterLuid` this reports; a different LUID cannot sample the
/// texture, which is the case the shell must treat as "no picture" rather than guess.
///
/// On success one reference is added to `generation`; pair it with
/// [`ferrous_multiview_grid_release`], after sampling the fence up to `signal_value` and signalling
/// `free_value` (from the frame-end hook, not from the sync).
///
/// Codes: `FERROUS_OK` and one Rust-owned string (free it with [`crate::ferrous_string_free`]);
/// `FERROUS_E_INVALID` for a null handle or `out`; `FERROUS_E_NOT_RUNNING` when the engine is not
/// running **or no grid is enabled** (nothing will ever publish, so this is not a transient);
/// `FERROUS_E_UNSUPPORTED` when this renderer cannot share a ring (the message says why);
/// `FERROUS_E_AGAIN` while a grid is enabled and the sheet has not published yet (keep the last
/// picture, ask again next tick); `FERROUS_E_BUSY` while a synchronous command holds the engine.
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_grid_acquire(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: `out` is writable per the contract; a refused call leaves it null.
        unsafe { *out = ptr::null_mut() };
        // SAFETY: the caller guarantees the handle contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        let (preview, support, enabled) = match handle.inner.try_with_running(|engine| {
            (
                engine.acquire_multiview_sheet(),
                engine.shared_preview_support(),
                engine.multiview_grid().is_some(),
            )
        }) {
            Ok(triple) => triple,
            Err(code) => return code,
        };
        let Some(preview) = preview else {
            if let Some(message) = multiview_unsupported(&support) {
                remember_error(handle, message);
                return FERROUS_E_UNSUPPORTED;
            }
            if !enabled {
                remember_error(
                    handle,
                    "no multiview grid is enabled: call ferrous_multiview_grid_enable first"
                        .to_string(),
                );
                return FERROUS_E_NOT_RUNNING;
            }
            return FERROUS_E_AGAIN;
        };
        let json = serde_json::json!({
            "width": preview.width,
            "height": preview.height,
            "format": preview.format.code(),
            "ringSize": preview.ring_size,
            "consumerIndex": preview.consumer_index,
            "consumers": preview.consumers,
            "slot": preview.slot,
            "generation": preview.generation,
            "textureHandle": format!("0x{:x}", preview.handle),
            "fenceHandle": format!("0x{:x}", preview.fence_handle),
            "adapterLuid": preview.luid,
            "signalValue": preview.signal_value,
            "freeValue": preview.free_value,
            "serial": preview.serial,
        });
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json.to_string()) }
    })
}

/// Releases one acquire of the multiview sheet (see [`ferrous_multiview_grid_acquire`]).
///
/// Idempotent: a generation that was already released (or never acquired) is `FERROUS_OK`, so a
/// doubled frame-end hook cannot turn into an error the shell has to explain. The consumer must
/// have signalled `free_value` on the sheet's fence first; this call only drops the CPU-side lease.
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle; `FERROUS_E_NOT_RUNNING` when the
/// engine is not running; `FERROUS_E_BUSY` while a synchronous command holds it.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_grid_release(
    handle: *mut FerrousEngine,
    generation: u64,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // `release_shared_preview` answers false for a generation that is not leased; the grid's
        // release is idempotent on purpose, so that answer is success here.
        match handle
            .inner
            .try_with_running(|engine| engine.release_shared_preview(generation))
        {
            Ok(_) => FERROUS_OK,
            Err(code) => code,
        }
    })
}

/// What the render loop last did with the grid, as UTF-8 JSON:
///
/// ```json
/// {"state":"running","active":true,"supported":true,"supportReason":null,
///  "sheet":{"width":1440,"height":810},
///  "grid":{"columns":3,"rows":3,"tileWidth":480,"tileHeight":270},
///  "tiles":{"requested":9,"served":9,"drawn":9},
///  "composes":391,"gpuMs":0.019,"perTileMs":0.0021,
///  "generation":5,"serial":12,"reason":null}
/// ```
///
/// - `active` is true while a sheet ring exists and the render loop is composing the request.
/// - `sheet` is the ring's size; `grid` echoes the request with the derived tile size.
/// - `tiles.drawn` is how many cells the last publish drew: a still grid draws none (the cells the
///   ring slot already holds are reused) and keeps the previous publication.
/// - `gpuMs` is the last sheet pass's GPU time (the whole pass, all drawn cells) and `perTileMs`
///   that divided by `tiles.drawn` — the number the GPU budget is stated in (0.005 ms per tile).
/// - `reason` says why a tile shows nothing (a scene with no item, a source waiting for its first
///   frame) or why the sheet is not composing (the renderer cannot share, the request is invalid).
/// - `state` is this poll's lifecycle (`running`/`starting`/`applying`/`failed`/`busy`).
///
/// Polling is cheap and never blocks: a `try_lock` miss reports `"state":"busy"` with
/// `active:false` instead of waiting, and nothing is recorded as an error. The returned string is
/// owned by Rust; free it with [`crate::ferrous_string_free`] exactly once.
///
/// Codes: `FERROUS_OK`; `FERROUS_E_INVALID` for a null handle or `out`; `FERROUS_E_ENGINE` if the
/// document cannot be serialised (practically impossible).
///
/// # Safety
/// `handle` must be live; `out` must be writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_multiview_grid_status(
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
        // One non-blocking look, like the filters pane's status: it is polled while the dock holds
        // the ring, so it must never wait on a synchronous command or record a spurious error.
        let (state, status, support, grid) = match handle.inner.engine.try_lock() {
            Some(slot) => match &*slot {
                EngineSlot::Running(engine) => (
                    "running",
                    engine.multiview_status(),
                    engine.shared_preview_support(),
                    engine.multiview_grid(),
                ),
                EngineSlot::Starting => (
                    "starting",
                    MultiviewStatus::default(),
                    SharedPreviewSupport::default(),
                    None,
                ),
                EngineSlot::Applying => (
                    "applying",
                    MultiviewStatus::default(),
                    SharedPreviewSupport::default(),
                    None,
                ),
                EngineSlot::Failed(_) => (
                    "failed",
                    MultiviewStatus::default(),
                    SharedPreviewSupport::default(),
                    None,
                ),
            },
            None => (
                "busy",
                MultiviewStatus::default(),
                SharedPreviewSupport::default(),
                None,
            ),
        };
        let running = state == "running";
        let mut reason = status.reason.clone();
        if !running && reason.is_none() {
            reason = Some(
                match state {
                    "starting" => "the engine is still starting",
                    "applying" => "the engine is applying settings",
                    "failed" => "the engine is not running",
                    _ => "the engine is busy with a synchronous command",
                }
                .to_string(),
            );
        }
        let sheet = status
            .sheet
            .map(|(w, h)| serde_json::json!({ "width": w, "height": h }));
        let grid = grid.map(|grid| {
            let tile = status
                .sheet
                .map(|(w, h)| (w / grid.columns.max(1), h / grid.rows.max(1)));
            serde_json::json!({
                "columns": grid.columns,
                "rows": grid.rows,
                "tileWidth": tile.map(|(w, _)| w).unwrap_or(grid.tile_width),
                "tileHeight": tile.map(|(_, h)| h).unwrap_or(grid.tile_height),
                "maxFps": grid.max_fps,
                "consumers": grid.consumers,
            })
        });
        let json = serde_json::json!({
            "state": state,
            "active": running && status.active,
            "supported": support.supported,
            "supportReason": support.reason,
            "sheet": sheet,
            "grid": grid,
            "tiles": {
                "requested": status.requested_tiles,
                "served": status.served_tiles,
                "drawn": status.drawn_tiles,
            },
            "composes": status.composes,
            "gpuMs": status.gpu_ms,
            "perTileMs": status.per_tile_gpu_ms(),
            "generation": status.generation,
            "serial": status.serial,
            "reason": reason,
        });
        // SAFETY: `out` is writable per the contract.
        unsafe { write_string(out, &json.to_string()) }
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

    // ---- FILTERS-AB: the filters pane's before/after preview ----------------

    /// Reads the status document and frees its string: every poll is one allocation, freed once
    /// (this helper is also how the ownership assertions get their strings).
    fn filter_preview_status_json(handle: *mut FerrousEngine) -> serde_json::Value {
        let mut out: *mut c_char = ptr::null_mut();
        // SAFETY: live handle; `out` is writable; the returned string is freed below.
        unsafe {
            assert_eq!(
                ferrous_engine_filter_preview_status(handle, &mut out),
                FERROUS_OK
            );
            assert!(!out.is_null(), "the status always writes a document");
            let text = std::ffi::CStr::from_ptr(out)
                .to_str()
                .expect("UTF-8 status")
                .to_owned();
            crate::ferrous_string_free(out);
            serde_json::from_str(&text).expect("the status document is JSON")
        }
    }

    /// The request document is the *applied* chain's schema: the same `kind`/`enabled`/settings
    /// entries `ferrous_source_update_json` takes under `video_filters`, with the A/B keys around
    /// it. Both spellings of the chain key parse to the same chain, a document without a chain is
    /// an empty one (A == B, a legitimate "no visible change"), and `null`/`{"itemId":0}` are the
    /// clear.
    #[test]
    fn filter_preview_request_parses_the_applied_chain_schema() {
        use ferrous_core::filters::{Filter, VideoFilter};

        let chain = r#"[
            {"kind":"chroma_key","enabled":true,"key_rgb":[0,255,0],"similarity":400,"smoothness":80,"spill":100},
            {"kind":"color_correction","enabled":false,"gamma":0.1,"contrast":0.2,"brightness":0.0,"saturation":1.0,"hue_shift":-20.0,"opacity":0.9}
        ]"#;
        let text = format!(r#"{{"itemId":12,"side":1,"serial":7,"videoFilters":{chain}}}"#);
        let request = parse_filter_preview(&text)
            .expect("a valid document")
            .expect("not the clear");
        assert_eq!(request.item_id, 12);
        assert_eq!(request.side, Some(1));
        assert_eq!(request.serial, 7);
        assert_eq!(
            request.side().expect("side 1 is a picture"),
            FilterPreviewSide::Filtered
        );
        let parsed = request.video_filters.clone().expect("the staged chain");
        assert_eq!(
            parsed,
            vec![
                Filter::new(VideoFilter::ChromaKey {
                    key_rgb: [0, 255, 0],
                    similarity: 400,
                    smoothness: 80,
                    spill: 100,
                }),
                Filter {
                    enabled: false,
                    filter: VideoFilter::ColorCorrection {
                        gamma: 0.1,
                        contrast: 0.2,
                        brightness: 0.0,
                        saturation: 1.0,
                        hue_shift: -20.0,
                        opacity: 0.9,
                    },
                },
            ]
        );
        // The applied setter's spelling is the same schema, not a second one.
        let snake = text.replace("videoFilters", "video_filters");
        assert_eq!(
            parse_filter_preview(&snake)
                .expect("valid")
                .expect("not clear")
                .video_filters,
            Some(parsed)
        );
        // No chain key at all: an empty staged chain.
        let bare = parse_filter_preview(r#"{"itemId":12,"side":1,"serial":7}"#)
            .expect("valid")
            .expect("not clear");
        let request = bare.request(FilterPreviewSide::Filtered);
        assert_eq!(request.item_id, 12);
        assert!(request.chain.is_empty());
        assert_eq!(request.serial, 7);
    }

    /// The two clear spellings, the side default and its refusal, and the parse error (which is
    /// what `ferrous_engine_filter_preview_set` reports as `FERROUS_E_INVALID` with this text).
    #[test]
    fn filter_preview_request_clear_side_and_malformed_forms() {
        assert!(parse_filter_preview("null").expect("the clear").is_none());
        let clear = parse_filter_preview(r#"{"itemId":0}"#)
            .expect("valid")
            .expect("a document");
        assert_eq!(clear.item_id, 0, "item 0 is the clear, not an item");

        // A document without a side is the original picture (the engine's own default).
        let original = parse_filter_preview(r#"{"itemId":3}"#)
            .expect("valid")
            .expect("a document");
        assert_eq!(
            original.side().expect("absent side is 0"),
            FilterPreviewSide::Original
        );
        // A side that is neither picture is refused, not guessed.
        let bad = parse_filter_preview(r#"{"itemId":3,"side":2}"#)
            .expect("valid")
            .expect("a document");
        let message = bad.side().expect_err("side 2 is not a picture");
        assert!(message.contains("side must be 0"), "{message}");

        // An unknown filter kind (here: `scroll` without its speeds) is the schema's refusal.
        let message =
            parse_filter_preview(r#"{"itemId":3,"side":1,"videoFilters":[{"kind":"scroll"}]}"#)
                .expect_err("scroll needs speed_x/speed_y");
        assert!(
            message.contains("invalid filter preview request"),
            "{message}"
        );
        assert!(parse_filter_preview("{not json").is_err());
    }

    /// The support gate is the shared-preview enable path's rule: a renderer that cannot host a
    /// ring — or has not answered yet — is refused with the engine's own reason.
    #[test]
    fn filter_preview_names_why_a_renderer_cannot_show_it() {
        assert_eq!(
            filter_preview_unsupported(&SharedPreviewSupport {
                supported: true,
                reason: None,
            }),
            None
        );
        let message = filter_preview_unsupported(&SharedPreviewSupport {
            supported: false,
            reason: Some("the CPU compositor cannot share a preview".to_string()),
        })
        .expect("a CPU renderer cannot show it");
        assert!(
            message.contains("the CPU compositor cannot share a preview"),
            "{message}"
        );
        let message = filter_preview_unsupported(&SharedPreviewSupport {
            supported: false,
            reason: None,
        })
        .expect("a renderer that has not answered is not ready");
        assert!(message.contains("not ready"), "{message}");
    }

    /// Null handles are refused before anything is read, and a refused status writes no string
    /// (so a caller that frees whatever it got cannot free an uninitialised pointer).
    #[test]
    fn filter_preview_rejects_a_null_handle() {
        let mut out: *mut c_char = ptr::null_mut();
        // SAFETY: null handles/documents are exactly what is being asserted.
        unsafe {
            assert_eq!(
                ferrous_engine_filter_preview_set(ptr::null_mut(), ptr::null()),
                FERROUS_E_INVALID
            );
            assert_eq!(
                ferrous_engine_filter_preview_status(ptr::null_mut(), &mut out),
                FERROUS_E_INVALID
            );
            assert!(out.is_null(), "a refused call leaves the output null");
        }
    }

    /// The whole shape with a live engine, in the shell's order: the preview ring at 30 fps with
    /// one consumer, the request on a test-pattern item, a composed picture in the status, the
    /// ring facts, the refusals, and the clear (`{"itemId":0}`, `null` and a null pointer). The
    /// last block proves each status call is its own allocation, freed exactly once.
    #[test]
    fn filter_preview_set_status_and_clear_round_trip() {
        use std::ffi::CString;
        use std::time::{Duration, Instant};

        let _g = crate::test_engine_lock();
        // SAFETY: the handle is destroyed exactly once at the end of the test (create itself is
        // a safe call).
        let handle = crate::ferrous_engine_create();
        assert!(!handle.is_null(), "engine failed to start");
        let c = |text: &str| CString::new(text).expect("no interior NUL");

        let mut id = 0u64;
        // Hidden on canvas: the pane compares one item alone, so the request must work for a
        // source that is not part of the program picture.
        // SAFETY: live handle; the JSON is NUL-terminated and `id` is writable.
        unsafe {
            let item = c(
                r#"{"name":"Pane","visible":false,"source":{"kind":"test_pattern","width":320,"height":180}}"#,
            );
            assert_eq!(
                crate::ferrous_source_add_json(handle, 0, item.as_ptr(), &mut id),
                FERROUS_OK,
                "a test pattern is a synthetic source and always creatable"
            );
        }

        // The shell's first step: the preview target's ring. Support is probed on the render
        // thread, so retry like the shell's timer until the engine has answered.
        let config = crate::FerrousSharedPreviewConfig {
            struct_size: std::mem::size_of::<crate::FerrousSharedPreviewConfig>() as u32,
            width: 0,
            height: 0,
            format: crate::FERROUS_PREVIEW_FORMAT_BGRA8,
            max_fps: 30,
            consumers: 1,
        };
        let target = c("preview");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut enabled = FERROUS_E_UNSUPPORTED;
        while Instant::now() < deadline {
            // SAFETY: live handle; NUL-terminated target; a valid config struct.
            enabled = unsafe {
                crate::ferrous_preview_shared_enable_target(handle, target.as_ptr(), &config)
            };
            if enabled == FERROUS_OK {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if enabled != FERROUS_OK {
            eprintln!(
                "skipped: the preview ring cannot be enabled on this machine (code {enabled})"
            );
            // SAFETY: created above, destroyed exactly once.
            unsafe { crate::ferrous_engine_destroy(handle) };
            return;
        }

        // Refusals: a malformed document, a side that is neither picture, and an id that is not in
        // the collection. Each names the problem on the error path and changes nothing.
        // SAFETY: live handle; each CString is NUL-terminated.
        unsafe {
            let malformed = c(r#"{"itemId":1,"side":1,"videoFilters":[{"kind":"scroll"}]}"#);
            assert_eq!(
                ferrous_engine_filter_preview_set(handle, malformed.as_ptr()),
                FERROUS_E_INVALID
            );
            let message = crate::error::last_error_message().expect("a bad document is named");
            assert!(
                message.contains("invalid filter preview request"),
                "{message}"
            );

            let bad_side = c(r#"{"itemId":1,"side":2}"#);
            assert_eq!(
                ferrous_engine_filter_preview_set(handle, bad_side.as_ptr()),
                FERROUS_E_INVALID
            );
            let message = crate::error::last_error_message().expect("a bad side is named");
            assert!(message.contains("side must be 0"), "{message}");

            let unknown = c(r#"{"itemId":9999,"side":1,"serial":1}"#);
            assert_eq!(
                ferrous_engine_filter_preview_set(handle, unknown.as_ptr()),
                FERROUS_E_INVALID
            );
            let message = crate::error::last_error_message().expect("an unknown id is named");
            assert!(
                message.contains("source id 9999 was not found"),
                "{message}"
            );

            // No request has been accepted yet, so the status is the default document.
            let doc = filter_preview_status_json(handle);
            assert_eq!(doc["itemId"], 0);
            assert_eq!(doc["active"], false);
            assert_eq!(doc["state"], "running");
        }

        // The request: the staged chain, side 1, edit serial 7.
        let request = c(&format!(
            r#"{{"itemId":{id},"side":1,"serial":7,"videoFilters":[
                {{"kind":"color_correction","enabled":true,"gamma":0.1,"contrast":0.0,
                  "brightness":0.05,"saturation":0.2,"hue_shift":0.0,"opacity":1.0}}]}}"#
        ));
        // SAFETY: live handle; NUL-terminated document.
        assert_eq!(
            unsafe { ferrous_engine_filter_preview_set(handle, request.as_ptr()) },
            FERROUS_OK
        );

        // The render thread composes it on the preview ring (its first frame of the generation
        // needs no consumer). Wait for the picture; a machine that never delivers one skips.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut doc = filter_preview_status_json(handle);
        while Instant::now() < deadline {
            if doc["itemId"].as_u64() == Some(id)
                && doc["active"].as_bool() == Some(true)
                && doc["stale"].as_bool() == Some(false)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            doc = filter_preview_status_json(handle);
        }
        if doc["stale"].as_bool() != Some(false) {
            eprintln!("skipped: no composed A/B picture within 10 s (status {doc})");
            // SAFETY: created above, destroyed exactly once.
            unsafe { crate::ferrous_engine_destroy(handle) };
            return;
        }

        assert_eq!(doc["itemId"], id, "the status names the compared item");
        assert_eq!(doc["side"], 1, "side 1 is the staged (filtered) picture");
        assert_eq!(
            doc["serial"], 7,
            "the picture reports the edit serial it drew"
        );
        assert_eq!(doc["state"], "running");
        assert_eq!(doc["active"], true);
        assert!(doc["reason"].is_null(), "a good picture has no reason");
        // The ring facts a pane needs to open its texture and notice a generation change.
        assert_eq!(doc["target"]["enabled"], true);
        assert_eq!(doc["target"]["supported"], true);
        assert_eq!(doc["target"]["consumers"], 1);
        let generation = doc["target"]["generation"].as_u64().expect("a generation");
        assert!(generation > 0, "the picture belongs to a generation");
        assert!(
            doc["target"]["serial"].as_u64().is_some(),
            "the ring's own publication serial is reported"
        );
        assert!(doc["target"]["width"].as_u64().unwrap_or(0) > 0);
        assert!(doc["target"]["height"].as_u64().unwrap_or(0) > 0);

        // Clear: `{"itemId":0}` withdraws the request (the ring stays as the shell configured it).
        let clear = c(r#"{"itemId":0}"#);
        // SAFETY: live handle; NUL-terminated document.
        assert_eq!(
            unsafe { ferrous_engine_filter_preview_set(handle, clear.as_ptr()) },
            FERROUS_OK
        );
        let cleared = filter_preview_status_json(handle);
        assert_eq!(cleared["itemId"], 0, "no request, no item");
        assert_eq!(cleared["active"], false);
        assert_eq!(cleared["state"], "running");
        assert_eq!(
            cleared["target"]["enabled"], true,
            "clearing the request does not disable the ring"
        );

        // The other two clear spellings: the JSON literal `null` and a null pointer.
        let null_document = c("null");
        // SAFETY: live handle; NUL-terminated document, then a null pointer (the clear).
        unsafe {
            assert_eq!(
                ferrous_engine_filter_preview_set(handle, null_document.as_ptr()),
                FERROUS_OK
            );
            assert_eq!(
                ferrous_engine_filter_preview_set(handle, ptr::null()),
                FERROUS_OK
            );
        }

        // Ownership: each status call allocates its own document. Two live calls give two
        // distinct pointers with the same text; each is freed exactly once here, and a call after
        // the frees still succeeds (nothing was left dangling).
        let mut first: *mut c_char = ptr::null_mut();
        let mut second: *mut c_char = ptr::null_mut();
        // SAFETY: live handle; both outputs are writable; both strings are freed below.
        unsafe {
            assert_eq!(
                ferrous_engine_filter_preview_status(handle, &mut first),
                FERROUS_OK
            );
            assert_eq!(
                ferrous_engine_filter_preview_status(handle, &mut second),
                FERROUS_OK
            );
            assert!(!first.is_null() && !second.is_null());
            assert_ne!(first, second, "each call allocates its own document");
            let a = std::ffi::CStr::from_ptr(first).to_str().expect("UTF-8");
            let b = std::ffi::CStr::from_ptr(second).to_str().expect("UTF-8");
            assert_eq!(a, b, "the same state serialises to the same document");
            crate::ferrous_string_free(first);
            crate::ferrous_string_free(second);
            let mut third: *mut c_char = ptr::null_mut();
            assert_eq!(
                ferrous_engine_filter_preview_status(handle, &mut third),
                FERROUS_OK
            );
            assert!(!third.is_null(), "the poll still works after the frees");
            crate::ferrous_string_free(third);
        }
        // SAFETY: created above, destroyed exactly once.
        unsafe { crate::ferrous_engine_destroy(handle) };
    }
}
