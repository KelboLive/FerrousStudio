//! Recording, streaming, replay and virtual-camera controls.
//!
//! The engine's start calls block: FFmpeg is spawned, a GPU encoder may wait up to three seconds
//! for the render thread, and a stream may try several destinations. They therefore run on the
//! handle's worker thread, never on the caller's GUI thread. The entry points below reserve the
//! output's slot in a small state machine and return `FERROUS_OK` meaning **queued**; completion
//! arrives through [`crate::ferrous_engine_poll_event`]:
//!
//! | Output | Started | Stopped | Failed |
//! |---|---|---|---|
//! | recording | `FERROUS_EV_OUTPUT_STARTED` | `FERROUS_EV_OUTPUT_STOPPED` | `FERROUS_EV_OUTPUT_FAILED` |
//! | streaming | same | same | same |
//! | replay | same | same | same |
//! | virtual camera | same | same | same |
//!
//! `ferrous_outputs_get_json` is the cheap poll: it reports the FFI state, the engine's live
//! counters (elapsed, frames, bytes for all four outputs) and the last error.
//! `ferrous_replay_save` snapshots the replay directory, returns the destination path immediately
//! and lets the engine encode the clip in the background.
//!
//! # Completion
//!
//! A stop is queued on the handle's worker and the worker waits for the engine's finaliser before
//! it publishes `FERROUS_EV_OUTPUT_STOPPED`: FFmpeg closes the file/connection (bounded by the
//! engine's `STOP_BOUND`, exposed as `stop_bound_secs` in the status JSON — 17 s in a release
//! build), and the event carries the final `bytes` and, when finalising failed, `error`. The
//! GUI thread only watches the slot move to `stopping` and then to `stopped`; the next status
//! snapshot carries the terminal `phase`, the `last_stop` report (final bytes, status, A/V drift)
//! and a `stop_seq` the shell uses to raise one completion notification per stop.
//!
//! # State machine
//!
//! ```text
//!                  start accepted                 worker success
//!   Stopped/Failed -------------> Starting ---------------------> Running
//!        ^                          |                                |
//!        |                          | worker failure                 | stop accepted
//!        |                          v                                v
//!        |                        Failed <---- (stop also accepted) Stopping
//!        |                          |                                |
//!        +--------- stop -----------+---------- worker stop --------+
//! ```
//!
//! A stop requested while a start is still in flight cancels the engine's start and sets
//! `Stopping`; when the start returns the worker stops whatever it produced (nothing, if the start
//! was cancelled before it opened the file/connection) and emits exactly one `OUTPUT_STOPPED` after
//! the engine has finalised it. A second start while `Starting`, `Running` or `Stopping` returns
//! `FERROUS_E_BUSY`. A stop while `Stopped` is a no-op and emits no event.
//!
//! # Stream session JSON
//!
//! `ferrous_stream_start` accepts the format from `docs/QT-ENGINE-ABI.md`:
//!
//! ```json
//! {"main": ["rtmp://ingest.example/live", "key"], "destinations": {"Vertical": ["srt://...", "key"]}}
//! ```
//!
//! `main` may be `null`/absent to use the saved server and key. Destination names are matched
//! against `settings.destinations`. Stream keys are never copied into events or output JSON.

use std::collections::HashMap;
use std::ffi::c_char;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use ferrous_engine::{
    Control, Engine, EngineStatus, OutputStatus, StartCancel, StopCompletion, StopReport,
    StopStatus, StreamStartReport,
};
use serde::Deserialize;

use crate::engine::{as_ref, remember_error, EngineInner, EngineSlot, FerrousEngine};
use crate::error::{
    begin, guard, last_error_message, set_last_error, FerrousCode, FERROUS_E_BUSY,
    FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_OK,
};
use crate::events::QueuedEvent;
use crate::strings::{input_str, write_string};

/// `subject_id` for recording events and status entries.
pub const FERROUS_OUTPUT_RECORD: u64 = 1;
/// `subject_id` for streaming events and status entries.
pub const FERROUS_OUTPUT_STREAM: u64 = 2;
/// `subject_id` for replay-buffer events and status entries.
pub const FERROUS_OUTPUT_REPLAY: u64 = 3;
/// `subject_id` for virtual-camera events and status entries.
pub const FERROUS_OUTPUT_VCAM: u64 = 4;

/// Which output a call refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputKind {
    Record,
    Stream,
    Replay,
    Vcam,
}

impl OutputKind {
    /// Stable `subject_id` used by events and the status JSON.
    pub(crate) fn id(self) -> u64 {
        match self {
            Self::Record => FERROUS_OUTPUT_RECORD,
            Self::Stream => FERROUS_OUTPUT_STREAM,
            Self::Replay => FERROUS_OUTPUT_REPLAY,
            Self::Vcam => FERROUS_OUTPUT_VCAM,
        }
    }

    /// Stable key used in event payloads and the status JSON.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Record => "record",
            Self::Stream => "stream",
            Self::Replay => "replay",
            Self::Vcam => "vcam",
        }
    }
}

/// The parsed `session_json` accepted by `ferrous_stream_start`.
///
/// `main` and `destinations` are optional; a missing field means "use the saved settings".
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct StreamSession {
    #[serde(default)]
    pub(crate) main: Option<(String, String)>,
    #[serde(default)]
    pub(crate) destinations: HashMap<String, (String, String)>,
}

impl StreamSession {
    /// A target safe to show in the UI and events. The key is never included.
    fn display_target(&self) -> String {
        if let Some((server, _)) = &self.main {
            if !server.trim().is_empty() {
                return server.clone();
            }
        }
        if self.destinations.is_empty() {
            "saved stream settings".to_string()
        } else {
            "saved stream settings + destinations".to_string()
        }
    }
}

/// Lifecycle of one output inside the handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputPhase {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

impl OutputPhase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Failed => "failed",
        }
    }
}

/// One output's FFI-owned state. Field transitions are made under [`OutputsState`]'s mutex.
#[derive(Clone, Debug)]
pub(crate) struct OutputSlot {
    phase: OutputPhase,
    /// Path for recording (also the display target), or a redacted URL/description.
    target: Option<String>,
    path: Option<PathBuf>,
    started_at: Option<Instant>,
    ended_at: Option<Instant>,
    /// The current failure, or a warning for a partially successful start.
    error: Option<String>,
    /// The phase a pending stop must restore if the stop itself fails.
    stop_from: Option<OutputPhase>,
    /// A stop was requested and the worker has not completed it yet. Prevents the start job and
    /// the stop job from both emitting `FERROUS_EV_OUTPUT_STOPPED`.
    stop_pending: bool,
    /// The engine token of the current start: a stop cancels it, so a start still waiting for the
    /// render thread aborts instead of completing and being torn down.
    cancel: Option<StartCancel>,
    /// Bumped on every phase change; lets the status poll detect that it raced a worker.
    generation: u64,
    /// The terminal stop report the engine produced (or one synthesized here when the engine has
    /// none, e.g. a cancelled start). `None` until the output stops and for a start that failed.
    last_stop: Option<StopReport>,
    /// Bumped once per completed stop; a second stop on an already-stopped slot does not change
    /// it. The shell uses it to raise one completion notification per stop.
    stop_seq: u64,
    /// The stop cancelled a start that was still in flight, so the terminal status is `cancelled`
    /// rather than `stopped` when the engine has no report of its own.
    cancelled_start: bool,
}

impl Default for OutputSlot {
    fn default() -> Self {
        Self {
            phase: OutputPhase::Stopped,
            target: None,
            path: None,
            started_at: None,
            ended_at: None,
            error: None,
            stop_from: None,
            stop_pending: false,
            cancel: None,
            generation: 0,
            last_stop: None,
            stop_seq: 0,
            cancelled_start: false,
        }
    }
}

impl OutputSlot {
    fn transition(&mut self, phase: OutputPhase) {
        self.phase = phase;
        self.generation = self.generation.wrapping_add(1);
    }

    fn elapsed_secs(&self) -> f64 {
        match (self.started_at, self.ended_at) {
            (Some(start), Some(end)) => (end - start).as_secs_f64().max(0.0),
            (Some(start), None) => start.elapsed().as_secs_f64().max(0.0),
            _ => 0.0,
        }
    }

    fn clear_activity(&mut self, phase: OutputPhase, now: Instant) {
        self.transition(phase);
        self.ended_at = Some(now);
        self.stop_from = None;
        self.stop_pending = false;
        self.cancelled_start = false;
    }

    /// Completes a stop: freezes the span, stores the terminal report (the engine's, or a
    /// synthesized one when the engine has none), and bumps `stop_seq` once.
    ///
    /// This is the only place that writes `last_stop`, so a second stop on an already-stopped slot
    /// (which never reaches here) cannot change the report the shell already saw.
    fn finish_stop(
        &mut self,
        now: Instant,
        report: Option<StopReport>,
        error: Option<String>,
        cancelled_start: bool,
    ) {
        self.transition(OutputPhase::Stopped);
        self.ended_at = Some(now);
        self.stop_from = None;
        self.stop_pending = false;
        self.cancelled_start = cancelled_start;
        self.stop_seq = self.stop_seq.wrapping_add(1);
        let bytes = self.path.as_deref().and_then(file_size).unwrap_or(0);
        let report = report.unwrap_or_else(|| StopReport {
            status: if cancelled_start {
                StopStatus::Cancelled
            } else if error.is_some() {
                StopStatus::StoppedWithError
            } else {
                StopStatus::Stopped
            },
            bytes_written: bytes,
            bytes_piped: 0,
            frames_written: 0,
            elapsed: Duration::from_secs_f64(self.elapsed_secs()),
            drift_ms: None,
            audio_chunks_dropped: 0,
            packets_dropped: 0,
            gap_note: None,
            error: error.clone(),
        });
        self.error = error.or_else(|| report.error.clone());
        self.last_stop = Some(report);
    }
}

/// All four outputs, locked together so a status snapshot is internally consistent.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutputsState {
    pub(crate) record: OutputSlot,
    pub(crate) stream: OutputSlot,
    pub(crate) replay: OutputSlot,
    pub(crate) vcam: OutputSlot,
}

impl OutputsState {
    fn slot(&self, kind: OutputKind) -> &OutputSlot {
        match kind {
            OutputKind::Record => &self.record,
            OutputKind::Stream => &self.stream,
            OutputKind::Replay => &self.replay,
            OutputKind::Vcam => &self.vcam,
        }
    }

    fn slot_mut(&mut self, kind: OutputKind) -> &mut OutputSlot {
        match kind {
            OutputKind::Record => &mut self.record,
            OutputKind::Stream => &mut self.stream,
            OutputKind::Replay => &mut self.replay,
            OutputKind::Vcam => &mut self.vcam,
        }
    }
}

/// What a successful engine start produced.
#[derive(Debug)]
struct Started {
    target: String,
    path: Option<PathBuf>,
    warning: Option<String>,
}

/// Reserves the slot for a start and queues the blocking work on the handle's worker.
fn start_output(
    handle: &FerrousEngine,
    kind: OutputKind,
    session: Option<StreamSession>,
) -> FerrousCode {
    // Fail fast with the documented codes instead of queueing work that cannot run. This takes
    // the engine lock for microseconds only (the blocking start happens later on the worker).
    if let Err(code) = handle.inner.try_with_running(|_| ()) {
        return code;
    }

    let previous = {
        let mut outputs = handle.inner.outputs.lock();
        let slot = outputs.slot_mut(kind);
        match slot.phase {
            OutputPhase::Stopped | OutputPhase::Failed => {
                let previous = slot.clone();
                slot.transition(OutputPhase::Starting);
                slot.target = Some(match (&session, kind) {
                    (Some(session), OutputKind::Stream) => session.display_target(),
                    (_, OutputKind::Record) => "recording".to_string(),
                    (_, OutputKind::Replay) => "replay buffer".to_string(),
                    (_, OutputKind::Vcam) => "Ferrous Studio Virtual Camera".to_string(),
                    (_, OutputKind::Stream) => "saved stream settings".to_string(),
                });
                slot.path = None;
                slot.started_at = None;
                slot.ended_at = None;
                slot.error = None;
                slot.stop_from = None;
                slot.stop_pending = false;
                slot.last_stop = None;
                slot.cancelled_start = false;
                // A token the caller's Stop can cancel while this start is still in flight.
                slot.cancel = Some(StartCancel::new());
                previous
            }
            OutputPhase::Starting | OutputPhase::Running | OutputPhase::Stopping => {
                let phase = slot.phase;
                drop(outputs);
                remember_error(
                    handle,
                    format!(
                        "{} is already {}; stop it before starting again",
                        kind.as_str(),
                        phase.as_str()
                    ),
                );
                return FERROUS_E_BUSY;
            }
        }
    };

    match handle.enqueue_job(crate::engine::Job::StartOutput(kind, session)) {
        Ok(()) => FERROUS_OK,
        Err(code) => {
            // Nothing ran: put the slot back exactly as it was so a retry is possible.
            let mut outputs = handle.inner.outputs.lock();
            *outputs.slot_mut(kind) = previous;
            code
        }
    }
}

/// What [`stop_output`] should do with a slot, decided under the outputs lock.
#[derive(Debug)]
enum StopAction {
    /// Nothing runs (a second stop, or a stop while still stopping): no event, no report change.
    AlreadyStopped,
    AlreadyStopping,
    /// A failed slot the user cleared: the failure was already announced by `OUTPUT_FAILED`; the
    /// slot goes idle and its error clears, without a stop report or a completion notification.
    ClearFailed(Box<OutputSlot>),
    /// A live/starting output: the caller queues the engine stop.
    Stop(Box<OutputSlot>),
}

/// Reserves a stop on `slot`. Pure slot state, so the idempotency rule is unit-testable: a second
/// stop on an already-stopped slot leaves `last_stop` and `stop_seq` untouched.
fn reserve_stop(slot: &mut OutputSlot) -> StopAction {
    match slot.phase {
        OutputPhase::Stopped => StopAction::AlreadyStopped,
        OutputPhase::Stopping => StopAction::AlreadyStopping,
        OutputPhase::Failed => {
            // The user dismisses a failure: the slot goes back to idle and the error clears. The
            // failure was already announced by OUTPUT_FAILED; this is not a stop completion, so
            // `last_stop`/`stop_seq` are left alone (the next successful start clears them).
            let previous = Box::new(slot.clone());
            slot.clear_activity(OutputPhase::Stopped, Instant::now());
            slot.error = None;
            StopAction::ClearFailed(previous)
        }
        OutputPhase::Running | OutputPhase::Starting => {
            let previous = Box::new(slot.clone());
            // A start still waiting for the render thread (up to 3 s) is aborted now: the
            // engine checks the token inside its waits, so the stop lands instead of queueing
            // behind a start that would then be torn down anyway.
            if let Some(cancel) = slot.cancel.take() {
                cancel.cancel();
            }
            slot.stop_from = Some(slot.phase);
            slot.stop_pending = true;
            slot.cancelled_start = slot.phase == OutputPhase::Starting;
            slot.transition(OutputPhase::Stopping);
            StopAction::Stop(previous)
        }
    }
}

/// Requests a stop and queues the engine call on the worker.
fn stop_output(handle: &FerrousEngine, kind: OutputKind) -> FerrousCode {
    let (previous, complete_without_job) = {
        let mut outputs = handle.inner.outputs.lock();
        let slot = outputs.slot_mut(kind);
        match reserve_stop(slot) {
            StopAction::AlreadyStopped | StopAction::AlreadyStopping => return FERROUS_OK,
            StopAction::ClearFailed(previous) => (previous, true),
            StopAction::Stop(previous) => (previous, false),
        }
    };

    if complete_without_job {
        push_stopped(handle, kind);
        return FERROUS_OK;
    }

    match handle.enqueue_job(crate::engine::Job::StopOutput(kind)) {
        Ok(()) => FERROUS_OK,
        Err(code) => {
            // The output is still running: restore the phase and tell the UI why.
            let error = {
                let mut outputs = handle.inner.outputs.lock();
                let slot = outputs.slot_mut(kind);
                *slot = *previous;
                format!("could not queue the stop: {code}")
            };
            remember_error(handle, format!("could not stop {}: {error}", kind.as_str()));
            handle.inner.events.push(QueuedEvent::output_failed(
                kind.id(),
                kind.as_str(),
                "stop",
                code,
                &error,
            ));
            code
        }
    }
}

/// Body of a queued start. Runs on the handle's worker thread.
pub(crate) fn run_start_output(
    inner: &EngineInner,
    kind: OutputKind,
    session: Option<StreamSession>,
) {
    // The reservation left a token the caller's stop can cancel while this start blocks.
    let cancel = inner
        .outputs
        .lock()
        .slot(kind)
        .cancel
        .clone()
        .unwrap_or_default();
    let control = match inner.with_running(|engine| engine.control()) {
        Ok(control) => control,
        Err(code) => {
            let message = last_error_message()
                .unwrap_or_else(|| format!("the engine is not available (code {code})"));
            finish_start(inner, kind, None, Err((code, message)));
            return;
        }
    };
    let outcome = start_with_control(&control, kind, session, &cancel);
    finish_start(inner, kind, Some(&control), outcome);
}

/// Body of a queued stop. Runs on the handle's worker thread.
pub(crate) fn run_stop_output(inner: &EngineInner, kind: OutputKind) {
    // The start job may have seen the stop request and already stopped the fresh output.
    if !inner.outputs.lock().slot(kind).stop_pending {
        return;
    }
    let control = match inner.with_running(|engine| engine.control()) {
        Ok(control) => control,
        Err(code) => {
            let message = last_error_message()
                .unwrap_or_else(|| format!("the engine is not available (code {code})"));
            {
                let mut outputs = inner.outputs.lock();
                let slot = outputs.slot_mut(kind);
                if !slot.stop_pending {
                    return;
                }
                if let Some(previous) = slot.stop_from.take() {
                    slot.transition(previous);
                }
                slot.stop_pending = false;
                slot.error = Some(message.clone());
            }
            inner.remember_error(format!("could not stop {}: {message}", kind.as_str()));
            inner.events.push(QueuedEvent::output_failed(
                kind.id(),
                kind.as_str(),
                "stop",
                code,
                &message,
            ));
            return;
        }
    };

    let was_starting = inner.outputs.lock().slot(kind).stop_from == Some(OutputPhase::Starting);
    let stop = wait_for_stop(stop_with_control(&control, kind));
    // A stop that cancelled a start is reported as cancelled and never reuses a previous
    // session's report; a stop of a running output takes the engine's fresh report.
    let report = if was_starting {
        None
    } else {
        engine_last_stop(inner, kind)
    };
    let (elapsed, error) = {
        let mut outputs = inner.outputs.lock();
        let slot = outputs.slot_mut(kind);
        if !slot.stop_pending {
            // The start job completed the stop while we were waiting for the engine.
            return;
        }
        let stop_error = stop
            .err()
            .map(|error| format!("finalising failed: {error}"));
        slot.finish_stop(Instant::now(), report, stop_error, was_starting);
        (slot.elapsed_secs(), slot.error.clone())
    };
    push_stopped_elapsed_report(inner, kind, elapsed, error.as_deref());
}

/// Runs the engine's blocking start and maps its result to the FFI's completion shape.
fn start_with_control(
    control: &Control,
    kind: OutputKind,
    session: Option<StreamSession>,
    cancel: &StartCancel,
) -> Result<Started, (FerrousCode, String)> {
    match kind {
        OutputKind::Record => control
            .start_recording_cancellable(cancel)
            .map(|path| Started {
                target: path.display().to_string(),
                path: Some(path),
                warning: None,
            })
            .map_err(|error| (FERROUS_E_ENGINE, format!("{error:#}"))),
        OutputKind::Stream => {
            let session = session.unwrap_or_default();
            let target = session.display_target();
            match control.start_streaming_report(&session.destinations, session.main, cancel) {
                Ok(report) => started_stream(target, report),
                Err(error) => Err((FERROUS_E_ENGINE, format!("{error:#}"))),
            }
        }
        OutputKind::Replay => match control.start_replay_cancellable(cancel) {
            Ok(()) => Ok(Started {
                target: "replay buffer".to_string(),
                path: None,
                warning: None,
            }),
            // The main buffer may be live even if the optional vertical one failed.
            Err(error) if control.is_replay_active() => Ok(Started {
                target: "replay buffer".to_string(),
                path: None,
                warning: Some(format!("vertical replay did not start: {error:#}")),
            }),
            Err(error) => Err((FERROUS_E_ENGINE, format!("{error:#}"))),
        },
        OutputKind::Vcam => match control.start_virtual_camera_cancellable(cancel) {
            Ok(()) => Ok(Started {
                target: "Ferrous Studio Virtual Camera".to_string(),
                path: None,
                warning: None,
            }),
            Err(error) if control.is_virtual_camera_active() => Ok(Started {
                target: "Ferrous Studio Virtual Camera".to_string(),
                path: None,
                warning: Some(format!("camera registered with a warning: {error:#}")),
            }),
            Err(error) => Err((FERROUS_E_ENGINE, format!("{error:#}"))),
        },
    }
}

/// Turns the engine's per-destination report into the FFI's start result.
///
/// Anything live keeps the output `running`; the failures are named in the warning so the shell can
/// show which destination is missing. Nothing live is a start failure whose message names each one.
fn started_stream(
    target: String,
    report: StreamStartReport,
) -> Result<Started, (FerrousCode, String)> {
    if report.any_live() {
        let failures = report.failures();
        Ok(Started {
            target,
            path: None,
            warning: (!failures.is_empty())
                .then(|| format!("partially started: {}", failures.join("; "))),
        })
    } else if report.is_empty() {
        Err((
            FERROUS_E_ENGINE,
            "no stream destination was configured".to_string(),
        ))
    } else {
        Err((
            FERROUS_E_ENGINE,
            format!("no stream started: {}", report.failures().join("; ")),
        ))
    }
}

/// Publishes the result of a start unless a stop arrived while it was running.
fn finish_start(
    inner: &EngineInner,
    kind: OutputKind,
    control: Option<&Control>,
    outcome: Result<Started, (FerrousCode, String)>,
) {
    let now = Instant::now();
    let (stop_requested, previous_generation) = {
        let outputs = inner.outputs.lock();
        let slot = outputs.slot(kind);
        (slot.phase != OutputPhase::Starting, slot.generation)
    };
    // Keep what the start produced: a stop made while the start was in flight must still report
    // the recording path / stream target in its STOPPED event.
    let started_snapshot = match &outcome {
        Ok(started) => Some((
            started.target.clone(),
            started.path.clone(),
            started.warning.clone(),
        )),
        Err(_) => None,
    };

    if stop_requested {
        // The user asked to stop before the start returned: do not leave the output running, and
        // report the stop only once the engine has finalised it.
        let stop_error = control
            .map(|control| wait_for_stop(stop_with_control(control, kind)))
            .and_then(Result::err);
        let cancelled_start = inner
            .outputs
            .lock()
            .slot(kind)
            .stop_from
            .is_some_and(|from| from == OutputPhase::Starting);
        // Only a start that returned an output can have a fresh engine report; a cancelled start
        // that never created one is synthesized as `cancelled` below.
        let report = if started_snapshot.is_some() {
            engine_last_stop(inner, kind)
        } else {
            None
        };
        let now = Instant::now();
        let (target, path, elapsed, bytes, error) = {
            let mut outputs = inner.outputs.lock();
            let slot = outputs.slot_mut(kind);
            if slot.generation != previous_generation {
                // Another transition won the race; leave its state alone.
                return;
            }
            slot.cancel = None;
            if let Some((target, path, _warning)) = started_snapshot {
                slot.target = Some(target);
                slot.path = path;
                slot.started_at = Some(now);
            }
            slot.finish_stop(now, report, stop_error, cancelled_start);
            (
                slot.target.clone(),
                slot.path.clone(),
                slot.elapsed_secs(),
                slot.last_stop.as_ref().map(|report| report.bytes_written),
                slot.error.clone(),
            )
        };
        inner.events.push(QueuedEvent::output_stopped(
            kind.id(),
            kind.as_str(),
            target.as_deref(),
            path.as_deref()
                .map(|path| path.display().to_string())
                .as_deref(),
            elapsed,
            bytes,
            error.as_deref(),
        ));
        return;
    }

    match outcome {
        Ok(started) => {
            let (target, warning) = {
                let mut outputs = inner.outputs.lock();
                let slot = outputs.slot_mut(kind);
                if slot.phase != OutputPhase::Starting {
                    return;
                }
                slot.transition(OutputPhase::Running);
                slot.target = Some(started.target.clone());
                slot.path = started.path.clone();
                slot.started_at = Some(now);
                slot.ended_at = None;
                slot.error = started.warning.clone();
                slot.stop_from = None;
                slot.stop_pending = false;
                slot.cancel = None;
                (started.target.clone(), started.warning.clone())
            };
            inner.events.push(QueuedEvent::output_started(
                kind.id(),
                kind.as_str(),
                Some(&target),
                started
                    .path
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .as_deref(),
                warning.as_deref(),
            ));
        }
        Err((code, message)) => {
            {
                let mut outputs = inner.outputs.lock();
                let slot = outputs.slot_mut(kind);
                if slot.phase != OutputPhase::Starting {
                    return;
                }
                slot.clear_activity(OutputPhase::Failed, now);
                slot.error = Some(message.clone());
                slot.cancel = None;
            }
            inner.remember_error(format!("could not start {}: {message}", kind.as_str()));
            inner.events.push(QueuedEvent::output_failed(
                kind.id(),
                kind.as_str(),
                "start",
                code,
                &message,
            ));
        }
    }
}

/// Requests the engine's stop for one output and hands back its completion.
fn stop_with_control(control: &Control, kind: OutputKind) -> StopCompletion {
    match kind {
        OutputKind::Record => control.stop_recording(),
        OutputKind::Stream => control.stop_streaming(),
        OutputKind::Replay => control.stop_replay(),
        OutputKind::Vcam => control.stop_virtual_camera(),
    }
}

/// The engine's terminal report for this output, read after its stop completion fired.
///
/// The engine stores `last_stop` before it sends the completion, so this is the authoritative
/// bytes/status/drift. A handle without a running engine, or an output the engine never had,
/// returns `None`; callers then synthesize a report from the FFI slot.
fn engine_last_stop(inner: &EngineInner, kind: OutputKind) -> Option<StopReport> {
    let mut slot = inner.engine.lock();
    let EngineSlot::Running(engine) = &mut *slot else {
        return None;
    };
    let status = engine.status();
    match kind {
        OutputKind::Record => status.recording.last_stop,
        OutputKind::Stream => status.streaming.last_stop,
        OutputKind::Replay => status.replay.last_stop,
        OutputKind::Vcam => status.vcam.last_stop,
    }
}

/// How long the worker waits for a stop to finalise before reporting it as timed out.
///
/// The engine bounds its own stop (FFmpeg gets 15 s to flush, then is killed; a stop can cover the
/// main output plus destinations or the two replay buffers), so this is only a backstop against a
/// finaliser thread that never reports.
const STOP_COMPLETION_TIMEOUT: Duration = Duration::from_secs(60);

/// Waits for an engine stop on the handle's worker thread. `OUTPUT_STOPPED` is emitted only after
/// this returns, so a `stopped` snapshot means the file/connection is closed.
fn wait_for_stop(completion: StopCompletion) -> Result<(), String> {
    match completion.recv_timeout(STOP_COMPLETION_TIMEOUT) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("{error:#}")),
        // Timed out or the finaliser thread vanished: report a stop that could not be confirmed
        // rather than pretending the file was finalised.
        Err(_) => Err(format!(
            "the output could not be confirmed stopped within {} s",
            STOP_COMPLETION_TIMEOUT.as_secs()
        )),
    }
}

/// Size of a finished recording, once FFmpeg has closed it.
fn file_size(path: &std::path::Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|metadata| metadata.len())
}

/// Emits a stopped event for a slot that is already in `Stopped`.
fn push_stopped(handle: &FerrousEngine, kind: OutputKind) {
    let elapsed = handle.inner.outputs.lock().slot(kind).elapsed_secs();
    push_stopped_elapsed(&handle.inner, kind, elapsed);
}

fn push_stopped_elapsed(inner: &EngineInner, kind: OutputKind, elapsed: f64) {
    let error = inner.outputs.lock().slot(kind).error.clone();
    push_stopped_elapsed_report(inner, kind, elapsed, error.as_deref());
}

fn push_stopped_elapsed_report(
    inner: &EngineInner,
    kind: OutputKind,
    elapsed: f64,
    error: Option<&str>,
) {
    let (target, path) = {
        let outputs = inner.outputs.lock();
        let slot = outputs.slot(kind);
        (slot.target.clone(), slot.path.clone())
    };
    let bytes = path.as_deref().and_then(file_size);
    inner.events.push(QueuedEvent::output_stopped(
        kind.id(),
        kind.as_str(),
        target.as_deref(),
        path.as_deref()
            .map(|path| path.display().to_string())
            .as_deref(),
        elapsed,
        bytes,
        error,
    ));
}

/// Reads the engine's live view without blocking the GUI on a synchronous command.
struct EngineView {
    state: &'static str,
    status: EngineStatus,
    /// `Engine::is_streaming()`: the main stream or any extra destination is live/retrying.
    stream_active: bool,
    replay_active: bool,
    vcam: Option<(bool, u64)>,
    links: Vec<serde_json::Value>,
}

fn engine_view(inner: &EngineInner) -> EngineView {
    let Some(slot) = inner.engine.try_lock() else {
        return EngineView {
            state: "busy",
            status: EngineStatus::default(),
            stream_active: false,
            replay_active: false,
            vcam: None,
            links: Vec::new(),
        };
    };
    match &*slot {
        EngineSlot::Running(engine) => EngineView {
            state: "running",
            status: engine.status(),
            stream_active: engine.is_streaming(),
            replay_active: engine.is_replay_active(),
            vcam: engine.virtual_camera_status(),
            links: link_json(engine),
        },
        _ => EngineView {
            state: engine_state_name(&slot),
            status: EngineStatus::default(),
            stream_active: false,
            replay_active: false,
            vcam: None,
            links: Vec::new(),
        },
    }
}

fn engine_state_name(slot: &EngineSlot) -> &'static str {
    match slot {
        EngineSlot::Starting => "starting",
        EngineSlot::Running(_) => "running",
        EngineSlot::Applying => "applying",
        EngineSlot::Failed(_) => "failed",
    }
}

fn link_json(engine: &Engine) -> Vec<serde_json::Value> {
    let mut entries: Vec<serde_json::Value> = engine
        .link_stats()
        .into_iter()
        .map(|(name, port, stats)| sender_link_json(name, port, &stats))
        .collect();
    // Receiving sources share the array: a sender entry never has `role`, so a consumer that only
    // knows the old fields is unaffected. A receiver entry carries its live state (`connected`,
    // `error`, fps/RTT/latency, dropped counters) and the serialized `LinkQuality`.
    entries.extend(engine.link_receivers().iter().map(receiver_link_json));
    entries
}

/// Add `extra`'s keys to `base` (both are JSON objects). The link entries have outgrown the single
/// `serde_json::json!` expansion (its default recursion limit is 128 and one level is spent per key),
/// so their additive groups are built as a second object and merged here. The result is one flat
/// object, not a nested one.
fn merge_object(base: &mut serde_json::Value, extra: serde_json::Value) {
    let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) else {
        return;
    };
    for (key, value) in extra {
        base.insert(key.clone(), value.clone());
    }
}

/// The codec/size/rate facts a running sender published at start (`SenderStats::codec`).
///
/// One nested object because they are one published fact group (`SenderCodec`); flat keys would put
/// `width`/`height`/`fps` in among the sender's counters, where a consumer could mistake them for the
/// canvas. `kind` is the wire kind (`jpeg`/`lossless`/`stream`), not the settings tag (`hardware`).
/// `null` for a stats object that has not started (never happens for a running entry).
fn codec_json(stats: &ferrous_engine::SenderStats) -> serde_json::Value {
    let Some(codec) = stats.codec() else {
        return serde_json::Value::Null;
    };
    serde_json::json!({
        "kind": match codec.kind.as_u8() {
            1 => "jpeg",
            2 => "lossless",
            3 => "stream",
            _ => "unknown",
        },
        "full_chroma": codec.full_chroma,
        "width": codec.width,
        "height": codec.height,
        "fps": codec.fps,
    })
}

/// One running Link sender as a `link` array entry. The keys are unchanged from before receivers
/// appeared in the array.
fn sender_link_json(
    name: String,
    port: u16,
    stats: &ferrous_engine::SenderStats,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "name": name,
        "port": port,
        "clients": stats.clients.load(Ordering::Relaxed),
        "frames_sent": stats.frames_sent.load(Ordering::Relaxed),
        "frames_dropped": stats.frames_dropped.load(Ordering::Relaxed),
        "frames_skipped": stats.frames_skipped.load(Ordering::Relaxed),
        // AUDIT-LINK-FULL L13: the two events `frames_skipped` used to fold together. The
        // hand-over slot was still holding the previous picture (the encoder never asked for this
        // one) vs a picture already queued for a worker that a newer one displaced. Additive keys;
        // `frames_skipped` remains their sum for consumers that gate on it.
        "frames_skipped_in_flight": stats.frames_skipped_in_flight.load(Ordering::Relaxed),
        "frames_encode_shed": stats.frames_encode_shed.load(Ordering::Relaxed),
        "frames_static_skipped": stats.frames_static_skipped.load(Ordering::Relaxed),
        "frames_from_gpu_yuv": stats.frames_from_gpu_yuv.load(Ordering::Relaxed),
        // AUDIT-LINK-FULL L16: times the encode orderer skipped a picture whose encode never
        // completed (a dead worker) instead of freezing every receiver.
        "orderer_stalls": stats.orderer_stalls.load(Ordering::Relaxed),
        // AUDIT-LINK-FULL L3: the complement — pictures that could not stay on the zero-copy YCbCr
        // path (a link scaled from the canvas, a 4:4:4 link, a frame without GPU YCbCr) and were
        // encoded from BGRA on the CPU.
        "frames_from_bgra": stats.frames_from_bgra.load(Ordering::Relaxed),
        "bytes_sent": stats.bytes_sent.load(Ordering::Relaxed),
        "kbps": stats.kbps.load(Ordering::Relaxed),
        "quality": stats.quality.load(Ordering::Relaxed),
        // Send-queue depth (docs/wip/perf/AUDIT-LINK.md C2): current and high-water, sampled once a
        // second by the bandwidth meter. `queue_bytes` is the ordered (non-video) queue sum over
        // clients, `queue_bytes_max` the deepest single client; `queue_frames` counts pictures in
        // the drop-newest video deques. Additive keys: older consumers ignore them.
        "queue_bytes": stats.queue_bytes.load(Ordering::Relaxed),
        "queue_bytes_max": stats.queue_bytes_max.load(Ordering::Relaxed),
        "queue_frames": stats.queue_frames.load(Ordering::Relaxed),
        "queue_frames_max": stats.queue_frames_max.load(Ordering::Relaxed),
        "queue_cuts": stats.queue_cuts.load(Ordering::Relaxed),
        // AUDIT-LINK-FULL L1: the kernel buffers this sender's newest connection negotiated (bytes,
        // capacity not occupancy). `queue_bytes` alone understates the worst-case backlog; the honest
        // bound is `queue_bytes + kernel_sndbuf_bytes + the receiver's receive buffer`. 0 until a
        // receiver has connected. Additive keys.
        "kernel_sndbuf_bytes": stats.kernel_sndbuf_bytes.load(Ordering::Relaxed),
        "kernel_rcvbuf_bytes": stats.kernel_rcvbuf_bytes.load(Ordering::Relaxed),
    });
    // L11/L12: the adaptive band, sender throughput, the record layer's staged bytes, the queue
    // budget `queue_bytes` is measured against, and the codec facts as one nested object. Merged
    // rather than inline because the entry is past `json!`'s recursion limit; the shape is flat.
    merge_object(
        &mut value,
        serde_json::json!({
            // The budget the dock prints as "of N KB" and compares the peak with.
            "queue_budget_bytes": stats.queue_budget_bytes.load(Ordering::Relaxed),
            // `quality` above is the value on the wire; these are the setting it may back off from,
            // the band's floor and the transitions so far ("78 of 92 · backing off").
            "quality_target": stats.quality_target.load(Ordering::Relaxed),
            "quality_floor": stats.quality_floor.load(Ordering::Relaxed),
            "quality_down_steps": stats.quality_down_steps.load(Ordering::Relaxed),
            "quality_up_steps": stats.quality_up_steps.load(Ordering::Relaxed),
            // The smoothed per-client rate the socket actually accepted, the last window's raw wire
            // rate, and the longest single write in that window.
            "estimate_kbps": stats.estimate_kbps.load(Ordering::Relaxed),
            "wire_kbps": stats.wire_kbps.load(Ordering::Relaxed),
            "write_stall_ms": stats.write_stall_ms.load(Ordering::Relaxed),
            // Record-layer bytes waiting for the next picture, and their peak: they have left the
            // ordered queue, so `queue_bytes` alone under-reports the app backlog.
            "staged_bytes": stats.staged_bytes.load(Ordering::Relaxed),
            "staged_bytes_max": stats.staged_bytes_max.load(Ordering::Relaxed),
            // The `name :port` header line's codec/size/rate facts.
            "codec": codec_json(stats),
        }),
    );
    value
}

/// One running Link receiver as a `link` array entry (additive: senders keep their keys).
///
/// `connected`, `error`, `fps`, `kbps`, `rtt_ms`, `latency_ms`, `frames_dropped`, `frames_late`
/// and `decode_errors` are the receiver's *live* session state (from `ReceiverStats`). They were
/// added after the first receiver entries; a consumer that does not know them keeps working.
///
/// `receiver_quality` is the link crate's `LinkQuality`: `jitter_ms_p95`, `jitter_ms_std`,
/// `loss_permille`, `late_permille`, `decode_p50_ms`, `decode_p95_ms`, `decode_p99_ms`,
/// `reordered`, `window_ms`, `samples`, `displayed`, `decodes`.
///
/// A window alone cannot say whether the link is up: `samples` keeps counting nothing while the
/// receiver is disconnected, so gate the window on `connected`. `error` is `null` when the
/// receiver has no session error (and it is not the same as `connected == false`: a first
/// connection attempt has no error yet).
fn receiver_link_json(info: &ferrous_engine::LinkReceiverQuality) -> serde_json::Value {
    let state = &info.state;
    let mut value = serde_json::json!({
        "role": "receiver",
        "name": info.name,
        "source_id": info.id,
        "sender": info.sender,
        "connected": state.connected,
        "error": state.error,
        "fps": state.fps,
        "kbps": state.kbps,
        "rtt_ms": state.rtt_ms,
        "latency_ms": state.latency_ms,
        "frames_dropped": state.frames_dropped,
        "frames_late": state.frames_late,
        "decode_errors": state.decode_errors,
        // AUDIT-LINK-FULL C10: the session state a UI must bind instead of `connected` alone.
        // `stalled`/`reconnecting` mean the transport is dead (and `connected` is false);
        // `recovering` means the session is up but has not shown a picture yet.
        "state": state.state,
        "attempts": state.attempts,
        "retry_in_ms": state.retry_in_ms,
        "awaiting_picture": state.awaiting_picture,
        // L16: a non-zero count means a decoder worker died and the picture skipped ahead instead of
        // freezing; `orderer_stall_ms` is the longest wait.
        "orderer_stalls": state.orderer_stalls,
        "orderer_stall_ms": state.orderer_stall_ms,
        // AUDIT-LINK-FULL L7/L6/L8: a decoder that is merely behind is not a decoder that failed,
        // audio loss is attributable, and the receiver's ring memory is a number a soak can assert.
        // Additive keys (older consumers ignore them).
        "decode_backlog_drops": state.decode_backlog_drops,
        "audio_chunks_dropped": state.audio_chunks_dropped,
        "audio_samples_cut": state.audio_samples_cut,
        // §14.14: the receive-side audio path, measured. `audio_hold_ms` is the jitter buffer's
        // extra hold (the A/V offset it adds), `audio_buffer_ms` the current depth (a soak plots it
        // for clock drift), `audio_underruns`/`audio_silence_ms` the counted gaps.
        "audio_chunks_received": state.audio_chunks_received,
        "audio_chunks_played": state.audio_chunks_played,
        "audio_late_chunks": state.audio_late_chunks,
        "audio_underruns": state.audio_underruns,
        "audio_silence_ms": state.audio_silence_ms,
        "audio_buffer_ms": state.audio_buffer_ms,
        "audio_hold_ms": state.audio_hold_ms,
        "audio_jitter_ms": state.audio_jitter_ms,
        "audio_late_play_ms": state.audio_late_play_ms,
        "audio_drift_ppm": state.audio_drift_ppm,
        "timeline_frames": state.timeline_frames,
        "timeline_bytes": state.timeline_bytes,
        // §14.12: the adaptive ring cap and the p95 it came from, so a UI can say
        // "p95 29 ms, display 16.7 ms -> 5 frames". 0 means the receiver published none.
        "timeline_cap": state.timeline_cap,
        "timeline_cap_p95_ms": state.timeline_cap_p95_ms,
        "socket_send_bytes": state.socket_send_bytes,
        "socket_recv_bytes": state.socket_recv_bytes,
        "receiver_quality": info.quality,
    });
    // The receiver card's own headline and session rows. Merged rather than inline because the entry
    // is past `json!`'s recursion limit; the shape is flat (see `merge_object`).
    merge_object(
        &mut value,
        serde_json::json!({
            // Hand-off latency: p50 · p95 · max, the same series the soak gates on.
            "handoff_ms_p50": state.handoff_ms_p50,
            "handoff_ms_p95": state.handoff_ms_p95,
            "handoff_ms_max": state.handoff_ms_max,
            // The idle/stale drop paths the dock separates from real drops.
            "frames_idle_skipped": state.frames_idle_skipped,
            "stale_frame_polls": state.stale_frame_polls,
            // The session clock and the connect/reconnect timers.
            "connected_secs": state.connected_secs,
            "connect_ms": state.connect_ms,
            "reconnect_ms": state.reconnect_ms,
            "reconnects": state.reconnects,
            "unexpected_disconnects": state.unexpected_disconnects,
        }),
    );
    value
}

/// The process-wide Link GPU picture path (AUDIT-LINK-FULL C8/L9), as one nested top-level object.
///
/// It is one object, not a field on each `link` entry, because the switch and the decoders are one
/// process-wide state (the audit's "keep Link pictures on the GPU" is a single setting); `receivers`
/// says how many decoders it covers. `state` is the aggregate the C8/L9 lane publishes
/// (`off`/`on`/`cooling`/`adapter-wait`/`gave-up`/`cpu-requested`, or `unknown` when no engine is
/// running). The counters separate "a consumer asked for readable pixels" (`cpu_requests`/`rearms`)
/// from "the path is broken" (`failures`/`last_error`), and `on_gpu`/`in_memory`/`direct`/`copies`
/// say what the pictures actually did.
fn link_gpu_json(gpu: &ferrous_engine::LinkGpuState) -> serde_json::Value {
    serde_json::json!({
        "state": if gpu.state.is_empty() { "unknown" } else { gpu.state },
        "enabled": gpu.enabled,
        "adapter_luid": gpu.adapter_luid,
        "receivers": gpu.receivers,
        "cpu_requests": gpu.cpu_requests,
        "rearms": gpu.rearms,
        "failures": gpu.failures,
        "consecutive_failures": gpu.consecutive_failures,
        "last_error": gpu.last_error,
        "slot_busy": gpu.slot_busy,
        "on_gpu": gpu.on_gpu,
        "in_memory": gpu.in_memory,
        "direct": gpu.direct,
        "copies": gpu.copies,
        "rebuilds": gpu.rebuilds,
        "retry_in_ms": gpu.retry_in_ms,
    })
}

/// The code a failed quality read/reset maps to: a bad id/name or a non-link source is an invalid
/// argument; a link receiver that isn't running is an engine-state error.
fn link_quality_code(error: &ferrous_engine::LinkQualityError) -> FerrousCode {
    use ferrous_engine::LinkQualityError;
    match error {
        LinkQualityError::UnknownSource(_) | LinkQualityError::NotALinkReceiver(_) => {
            FERROUS_E_INVALID
        }
        LinkQualityError::NotRunning(_) => FERROUS_E_ENGINE,
    }
}

/// Reconciles a phase the engine has already ended on its own (FFmpeg exit, device loss).
///
/// The engine removes a dead output and emits an `EngineEvent::Error`; without this the FFI
/// phase would stay `Running` forever. Polling is the only place that sees both sides, so the
/// snapshot does the transition under the outputs lock and emits `FERROUS_EV_OUTPUT_FAILED`.
fn reconcile_dead_outputs(inner: &EngineInner, view: &EngineView) {
    if view.state != "running" {
        return;
    }
    let snapshot = inner.outputs.lock().clone();
    for kind in [
        OutputKind::Record,
        OutputKind::Stream,
        OutputKind::Replay,
        OutputKind::Vcam,
    ] {
        let slot = snapshot.slot(kind);
        if slot.phase != OutputPhase::Running {
            continue;
        }
        let alive = match kind {
            OutputKind::Record => view.status.recording.active,
            OutputKind::Stream => view.stream_active || view.status.streaming.reconnecting,
            OutputKind::Replay => view.replay_active,
            OutputKind::Vcam => view.vcam.is_some(),
        };
        if alive {
            continue;
        }
        let message = match kind {
            OutputKind::Record => "the recording output stopped (see the engine error event)",
            OutputKind::Stream => "the stream output stopped (see the engine error event)",
            OutputKind::Replay => "the replay buffer stopped (see the engine error event)",
            OutputKind::Vcam => "the virtual camera stopped (see the engine error event)",
        };
        let generation = slot.generation;
        let mut outputs = inner.outputs.lock();
        let slot = outputs.slot_mut(kind);
        if slot.phase != OutputPhase::Running || slot.generation != generation {
            continue;
        }
        slot.clear_activity(OutputPhase::Failed, Instant::now());
        slot.error = Some(message.to_string());
        drop(outputs);
        inner.events.push(QueuedEvent::output_failed(
            kind.id(),
            kind.as_str(),
            "runtime",
            FERROUS_E_ENGINE,
            message,
        ));
    }
}

/// The lifecycle phase the shell should show, from the engine's own `OutputPhase`.
///
/// The FFI slot adds the `starting`/`stopping` bookkeeping it owns; a stopped slot uses the
/// terminal stop report (`stopped`/`failed`/`cancelled`), so a stopped-with-error is not hidden
/// behind a bare `stopped`.
fn output_phase(slot: &OutputSlot, live: Option<&OutputStatus>) -> &'static str {
    if let Some(status) = live {
        if status.active {
            return status.phase.as_str();
        }
        if let Some(report) = &status.last_stop {
            return report.phase().as_str();
        }
    }
    if slot.phase != OutputPhase::Stopped {
        return slot.phase.as_str();
    }
    slot.last_stop
        .as_ref()
        .map(|report| report.phase().as_str())
        .unwrap_or("stopped")
}

/// One terminal stop report. `drift_ms` is null until both an audio and a video timeline reached
/// the muxer (a video-only or audio-only output cannot have a meaningful drift).
/// `audio_drops` is the number of 10 ms chunks the mixer discarded for this output because it fell
/// more than ~2 s behind: the file keeps time (the gap is silence), so this is the only field that
/// shows the output itself was overloaded.
///
/// `outcome` is the stop's honest classification and adds `stopped-with-gaps` to the `status`
/// values: encoded packets were lost on the way to the muxer (the disk/network could not keep up),
/// so the file is valid but has a gap. `packets_dropped` is that count and `gap_note` is the
/// user-facing sentence (null when nothing was lost). `status` stays the lifecycle value for older
/// consumers; a gapped stop is still a stopped output (nothing is retried), never a clean one.
fn stop_json(report: &StopReport) -> serde_json::Value {
    serde_json::json!({
        "status": report.status.as_str(),
        "outcome": report.outcome().as_str(),
        "bytes": report.bytes_written,
        "frames": report.frames_written,
        "elapsed_secs": report.elapsed.as_secs_f64(),
        "drift_ms": report.drift_ms.map(f64::from),
        "audio_drops": report.audio_chunks_dropped,
        "packets_dropped": report.packets_dropped,
        "gap_note": report.gap_note,
        "error": report.error,
    })
}

/// Builds one output's status object from the engine's live counters.
///
/// `live` is the engine's own [`OutputStatus`] for this output (record, stream, replay or vcam), so
/// elapsed time, frames and bytes all come from the engine while it runs; the slot only freezes the
/// active span for a stopped output. `bytes` is an override for a recording whose file size on disk
/// is the authoritative figure. `vcam` supplies the camera's connected flag.
fn slot_json(
    slot: &OutputSlot,
    live: Option<&OutputStatus>,
    vcam: Option<(bool, u64)>,
    bytes: Option<u64>,
) -> serde_json::Value {
    let (frames, skipped, bitrate, speed, reconnecting, written, recorded) = match live {
        Some(status) => (
            status.frames_written,
            status.frames_skipped,
            status.bitrate_kbps,
            status.speed,
            status.reconnecting,
            status.bytes_written,
            status.bytes_output,
        ),
        None => (0, 0, 0.0, 0.0, false, 0, 0),
    };
    let connected = vcam.is_some_and(|(connected, _)| connected);
    // The engine measures elapsed from the output's own start while it runs; a stopped slot keeps
    // the span it observed (there is no output left to ask).
    let elapsed = live
        .filter(|status| status.active)
        .map(|status| status.elapsed.as_secs_f64())
        .unwrap_or_else(|| slot.elapsed_secs());
    // The engine's report is authoritative after a stop; the slot's own synthesized report covers
    // a cancelled start (where the engine may never have had an output) and older engines.
    let stop = live
        .and_then(|status| status.last_stop.as_ref())
        .or(slot.last_stop.as_ref());
    // While running, `bytes` stays the counter it always was (the recording's file size / the
    // piped input counter / the camera's NV12 bytes); `bytes_output` is the muxer's figure from
    // FFmpeg's `size=` progress. After a stop both settle on the final report size.
    let bytes = bytes
        .or_else(|| stop.map(|report| report.bytes_written))
        .unwrap_or(written);
    let bytes_output = live
        .filter(|status| status.active)
        .map(|status| status.bytes_output)
        .or_else(|| stop.map(|report| report.bytes_written))
        .unwrap_or(recorded);
    // E4: packets the consumer dropped for this output, live while it runs and final once it
    // stopped. Non-zero means the file (or stream) is already missing pictures.
    let packets_dropped = live
        .filter(|status| status.active)
        .map(|status| status.packets_dropped)
        .or_else(|| stop.map(|report| report.packets_dropped))
        .unwrap_or(0);
    // Only a live replay output has a ring: stopping removes it, so the field is null afterwards.
    let replay = live.and_then(|status| status.replay.as_ref()).map(|ring| {
        serde_json::json!({
            "segments": ring.segments,
            "segments_retained": ring.segments_retained,
            "segment_secs": ring.segment_secs,
            "bytes": ring.bytes,
            "seconds": ring.seconds,
        })
    });
    serde_json::json!({
        "state": slot.phase.as_str(),
        "phase": output_phase(slot, live),
        "active": slot.phase == OutputPhase::Running,
        "target": slot.target,
        "path": slot.path.as_ref().map(|path| path.display().to_string()),
        "elapsed_secs": elapsed,
        "frames": frames,
        "frames_skipped": skipped,
        // `bytes` is the historical counter (see above); `bytes_output` is the muxer's bytes.
        "bytes": bytes,
        "bytes_output": bytes_output,
        "packets_dropped": packets_dropped,
        "bitrate_kbps": bitrate,
        "speed": speed,
        "reconnecting": reconnecting,
        "connected": connected,
        "replay": replay,
        "last_stop": stop.map(stop_json),
        "stop_seq": slot.stop_seq,
        "error": slot.error,
    })
}

/// The vertical recording companion's status (`RecordSettings::vertical_too`). Simpler than
/// [`slot_json`]'s state machine on purpose: this output has no FFI-level start/stop command or
/// `OutputSlot` of its own — it starts and stops with the main recording (see
/// `ferrous_engine::Outputs::record_vertical`'s doc comment) — so there is no `target`/
/// `reconnecting`/`connected`/FFI `error` to report for it. `active`/`elapsed_secs`/`frames`/
/// `frames_skipped` come from the engine's live [`OutputStatus`], exactly like every other output's
/// entry; `bytes` is the file size once it has stopped (the live counter otherwise, the same rule
/// [`slot_json`] documents for the main recording). `state` is derived (`"running"`/`"stopped"`),
/// not a phase: there is no `starting`/`stopping`/`failed` distinct from "not active" here. A
/// vertical-only failure is reported the same way the engine reports it to everything else —
/// `FERROUS_EV_ERROR` on the generic event stream (`docs/wip/vertical-record/REPORT.md` explains why
/// this JSON carries no separate error string).
fn record_vertical_json(status: &OutputStatus, path: Option<&PathBuf>) -> serde_json::Value {
    let bytes = if status.active {
        status.bytes_written
    } else {
        path.and_then(|p| std::fs::metadata(p).ok().map(|m| m.len()))
            .unwrap_or(status.bytes_written)
    };
    serde_json::json!({
        "state": if status.active { "running" } else { "stopped" },
        "phase": status.phase.as_str(),
        "active": status.active,
        "path": path.map(|p| p.display().to_string()),
        "elapsed_secs": status.elapsed.as_secs_f64(),
        "frames": status.frames_written,
        "frames_skipped": status.frames_skipped,
        "packets_dropped": status.packets_dropped,
        "bytes": bytes,
        "bytes_output": status.bytes_output,
        "last_stop": status.last_stop.as_ref().map(stop_json),
    })
}

/// Starts recording. Returns `FERROUS_OK` when the start is queued, not when the file is open.
///
/// `*out_path` is set to null: the path is chosen on the worker (the engine creates it) and is
/// delivered in the `FERROUS_EV_OUTPUT_STARTED` payload (`path`/`target`) and in
/// `ferrous_outputs_get_json`. Completion is `FERROUS_EV_OUTPUT_STARTED`,
/// `FERROUS_EV_OUTPUT_STOPPED` or `FERROUS_EV_OUTPUT_FAILED`.
///
/// # Safety
/// `handle` must be live; `out_path` writable for one `char*` or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_record_start(
    handle: *mut FerrousEngine,
    out_path: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_path.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_path = std::ptr::null_mut() };
        }
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        start_output(handle, OutputKind::Record, None)
    })
}

/// Stops recording. The file is finalised asynchronously; `FERROUS_EV_OUTPUT_STOPPED` arrives only
/// after FFmpeg has closed it (the payload carries the final `bytes`, and `error` when finalising
/// failed).
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_record_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => stop_output(handle, OutputKind::Record),
            Err(code) => code,
        }
    });
}

/// Starts streaming. `session_json` is `{"main":[...],"destinations":{...}}`; `null` is invalid,
/// use `{}` to keep the saved settings. Returns `FERROUS_OK` when the start is queued.
///
/// # Safety
/// `handle` must be live; `session_json` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_start(
    handle: *mut FerrousEngine,
    session_json: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let text = match unsafe { input_str(session_json) } {
            Ok(text) => text,
            Err(code) => return code,
        };
        let session: StreamSession = match serde_json::from_str(text) {
            Ok(session) => session,
            Err(error) => {
                remember_error(handle, format!("invalid stream session JSON: {error}"));
                return FERROUS_E_INVALID;
            }
        };
        start_output(handle, OutputKind::Stream, Some(session))
    })
}

/// Stops streaming immediately. Completion is `FERROUS_EV_OUTPUT_STOPPED`.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_stream_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => stop_output(handle, OutputKind::Stream),
            Err(code) => code,
        }
    });
}

/// Starts the replay buffer. Returns `FERROUS_OK` when the start is queued.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_start(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => start_output(handle, OutputKind::Replay, None),
            Err(code) => code,
        }
    })
}

/// Stops and discards the replay buffer. Completion is `FERROUS_EV_OUTPUT_STOPPED`.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => stop_output(handle, OutputKind::Replay),
            Err(code) => code,
        }
    });
}

/// Saves the replay buffer. `*out_path` receives the destination path immediately; the clip is
/// encoded in the background and completion arrives as an engine `info`/`error` event.
///
/// Returns `FERROUS_E_ENGINE` when the buffer is not running, `FERROUS_E_BUSY` while a
/// synchronous command owns the engine. This call does not block: it snapshots the buffer and
/// spawns the encoder.
///
/// # Safety
/// `handle` must be live; `out_path` writable for one `char*` or null.
#[no_mangle]
pub unsafe extern "C" fn ferrous_replay_save(
    handle: *mut FerrousEngine,
    out_path: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if !out_path.is_null() {
            // SAFETY: writable per the contract.
            unsafe { *out_path = std::ptr::null_mut() };
        }
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        match handle.inner.try_with_running(|engine| engine.save_replay()) {
            Ok(Ok(path)) => {
                if out_path.is_null() {
                    // A null output is allowed: save, but do not return the path.
                    return FERROUS_OK;
                }
                // SAFETY: `out_path` is writable per the contract.
                unsafe { write_string(out_path, &path.display().to_string()) }
            }
            Ok(Err(error)) => {
                remember_error(
                    handle,
                    format!("could not save the replay buffer: {error:#}"),
                );
                FERROUS_E_ENGINE
            }
            Err(code) => code,
        }
    })
}

/// Starts the virtual camera. Returns `FERROUS_OK` when the start is queued; registration with
/// the OS and the camera driver happen on the worker.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vcam_start(handle: *mut FerrousEngine) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => start_output(handle, OutputKind::Vcam, None),
            Err(code) => code,
        }
    })
}

/// Stops the virtual camera. Completion is `FERROUS_EV_OUTPUT_STOPPED`.
///
/// # Safety
/// `handle` must be live.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vcam_stop(handle: *mut FerrousEngine) {
    begin();
    let _ = guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        match unsafe { as_ref(handle) } {
            Ok(handle) => stop_output(handle, OutputKind::Vcam),
            Err(code) => code,
        }
    });
}

/// Copies a snapshot of all outputs to `*out_json`.
///
/// The top level has `engine_state`, `stop_bound_secs` (the worst case for a queued stop; 17 s in a
/// release build) plus `record`, `record_vertical`, `stream`, `replay`, `vcam` and `link` entries.
///
/// `record`/`stream`/`replay`/`vcam` each have:
/// * `state` — the FFI slot state (`stopped`/`starting`/`running`/`stopping`/`failed`);
/// * `phase` — the engine's output lifecycle (`starting`/`running`/`stopping`/`stopped`/`failed`/
///   `cancelled`), which adds `cancelled` and keeps a stopped-with-error visible as `failed`;
/// * `active`, `target`, `path`, `elapsed_secs`, `frames`, `frames_skipped`, `bitrate_kbps`,
///   `speed`, `reconnecting`, `connected`, `error`;
/// * `bytes` — the historical counter, kept for compatibility: for a recording whose path is known
///   it is the current file size on disk (checked each poll); otherwise it is the engine's input
///   counter (bytes handed to FFmpeg's pipe, or the camera's NV12 bytes); after a stop it is the
///   final report size;
/// * `bytes_output` — bytes the muxer produced (FFmpeg's `size=`), monotonic, 0 until its first
///   progress line. This is the number to show as "written"; `bytes` is the file-size/input side;
/// * `replay` — `null` unless this is a running replay output; then
///   `{segments, segments_retained, segment_secs, bytes, seconds}` (whole seconds of held history);
/// * `last_stop` — `null` until the output stops, then
///   `{status, bytes, frames, elapsed_secs, drift_ms, error}`. `status` is `stopped`,
///   `stopped-with-error` or `cancelled`; `drift_ms` is `null` until both an audio and a video
///   timeline reached the muxer, positive when video runs ahead of audio. A full disk is
///   `status: "stopped-with-error"` with the disk text in `error` (the engine does not retry it);
/// * `stop_seq` — increments once per completed stop. It is unchanged by a second stop on an
///   already-stopped output, so a shell can raise exactly one completion notification per stop.
///
/// `elapsed_secs`, `frames` and `bytes` come from the engine for every output while it runs (the
/// engine's own clock and counters, not the FFI's). `record_vertical` (`RecordSettings::vertical_too`)
/// is additive and simpler: `state` (`running`/`stopped` only), `phase`, `active`, `path`,
/// `elapsed_secs`, `frames`, `frames_skipped`, `bytes`, `bytes_output`, `last_stop` — no `target`,
/// `reconnecting`, `connected`, `replay` or `error` (see `record_vertical_json`'s doc comment for
/// why; a vertical-only failure still reaches the client as a generic `FERROUS_EV_ERROR`). `link` is
/// an array of running Ferrous Link entries. A sender entry keeps its original keys (`name`, `port`,
/// `clients`, `frames_sent`, `frames_dropped`, `frames_skipped`, `bytes_sent`, `kbps`, `quality`)
/// and adds, without renaming any of them: `frames_skipped_in_flight`/`frames_encode_shed` (the L13
/// split; `frames_skipped` stays their sum), `frames_static_skipped`, `frames_from_gpu_yuv`,
/// `frames_from_bgra`, `orderer_stalls`, `queue_bytes`/`queue_bytes_max`/`queue_frames`/
/// `queue_frames_max`/`queue_cuts`, `kernel_sndbuf_bytes`/`kernel_rcvbuf_bytes`,
/// `queue_budget_bytes` (the ordered-queue budget `queue_bytes` is measured against),
/// `quality_target`/`quality_floor`/`quality_down_steps`/`quality_up_steps` (the adaptive band; the
/// original `quality` is the value on the wire), `estimate_kbps`/`wire_kbps`/`write_stall_ms`
/// (sender-side throughput), `staged_bytes`/`staged_bytes_max` (record-layer bytes waiting for the
/// next picture), and a nested `codec` (`{kind, full_chroma, width, height, fps}`, `null` until the
/// sender publishes it; `kind` is `jpeg`/`lossless`/`stream`). A running receiver adds an entry with
/// `"role": "receiver"`, `source_id`, `sender`, `receiver_quality` (the serialized `LinkQuality`:
/// `jitter_ms_p95`, `jitter_ms_std`, `loss_permille`, `late_permille`, `decode_p50_ms`,
/// `decode_p95_ms`, `decode_p99_ms`, `reordered`, `window_ms`, `samples`, `displayed`, `decodes`)
/// and its live state: `connected`, `error`, `fps`, `kbps`, `rtt_ms`, `latency_ms`, `frames_dropped`,
/// `frames_late`, `handoff_ms_p50`/`handoff_ms_p95`/`handoff_ms_max`, `decode_errors`,
/// `decode_backlog_drops`, `frames_idle_skipped`, `stale_frame_polls`, the audio-path keys
/// (`audio_chunks_dropped`, `audio_samples_cut`, `audio_chunks_received`, `audio_chunks_played`,
/// `audio_late_chunks`, `audio_underruns`, `audio_silence_ms`, `audio_buffer_ms`, `audio_hold_ms`,
/// `audio_jitter_ms`, `audio_late_play_ms`, `audio_drift_ppm`), the ring (`timeline_frames`,
/// `timeline_bytes`, `timeline_cap`, `timeline_cap_p95_ms`), the socket buffers (`socket_send_bytes`,
/// `socket_recv_bytes`), `orderer_stalls`/`orderer_stall_ms`, the session state (`state`, `attempts`,
/// `retry_in_ms`, `awaiting_picture`), the session clock (`connected_secs`) and the timers
/// (`connect_ms`, `reconnect_ms`, `reconnects`, `unexpected_disconnects`). Every one of those is
/// additive: nothing that existed changed name or meaning.
///
/// The top level also has `link_gpu`, one object (not per entry: the switch is process-wide) with
/// `state` (`off`/`on`/`cooling`/`adapter-wait`/`gave-up`/`cpu-requested`, `unknown` when no engine
/// is running), `enabled`, `adapter_luid`, `receivers`, `cpu_requests`, `rearms`, `failures`,
/// `consecutive_failures`, `last_error`, `slot_busy`, `on_gpu`, `in_memory`, `direct`, `copies`,
/// `rebuilds` and `retry_in_ms` (AUDIT-LINK-FULL C8/L9).
///
/// This is a cheap poll: it uses `try_lock`, so it never waits for a synchronous settings apply.
/// It also reconciles an output the engine already ended on its own and emits
/// `FERROUS_EV_OUTPUT_FAILED`.
///
/// # Safety
/// `handle` must be live; `out_json` writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_outputs_get_json(
    handle: *mut FerrousEngine,
    out_json: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if out_json.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: writable for one `char*` per the contract. Clear it before any failure so the
        // caller never mistakes a stale pointer for output.
        unsafe { *out_json = std::ptr::null_mut() };
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };

        let view = engine_view(&handle.inner);
        reconcile_dead_outputs(&handle.inner, &view);
        let outputs = handle.inner.outputs.lock().clone();

        let record_bytes = outputs
            .record
            .path
            .as_ref()
            .and_then(|path| std::fs::metadata(path).ok().map(|metadata| metadata.len()));
        let record = slot_json(
            &outputs.record,
            Some(&view.status.recording),
            None,
            record_bytes,
        );
        let stream = slot_json(&outputs.stream, Some(&view.status.streaming), None, None);
        let replay = slot_json(&outputs.replay, Some(&view.status.replay), None, None);
        let vcam = slot_json(&outputs.vcam, Some(&view.status.vcam), view.vcam, None);
        // Additive (req: "outputs JSON is additive"): no OutputSlot/subject_id of its own, see
        // record_vertical_json's doc comment.
        let record_vertical = record_vertical_json(
            &view.status.recording_vertical,
            view.status.recording_vertical_path.as_ref(),
        );

        let json = serde_json::json!({
            "engine_state": view.state,
            // The worst case a queued stop takes (FFmpeg's flush grace + the writer join grace).
            // The shell shows it in the "stopping…" tooltip and uses it for its own timeout.
            "stop_bound_secs": ferrous_engine::STOP_BOUND.as_secs_f64(),
            "record": record,
            "record_vertical": record_vertical,
            "stream": stream,
            "replay": replay,
            "vcam": vcam,
            "link": view.links,
            // Process-wide, so top-level rather than a field on one `link` entry (see
            // `link_gpu_json`). Additive: a consumer that predates it ignores the key.
            "link_gpu": link_gpu_json(&view.status.link_gpu),
        });
        // SAFETY: `out_json` is writable per the contract.
        unsafe { write_string(out_json, &json.to_string()) }
    })
}

/// Forgets one running Ferrous Link receiver's connection-quality window.
///
/// `source_id_or_name` is a scene item id (`"7"`) or an item name (`"Gaming PC"`), matching the
/// `source_id`/`name` of a `link` entry with `"role": "receiver"`. Only the quality window is
/// cleared (jitter, loss, late, decode percentiles and the timestamp reference); the receiver keeps
/// running and its lifetime frame counters and advertised frame rate are untouched.
///
/// Returns `FERROUS_E_INVALID` for a null/empty argument, an unknown source or a source that is not
/// a Link receiver; `FERROUS_E_ENGINE` when the receiver is not running (not shown yet or stopped
/// while idle); `FERROUS_E_NOT_RUNNING`/`FERROUS_E_BUSY` from the engine handle.
///
/// # Safety
/// `handle` must be live; `source_id_or_name` must be NUL-terminated UTF-8.
#[no_mangle]
pub unsafe extern "C" fn ferrous_link_quality_reset(
    handle: *mut FerrousEngine,
    source_id_or_name: *const c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller guarantees the pointer contract.
        let handle = match unsafe { as_ref(handle) } {
            Ok(handle) => handle,
            Err(code) => return code,
        };
        // SAFETY: see above.
        let source = match unsafe { input_str(source_id_or_name) } {
            Ok(source) => source,
            Err(code) => return code,
        };
        if source.trim().is_empty() {
            remember_error(handle, "empty source id or name".to_string());
            return FERROUS_E_INVALID;
        }
        match handle
            .inner
            .try_with_running(|engine| engine.reset_link_receiver_quality(source))
        {
            Ok(Ok(())) => FERROUS_OK,
            Ok(Err(error)) => {
                remember_error(
                    handle,
                    format!("could not reset the Ferrous Link quality: {error}"),
                );
                link_quality_code(&error)
            }
            Err(code) => code,
        }
    })
}

/// Compile-time proof that the worker's `Control` clone crosses threads.
#[allow(dead_code)]
fn _assert_control_is_send() {
    fn assert<T: Send>() {}
    assert::<Control>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_output_has_a_unique_subject_id_and_key() {
        let kinds = [
            OutputKind::Record,
            OutputKind::Stream,
            OutputKind::Replay,
            OutputKind::Vcam,
        ];
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for kind in kinds {
            assert!(ids.insert(kind.id()), "duplicate id for {}", kind.as_str());
            assert!(
                names.insert(kind.as_str()),
                "duplicate key for {}",
                kind.id()
            );
        }
        assert_eq!(
            ids,
            std::collections::HashSet::from([
                FERROUS_OUTPUT_RECORD,
                FERROUS_OUTPUT_STREAM,
                FERROUS_OUTPUT_REPLAY,
                FERROUS_OUTPUT_VCAM,
            ])
        );
    }

    #[test]
    fn session_json_accepts_the_documented_shape() {
        let session: StreamSession = serde_json::from_str(
            r#"{"main":["rtmp://ingest/live","secret"],"destinations":{"Vertical":["srt://host:9000","k"]}}"#,
        )
        .expect("session JSON");
        assert_eq!(session.main.as_ref().unwrap().0, "rtmp://ingest/live");
        assert_eq!(session.destinations.len(), 1);
        // The display target never includes the key.
        assert_eq!(session.display_target(), "rtmp://ingest/live");
        assert!(!session.display_target().contains("secret"));
    }

    #[test]
    fn an_empty_or_null_session_means_saved_settings() {
        let session: StreamSession = serde_json::from_str("{}").unwrap();
        assert!(session.main.is_none());
        assert!(session.destinations.is_empty());
        assert_eq!(session.display_target(), "saved stream settings");

        let session: StreamSession =
            serde_json::from_str(r#"{"main":null,"destinations":{}}"#).unwrap();
        assert!(session.main.is_none());
    }

    #[test]
    fn a_slot_reports_frozen_elapsed_after_stop() {
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Starting);
        slot.started_at = Some(Instant::now() - std::time::Duration::from_secs(3));
        slot.transition(OutputPhase::Running);
        assert!(slot.elapsed_secs() >= 3.0);

        slot.clear_activity(OutputPhase::Stopped, Instant::now());
        let stopped = slot.elapsed_secs();
        assert!(stopped >= 3.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(slot.elapsed_secs(), stopped, "elapsed must not grow");
    }

    #[test]
    fn slot_json_has_the_documented_keys() {
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Running);
        slot.target = Some("C:\\recordings\\clip.mkv".to_string());
        slot.started_at = Some(Instant::now());
        let status = OutputStatus {
            active: true,
            ..OutputStatus::default()
        };
        let value = slot_json(&slot, Some(&status), None, Some(1024));
        for key in [
            "state",
            "phase",
            "active",
            "target",
            "path",
            "elapsed_secs",
            "frames",
            "frames_skipped",
            "bytes",
            "bytes_output",
            "bitrate_kbps",
            "speed",
            "reconnecting",
            "connected",
            "replay",
            "last_stop",
            "stop_seq",
            "error",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        assert_eq!(value["state"], "running");
        assert_eq!(value["active"], true);
        assert_eq!(value["bytes"], 1024);
    }

    #[test]
    fn record_vertical_json_has_the_documented_keys_and_no_more() {
        let status = OutputStatus {
            active: true,
            frames_written: 42,
            bytes_written: 777,
            elapsed: Duration::from_secs(3),
            ..OutputStatus::default()
        };
        let path = PathBuf::from("C:\\recordings\\clip-vertical.mkv");
        let value = record_vertical_json(&status, Some(&path));
        for key in [
            "state",
            "phase",
            "active",
            "path",
            "elapsed_secs",
            "frames",
            "frames_skipped",
            "bytes",
            "bytes_output",
            "last_stop",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        // No OutputSlot/subject of its own: these never appear on this entry.
        for key in [
            "target",
            "reconnecting",
            "connected",
            "error",
            "bitrate_kbps",
            "speed",
            "replay",
            "stop_seq",
        ] {
            assert!(value.get(key).is_none(), "unexpected {key}");
        }
        assert_eq!(value["state"], "running");
        assert_eq!(value["active"], true);
        assert_eq!(value["frames"], 42);
        // Active: the live counter, not a file-size read.
        assert_eq!(value["bytes"], 777);
        assert_eq!(value["path"], "C:\\recordings\\clip-vertical.mkv");
    }

    #[test]
    fn record_vertical_json_reports_inactive_with_no_path() {
        let value = record_vertical_json(&OutputStatus::default(), None);
        assert_eq!(value["state"], "stopped");
        assert_eq!(value["active"], false);
        assert!(value["path"].is_null());
        assert_eq!(value["bytes"], 0);
    }

    /// While an output runs, elapsed/frames/bytes are the engine's, not the FFI's clock or guesses:
    /// the slot's own timestamps are deliberately far off and must not be used.
    #[test]
    fn a_running_output_reports_the_engine_counters() {
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Running);
        slot.started_at = Some(Instant::now() - std::time::Duration::from_secs(300));
        let status = OutputStatus {
            active: true,
            elapsed: std::time::Duration::from_millis(7_500),
            frames_written: 225,
            frames_skipped: 2,
            bytes_written: 4_194_304,
            bitrate_kbps: 6_000.0,
            speed: 1.0,
            reconnecting: false,
            ..OutputStatus::default()
        };
        let value = slot_json(&slot, Some(&status), None, None);
        assert_eq!(value["elapsed_secs"], 7.5);
        assert_eq!(value["frames"], 225);
        assert_eq!(value["frames_skipped"], 2);
        assert_eq!(value["bytes"], 4_194_304);
        assert_eq!(value["bitrate_kbps"], 6_000.0);
    }

    /// A stopped output has no engine status left, so it keeps the frozen span and reports 0 bytes
    /// rather than `null` (the schema says bytes is a counter, not an optional).
    #[test]
    fn a_stopped_output_keeps_its_frozen_span_and_reports_zero_bytes() {
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Running);
        slot.started_at = Some(Instant::now() - std::time::Duration::from_secs(4));
        slot.clear_activity(OutputPhase::Stopped, Instant::now());
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert!(value["elapsed_secs"].as_f64().unwrap() >= 4.0);
        assert_eq!(value["bytes"], 0);
        assert_eq!(value["frames"], 0);
        assert_eq!(value["state"], "stopped");
    }

    fn stop_report(
        status: StopStatus,
        bytes: u64,
        frames: u64,
        drift_ms: Option<f32>,
        error: Option<&str>,
    ) -> StopReport {
        StopReport {
            status,
            bytes_written: bytes,
            bytes_piped: 0,
            frames_written: frames,
            elapsed: Duration::from_secs(3),
            drift_ms,
            audio_chunks_dropped: 0,
            packets_dropped: 0,
            gap_note: None,
            error: error.map(str::to_string),
        }
    }

    fn stopped_slot(report: StopReport) -> OutputSlot {
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Running);
        slot.started_at = Some(Instant::now() - Duration::from_secs(3));
        slot.finish_stop(Instant::now(), Some(report), None, false);
        slot
    }

    /// The terminal snapshot carries the stop report the shell shows: final bytes, status, frames
    /// and the engine's phase (a stop keeps the session's bytes even though the slot has no engine
    /// status any more, because the report is stored on the slot).
    #[test]
    fn a_stopped_output_reports_the_final_bytes_and_a_terminal_phase() {
        let slot = stopped_slot(stop_report(StopStatus::Stopped, 2048, 90, Some(1.5), None));
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["state"], "stopped");
        assert_eq!(value["phase"], "stopped");
        assert_eq!(value["bytes"], 2048);
        assert_eq!(value["bytes_output"], 2048);
        assert_eq!(value["frames"], 0, "no live engine status after the stop");
        assert_eq!(value["last_stop"]["status"], "stopped");
        assert_eq!(value["last_stop"]["outcome"], "stopped");
        assert_eq!(value["last_stop"]["bytes"], 2048);
        assert_eq!(value["last_stop"]["frames"], 90);
        assert_eq!(value["last_stop"]["elapsed_secs"], 3.0);
        assert_eq!(value["last_stop"]["drift_ms"], 1.5);
        assert_eq!(
            value["last_stop"]["audio_drops"], 0,
            "the mixer's per-output loss count is part of the stop report"
        );
        assert_eq!(
            value["last_stop"]["packets_dropped"], 0,
            "a clean stop lost no encoded packets"
        );
        assert!(
            value["last_stop"]["gap_note"].is_null(),
            "a clean stop has no gap sentence"
        );
        assert!(value["last_stop"]["error"].is_null());
        assert_eq!(value["stop_seq"], 1);
    }

    /// E4 over the ABI: a valid file that lost encoded packets reports `stopped-with-gaps`, the
    /// count and the sentence, while `status` stays the lifecycle value older shells know. The file
    /// is not failed and not retried.
    #[test]
    fn a_gapped_stop_reports_the_count_and_its_own_outcome() {
        let mut report = stop_report(StopStatus::Stopped, 4096, 120, Some(0.4), None);
        report.packets_dropped = 7;
        report.gap_note = Some(
            "the disk could not keep up: 7 encoded packets were lost, so the file is valid but has \
             a gap"
                .into(),
        );
        let slot = stopped_slot(report);
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["state"], "stopped");
        assert_eq!(value["phase"], "stopped", "a gapped file is not failed");
        assert_eq!(value["last_stop"]["status"], "stopped");
        assert_eq!(value["last_stop"]["outcome"], "stopped-with-gaps");
        assert_eq!(value["last_stop"]["packets_dropped"], 7);
        assert!(
            value["last_stop"]["gap_note"]
                .as_str()
                .unwrap_or_default()
                .contains("the disk could not keep up"),
            "{value}"
        );
        assert_eq!(
            value["packets_dropped"], 7,
            "the live/top-level counter carries the loss too"
        );
        assert!(
            value["last_stop"]["error"].is_null(),
            "a gap is not an error string; it has its own outcome"
        );
    }

    /// A second stop on an already-stopped slot is a no-op: `stop_seq` and the report the shell
    /// already saw are unchanged, so it raises no second completion notification.
    #[test]
    fn a_second_stop_returns_the_same_report() {
        let mut slot = stopped_slot(stop_report(StopStatus::Stopped, 2048, 90, Some(1.5), None));
        let before = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        let seq = slot.stop_seq;
        assert!(matches!(
            reserve_stop(&mut slot),
            StopAction::AlreadyStopped
        ));
        assert_eq!(slot.stop_seq, seq);
        assert_eq!(
            slot_json(&slot, Some(&OutputStatus::default()), None, None),
            before
        );
    }

    /// A start that failed is `failed` with no stop report; a start cancelled by a stop is
    /// `cancelled` with a synthesized report (the engine may never have had an output to report).
    #[test]
    fn a_failed_or_cancelled_start_reports_the_right_status() {
        let mut failed = OutputSlot::default();
        failed.transition(OutputPhase::Starting);
        failed.clear_activity(OutputPhase::Failed, Instant::now());
        let value = slot_json(&failed, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["phase"], "failed");
        assert_eq!(value["state"], "failed");
        assert!(value["last_stop"].is_null());

        let mut cancelled = OutputSlot::default();
        cancelled.transition(OutputPhase::Starting);
        cancelled.finish_stop(Instant::now(), None, None, true);
        let value = slot_json(&cancelled, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["phase"], "cancelled");
        assert_eq!(value["state"], "stopped");
        assert_eq!(value["last_stop"]["status"], "cancelled");
        assert!(value["last_stop"]["error"].is_null());
    }

    /// Drift is null while the engine has no report and when only one timeline exists; it is a
    /// number once both audio and video reached the muxer.
    #[test]
    fn drift_is_null_until_both_streams_exist() {
        let mut slot = stopped_slot(stop_report(StopStatus::Stopped, 10, 1, None, None));
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert!(value["last_stop"]["drift_ms"].is_null());

        slot.last_stop = Some(stop_report(StopStatus::Stopped, 10, 1, Some(7.5), None));
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["last_stop"]["drift_ms"], 7.5);
    }

    /// `bytes` stays the piped/input counter while running and `bytes_output` is the muxer's; a
    /// replay output carries its ring facts, which are null for a non-replay output.
    #[test]
    fn live_bytes_are_split_and_a_replay_reports_its_ring() {
        let status = OutputStatus {
            active: true,
            phase: ferrous_engine::OutputPhase::Running,
            bytes_written: 100,
            bytes_output: 40,
            replay: Some(ferrous_engine::ReplayBuffer {
                segment_secs: 2,
                segments_retained: 30,
                segments: 5,
                bytes: 9_000,
                seconds: 10,
            }),
            ..OutputStatus::default()
        };
        let mut slot = OutputSlot::default();
        slot.transition(OutputPhase::Running);
        let value = slot_json(&slot, Some(&status), None, None);
        assert_eq!(value["phase"], "running");
        assert_eq!(value["bytes"], 100, "the piped counter is unchanged");
        assert_eq!(value["bytes_output"], 40, "the muxed counter");
        assert_eq!(value["replay"]["segments"], 5);
        assert_eq!(value["replay"]["segments_retained"], 30);
        assert_eq!(value["replay"]["segment_secs"], 2);
        assert_eq!(value["replay"]["bytes"], 9_000);
        assert_eq!(value["replay"]["seconds"], 10);

        let other = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert!(other["replay"].is_null());
    }

    /// A disk-full stop is distinguishable from a clean one by status + error (so a shell does not
    /// offer a retry), and its phase is the engine's `failed`.
    #[test]
    fn a_disk_full_stop_is_distinguishable_and_not_a_clean_stop() {
        let slot = stopped_slot(stop_report(
            StopStatus::StoppedWithError,
            2048,
            90,
            None,
            Some("FFmpeg exited with exit status: 1: No space left on device"),
        ));
        let value = slot_json(&slot, Some(&OutputStatus::default()), None, None);
        assert_eq!(value["last_stop"]["status"], "stopped-with-error");
        assert_eq!(value["phase"], "failed");
        assert!(
            value["last_stop"]["error"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("no space"),
            "{value}"
        );
        assert_eq!(
            value["last_stop"]["bytes"], 2048,
            "the partial file's bytes"
        );
    }

    /// The status JSON names the stop bound the shell shows in its "stopping…" tooltip. The engine
    /// compiles as a dependency here, so this is the release value (15 s flush + 2 s join).
    #[test]
    fn the_stop_bound_is_the_documented_seventeen_seconds() {
        assert_eq!(ferrous_engine::STOP_BOUND.as_secs(), 17);
    }

    /// The stream report keeps a partial session `running`, names the destination that failed in the
    /// warning, and fails the start only when nothing is live.
    #[test]
    fn a_stream_report_names_the_destination_that_failed() {
        use ferrous_engine::{DestinationReport, StreamStartReport};

        let partial = StreamStartReport {
            main: Some(Ok(())),
            destinations: vec![
                DestinationReport {
                    name: "Vertical".to_string(),
                    result: Ok(()),
                },
                DestinationReport {
                    name: "Backup".to_string(),
                    result: Err("needs this session's server URL and stream key".to_string()),
                },
            ],
        };
        let started = started_stream("rtmp://ingest/live".to_string(), partial)
            .expect("one destination is live, so the start succeeded");
        let warning = started.warning.expect("a partial start warns");
        assert!(warning.contains("Backup"), "{warning}");
        assert!(!warning.contains("Vertical"), "{warning}");

        let none_live = StreamStartReport {
            main: Some(Err("connection refused".to_string())),
            destinations: vec![DestinationReport {
                name: "Vertical".to_string(),
                result: Err("no server URL".to_string()),
            }],
        };
        let failed = started_stream("target".to_string(), none_live).unwrap_err();
        assert_eq!(failed.0, FERROUS_E_ENGINE);
        assert!(
            failed.1.contains("main: connection refused"),
            "{}",
            failed.1
        );
        assert!(failed.1.contains("Vertical: no server URL"), "{}", failed.1);
    }

    /// The `link` array's sender entries keep every key and value they had before receivers were
    /// added: a shell that only knows senders reads the same object.
    #[test]
    fn a_sender_link_entry_keeps_its_documented_keys() {
        let stats = ferrous_engine::SenderStats::default();
        stats.clients.store(2, Ordering::Relaxed);
        stats.frames_sent.store(900, Ordering::Relaxed);
        stats.frames_dropped.store(3, Ordering::Relaxed);
        stats.frames_skipped.store(4, Ordering::Relaxed);
        stats.frames_skipped_in_flight.store(3, Ordering::Relaxed);
        stats.frames_encode_shed.store(1, Ordering::Relaxed);
        stats.bytes_sent.store(5_000, Ordering::Relaxed);
        stats.kbps.store(6_000, Ordering::Relaxed);
        stats.quality.store(80, Ordering::Relaxed);

        let value = sender_link_json("To the stream PC".to_string(), 47_778, &stats);
        for key in [
            "name",
            "port",
            "clients",
            "frames_sent",
            "frames_dropped",
            "frames_skipped",
            "bytes_sent",
            "kbps",
            "quality",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        // L13: the split is published next to the total, so a shell can name which drop happened.
        assert_eq!(value["frames_skipped_in_flight"], 3);
        assert_eq!(value["frames_encode_shed"], 1);
        assert_eq!(value["name"], "To the stream PC");
        assert_eq!(value["port"], 47_778);
        assert_eq!(value["clients"], 2);
        assert_eq!(value["quality"], 80);
        assert!(value.get("role").is_none(), "a sender entry is unchanged");
        assert!(value.get("receiver_quality").is_none());
    }

    /// A receiver entry is additive: it carries the serialized `LinkQuality` unchanged, key by key,
    /// next to the live state keys.
    #[test]
    fn a_receiver_link_entry_carries_the_serialized_quality_window() {
        let quality = ferrous_engine::LinkQuality {
            jitter_ms_p95: 1.5,
            jitter_ms_std: 0.25,
            loss_permille: 7,
            late_permille: 9,
            decode_p50_ms: 3.0,
            decode_p95_ms: 4.0,
            decode_p99_ms: 12.0,
            reordered: 1,
            window_ms: 4_950.0,
            samples: 298,
            displayed: 297,
            decodes: 296,
        };
        let state = ferrous_engine::LinkReceiverState {
            connected: true,
            error: None,
            fps: 59.0,
            rtt_ms: 4,
            latency_ms: 31,
            kbps: 14_200,
            frames_dropped: 2,
            frames_late: 1,
            decode_errors: 0,
            ..Default::default()
        };
        let info = ferrous_engine::LinkReceiverQuality {
            id: 12,
            name: "Gaming PC".to_string(),
            sender: "10.0.0.2:47778".to_string(),
            state,
            quality,
        };
        let value = receiver_link_json(&info);
        assert_eq!(value["role"], "receiver");
        assert_eq!(value["name"], "Gaming PC");
        assert_eq!(value["source_id"], 12);
        assert_eq!(value["sender"], "10.0.0.2:47778");
        assert_eq!(value["connected"], serde_json::json!(true));
        assert_eq!(value["error"], serde_json::Value::Null);
        assert_eq!(value["fps"], serde_json::json!(59.0));
        assert_eq!(value["kbps"], 14_200);
        assert_eq!(value["rtt_ms"], 4);
        assert_eq!(value["latency_ms"], 31);
        assert_eq!(value["frames_dropped"], 2);
        assert_eq!(value["frames_late"], 1);
        assert_eq!(value["decode_errors"], 0);

        let serialized = serde_json::to_value(quality).unwrap();
        assert_eq!(value["receiver_quality"], serialized);
        for key in [
            "jitter_ms_p95",
            "jitter_ms_std",
            "loss_permille",
            "late_permille",
            "decode_p50_ms",
            "decode_p95_ms",
            "decode_p99_ms",
            "reordered",
            "window_ms",
            "samples",
            "displayed",
            "decodes",
        ] {
            assert!(
                value["receiver_quality"].get(key).is_some(),
                "receiver_quality is missing {key}"
            );
        }
    }

    /// A dead link is distinguishable from a healthy one in the JSON: `connected` is false and
    /// `error` carries the receiver's own message, next to the (still present) last quality window.
    /// This is the shape the Qt card's "reconnecting / error" state reads.
    #[test]
    fn a_disconnected_receiver_reports_its_error_next_to_the_last_window() {
        let info = ferrous_engine::LinkReceiverQuality {
            id: 7,
            name: "Laptop".to_string(),
            sender: "192.168.1.51:47778".to_string(),
            state: ferrous_engine::LinkReceiverState {
                connected: false,
                error: Some("connection refused".to_string()),
                ..Default::default()
            },
            quality: ferrous_engine::LinkQuality {
                samples: 300,
                ..Default::default()
            },
        };
        let value = receiver_link_json(&info);
        assert_eq!(value["connected"], serde_json::json!(false));
        assert!(
            value["error"].as_str().unwrap().contains("refused"),
            "{}",
            value["error"]
        );
        // The stale window is still there; the consumer must gate it on `connected`.
        assert_eq!(value["receiver_quality"]["samples"], 300);
        // No measurement yet: zero, not a fabricated number.
        assert_eq!(value["fps"], serde_json::json!(0.0));
        assert_eq!(value["rtt_ms"], 0);
    }

    /// Every value the egui Link dock draws, as `(entry, dotted key)`.
    ///
    /// One list on purpose: a dock row added without an FFI key fails
    /// [`every_link_dock_value_has_a_json_key`] instead of silently going unexported — that is the
    /// gap L12 is about. `sender.codec.*` is the one nested sender group (the dock's `name :port`
    /// header line); `gpu.*` is the process-wide object, not a `link` entry.
    const LINK_DOCK_KEYS: &[(&str, &str)] = &[
        // Summary table and the sender header.
        ("sender", "name"),
        ("sender", "port"),
        ("sender", "clients"),
        ("sender", "kbps"),
        ("sender", "frames_dropped"),
        ("sender", "frames_skipped"),
        ("sender", "codec.kind"),
        ("sender", "codec.full_chroma"),
        ("sender", "codec.width"),
        ("sender", "codec.height"),
        ("sender", "codec.fps"),
        // Quality row and the band behind it.
        ("sender", "quality"),
        ("sender", "quality_target"),
        ("sender", "quality_floor"),
        ("sender", "quality_down_steps"),
        ("sender", "quality_up_steps"),
        // Throughput row.
        ("sender", "estimate_kbps"),
        ("sender", "wire_kbps"),
        ("sender", "write_stall_ms"),
        // Backlog row.
        ("sender", "queue_bytes"),
        ("sender", "staged_bytes"),
        ("sender", "queue_budget_bytes"),
        ("sender", "queue_frames"),
        ("sender", "queue_bytes_max"),
        ("sender", "queue_cuts"),
        // Queue-bound row.
        ("sender", "kernel_sndbuf_bytes"),
        // Drop, orderer and static rows.
        ("sender", "frames_skipped_in_flight"),
        ("sender", "frames_encode_shed"),
        ("sender", "orderer_stalls"),
        ("sender", "frames_static_skipped"),
        // Receiver header and state chip.
        ("receiver", "name"),
        ("receiver", "sender"),
        ("receiver", "state"),
        ("receiver", "attempts"),
        ("receiver", "retry_in_ms"),
        ("receiver", "error"),
        // Hand-off row.
        ("receiver", "handoff_ms_p50"),
        ("receiver", "handoff_ms_p95"),
        ("receiver", "handoff_ms_max"),
        // Decode rows.
        ("receiver", "decode_errors"),
        ("receiver", "decode_backlog_drops"),
        // Audio-drop row.
        ("receiver", "audio_chunks_dropped"),
        ("receiver", "audio_samples_cut"),
        // Ring-memory row.
        ("receiver", "timeline_frames"),
        ("receiver", "timeline_bytes"),
        ("receiver", "timeline_cap"),
        // Orderer row.
        ("receiver", "orderer_stalls"),
        ("receiver", "orderer_stall_ms"),
        // Socket-receive row.
        ("receiver", "socket_recv_bytes"),
        // Dropped / idle / stale rows.
        ("receiver", "frames_dropped"),
        ("receiver", "frames_idle_skipped"),
        ("receiver", "stale_frame_polls"),
        // Connected and connect/reconnect rows.
        ("receiver", "connected"),
        ("receiver", "connected_secs"),
        ("receiver", "connect_ms"),
        ("receiver", "reconnect_ms"),
        ("receiver", "reconnects"),
        ("receiver", "unexpected_disconnects"),
        // The quality window the receiver card's numbers come from.
        ("receiver", "receiver_quality"),
        // The GPU-link state (C8/L9).
        ("gpu", "state"),
        ("gpu", "enabled"),
        ("gpu", "adapter_luid"),
        ("gpu", "receivers"),
        ("gpu", "cpu_requests"),
        ("gpu", "rearms"),
        ("gpu", "failures"),
        ("gpu", "consecutive_failures"),
        ("gpu", "last_error"),
        ("gpu", "slot_busy"),
        ("gpu", "on_gpu"),
        ("gpu", "in_memory"),
        ("gpu", "direct"),
        ("gpu", "copies"),
        ("gpu", "rebuilds"),
        ("gpu", "retry_in_ms"),
    ];

    fn dotted<'a>(value: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
        let mut at = value;
        for key in path.split('.') {
            at = at.get(key)?;
        }
        Some(at)
    }

    /// L12: the FFI JSON carries everything the egui Link dock draws (plus the process-wide GPU
    /// state). One list, so a dock row cannot silently stay unexported and a renamed/removed key
    /// fails here rather than in a shell months later.
    #[test]
    fn every_link_dock_value_has_a_json_key() {
        let stats = ferrous_engine::SenderStats::default();
        // 1 = JPEG: `codec()` returns Some only once the start facts are published, which is what a
        // running sender always has.
        stats.codec_kind.store(1, Ordering::Relaxed);
        stats.full_chroma.store(false, Ordering::Relaxed);
        stats.width.store(1_280, Ordering::Relaxed);
        stats.height.store(720, Ordering::Relaxed);
        stats.fps.store(60, Ordering::Relaxed);
        let sender = sender_link_json("Dock".to_string(), 47_778, &stats);

        let receiver = receiver_link_json(&ferrous_engine::LinkReceiverQuality {
            id: 1,
            name: "Gaming PC".to_string(),
            sender: "Dock".to_string(),
            state: ferrous_engine::LinkReceiverState::default(),
            quality: ferrous_engine::LinkQuality::default(),
        });
        let gpu = link_gpu_json(&ferrous_engine::LinkGpuState::default());

        for (entry, key) in LINK_DOCK_KEYS {
            let value = match *entry {
                "sender" => &sender,
                "receiver" => &receiver,
                "gpu" => &gpu,
                other => panic!("unknown dock entry {other:?}"),
            };
            assert!(
                dotted(value, key).is_some(),
                "{entry} entry is missing dock key {key}"
            );
        }
    }

    /// A bad id/name is an invalid argument; a link receiver that isn't running is an engine-state
    /// error. Both keep the message the engine's error carries.
    #[test]
    fn link_quality_errors_map_to_documented_codes() {
        use ferrous_engine::LinkQualityError;

        assert_eq!(
            link_quality_code(&LinkQualityError::UnknownSource("nobody".into())),
            FERROUS_E_INVALID
        );
        assert_eq!(
            link_quality_code(&LinkQualityError::NotALinkReceiver("Red".into())),
            FERROUS_E_INVALID
        );
        assert_eq!(
            link_quality_code(&LinkQualityError::NotRunning("Gaming PC".into())),
            FERROUS_E_ENGINE
        );
        assert!(LinkQualityError::NotRunning("Gaming PC".into())
            .to_string()
            .contains("not running"));
    }
}
