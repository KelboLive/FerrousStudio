//! An output's lifecycle: phase, state snapshots, stop reports and start cancellation.
//!
//! A shell needs more than "the stop was requested": it needs to know when the file/connection is
//! finalised, how many bytes were written, and whether the output stopped cleanly, failed or never
//! started. This module gives an output one event-driven state machine for that:
//!
//! * [`OutputHandle`] is a cheap clone of the output's live state. It survives the [`Output`] being
//!   stopped, so a caller can read the terminal [`StopReport`] after the finaliser finished.
//! * [`OutputHandle::events`] is a small bounded channel of [`OutputEvent`]s, pushed on each
//!   transition. Nothing samples a clock or a file while no output is active, and a reader that
//!   never polls simply gets the latest state from [`OutputHandle::state`].
//! * [`StartCancel`] aborts a start that is still preparing, so a stop accepted during `Starting`
//!   cannot leave a thread, a partially written file or a muxer behind.
//!
//! [`Output`]: crate::Output

use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;

use crate::{OutputFailure, OutputStats, Target};

/// How many transitions the event channel holds. A life has at most `Running`, `Stopping` and one
/// terminal event, so this never fills; a reader that never polls loses nothing that matters
/// (the terminal state also lives in [`OutputHandle::state`]).
const EVENTS: usize = 16;

/// Where an output is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OutputPhase {
    /// The output is preparing (a start was accepted, nothing is being written yet).
    Starting,
    /// Frames/packets are reaching the muxer.
    Running,
    /// A stop is finalising the file/connection.
    Stopping,
    /// The output ended cleanly and its file/connection is closed.
    #[default]
    Stopped,
    /// The output ended because of a failure.
    Failed,
    /// The start produced nothing: it was cancelled, or stopped before its first frame reached the
    /// muxer.
    Cancelled,
}

impl OutputPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether nothing more can happen to this output without a new start.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Stopped | Self::Failed | Self::Cancelled)
    }

    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Starting,
            1 => Self::Running,
            2 => Self::Stopping,
            4 => Self::Failed,
            5 => Self::Cancelled,
            _ => Self::Stopped,
        }
    }
}

impl fmt::Display for OutputPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The terminal status of a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopStatus {
    /// FFmpeg flushed and exited; the file/connection is finalised.
    Stopped,
    /// The finalise failed, or a failure was recorded before the stop.
    StoppedWithError,
    /// Nothing reached the muxer: the start was cancelled, or the output was stopped before its
    /// first frame was written. There is no file content to report.
    Cancelled,
}

impl StopStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::StoppedWithError => "stopped-with-error",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn phase(self) -> OutputPhase {
        match self {
            Self::Stopped => OutputPhase::Stopped,
            Self::StoppedWithError => OutputPhase::Failed,
            Self::Cancelled => OutputPhase::Cancelled,
        }
    }
}

impl fmt::Display for StopStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a stop finally did: the terminal status, the final byte count and why it failed.
///
/// Produced by [`Output::stop_report`](crate::Output::stop_report). Calling the stop twice returns
/// the same report: the second call only reads the cached result and does not touch FFmpeg.
#[derive(Clone, Debug)]
pub struct StopReport {
    pub status: StopStatus,
    /// Final bytes of the output: the recording's size on disk, the replay directory's total, or
    /// FFmpeg's last muxed byte count for a stream. 0 when nothing was written.
    pub bytes_written: u64,
    /// Bytes handed to FFmpeg (video/audio raw or compressed). Kept for comparison with
    /// [`bytes_written`](Self::bytes_written); it is the input side, not the output size.
    pub bytes_piped: u64,
    pub frames_written: u64,
    pub elapsed: Duration,
    /// A/V drift at the stop, in milliseconds: the video timeline the muxer received (last minus
    /// first display PTS, or written frames for raw video) minus the audio samples written divided
    /// by 48 kHz. Positive means video runs ahead of audio. `None` when there was no audio (or no
    /// video), so a video-only output cannot report a meaningless drift.
    pub drift_ms: Option<f32>,
    /// Audio chunks the mixer had to discard for this output because it could not consume them in
    /// time (a subscriber queue more than ~2 s behind). The file's timeline stays correct — the
    /// missing span is silence (`aresample=async=1`) — so this is the only signal that the output
    /// fell behind; a healthy recording reports 0.
    pub audio_chunks_dropped: u64,
    /// The finalise error, or the first failure that took the output down.
    pub error: Option<String>,
}

impl StopReport {
    /// Whether the output ended cleanly (a cancelled start counts as "nothing was left behind").
    pub fn is_ok(&self) -> bool {
        matches!(self.status, StopStatus::Stopped | StopStatus::Cancelled)
    }

    pub fn phase(&self) -> OutputPhase {
        self.status.phase()
    }

    /// The `anyhow` shape [`Output::stop`](crate::Output::stop) has always returned: `Err` only
    /// for a failed finalise, carrying its message.
    pub fn result(&self) -> anyhow::Result<()> {
        if self.is_ok() {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "{}",
                self.error.as_deref().unwrap_or("the output failed")
            ))
        }
    }
}

/// One lifecycle transition, as pushed on [`OutputHandle::events`].
#[derive(Clone, Debug)]
pub struct OutputEvent {
    pub phase: OutputPhase,
    /// The muxer's monotonic byte count at the transition (final bytes in a terminal event).
    pub bytes_written: u64,
    /// Present on a terminal event: the full stop report, bytes and error included.
    pub stop: Option<StopReport>,
}

/// What the replay buffer currently holds. Only a [`Target::Replay`] output has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayBuffer {
    /// Segment length the buffer was configured with.
    pub segment_secs: u32,
    /// Segments the ring keeps (`Target::Replay::count`).
    pub segments_retained: u32,
    /// Segments on disk right now (closed plus the one being written).
    pub segments: u32,
    /// Total bytes of those segments.
    pub bytes: u64,
    /// Whole seconds of history the segments hold (`segments * segment_secs`).
    pub seconds: u32,
}

/// A consistent reading of one output: what it is doing and what it has written.
#[derive(Clone, Debug, Default)]
pub struct OutputState {
    pub phase: OutputPhase,
    /// Bytes the muxer has produced (FFmpeg's `size=`, monotonic). This is the figure a shell
    /// should show as "written"; it is 0 until FFmpeg's first progress line.
    pub bytes_written: u64,
    /// Monotonic bytes handed to FFmpeg's input (raw BGRA/YUV or compressed packets).
    pub bytes_piped: u64,
    pub frames_written: u64,
    pub bitrate_kbps: f32,
    pub speed: f32,
    /// Audio chunks the mixer discarded for this output (see [`StopReport::audio_chunks_dropped`]).
    pub audio_chunks_dropped: u64,
    /// The replay ring's contents, for a replay output.
    pub replay: Option<ReplayBuffer>,
    /// The first failure, while it is known.
    pub error: Option<OutputFailure>,
    /// The terminal report once a stop finished.
    pub stop: Option<StopReport>,
}

/// A start's cancellation token.
///
/// Hand the same token to a start and to the control path that accepts a stop: the start checks it
/// before it spends time preparing and again after it spawns FFmpeg, so a cancelled start kills the
/// muxer and removes the partial file instead of leaving one behind. Clones share the flag;
/// cancellation is idempotent and safe from any thread.
#[derive(Clone, Debug, Default)]
pub struct StartCancel {
    cancelled: Arc<AtomicBool>,
}

impl StartCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. Idempotent and safe from any thread.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// The shared, cheaply-cloneable half of an output: phase, event channel and terminal report.
pub(crate) struct Lifecycle {
    phase: AtomicU8,
    stop: Mutex<Option<StopReport>>,
    events: (Sender<OutputEvent>, Receiver<OutputEvent>),
}

impl Lifecycle {
    fn new() -> Self {
        let (tx, rx) = crossbeam_channel::bounded(EVENTS);
        Self {
            phase: AtomicU8::new(OutputPhase::Starting as u8),
            stop: Mutex::new(None),
            events: (tx, rx),
        }
    }

    fn phase(&self) -> OutputPhase {
        OutputPhase::from_u8(self.phase.load(Ordering::Acquire))
    }

    fn stop_report(&self) -> Option<StopReport> {
        self.stop.lock().clone()
    }

    fn emit(&self, phase: OutputPhase, bytes_written: u64, stop: Option<StopReport>) {
        self.phase.store(phase as u8, Ordering::Release);
        // `try_send` on a bounded channel: a reader that never polls cannot make this grow, and the
        // terminal state is also kept in `stop`, so dropping an event here loses nothing.
        let _ = self.events.0.try_send(OutputEvent {
            phase,
            bytes_written,
            stop,
        });
    }
}

/// A cheap handle to an output's lifecycle. Cloning it does not clone the output.
///
/// Read [`state`](Self::state) for a snapshot, or hold [`events`](Self::events) to observe
/// transitions. Both keep working after the [`Output`](crate::Output) itself was stopped and
/// dropped, which is where the final [`StopReport`] lives.
#[derive(Clone)]
pub struct OutputHandle {
    stats: Arc<OutputStats>,
    life: Arc<Lifecycle>,
    target: Target,
    started: Instant,
}

impl OutputHandle {
    pub(crate) fn new(stats: Arc<OutputStats>, target: Target, started: Instant) -> Self {
        Self {
            stats,
            life: Arc::new(Lifecycle::new()),
            target,
            started,
        }
    }

    /// Marks the output as started: it now writes to its muxer. Called on the first successful
    /// write, so a stop before any frame reports `cancelled` rather than `stopped`.
    pub(crate) fn started(&self) {
        if self.life.phase() == OutputPhase::Starting {
            self.life
                .emit(OutputPhase::Running, self.stats.muxer_bytes(), None);
        }
    }

    /// A stop began finalising.
    pub(crate) fn stopping(&self) {
        if !self.life.phase().is_terminal() {
            self.life
                .emit(OutputPhase::Stopping, self.stats.muxer_bytes(), None);
        }
    }

    /// A failure was recorded by a writer thread.
    pub(crate) fn failed(&self) {
        if !self.life.phase().is_terminal() {
            self.life
                .emit(OutputPhase::Failed, self.stats.muxer_bytes(), None);
        }
    }

    /// FFmpeg exited on its own without a failure (nothing asked it to stop).
    pub(crate) fn stopped(&self) {
        if !self.life.phase().is_terminal() {
            self.life
                .emit(OutputPhase::Stopped, self.stats.muxer_bytes(), None);
        }
    }

    /// A stop finished: cache the report and publish the terminal event. Also the idempotency
    /// point: a later stop returns the same report without doing any work.
    pub(crate) fn finished(&self, report: &StopReport) {
        *self.life.stop.lock() = Some(report.clone());
        self.life
            .emit(report.phase(), report.bytes_written, Some(report.clone()));
    }

    /// The terminal report once a stop finished, or `None` while the output still runs.
    pub fn stop_report(&self) -> Option<StopReport> {
        self.life.stop_report()
    }

    /// The output's phase, taking a recorded failure and a finished stop into account.
    pub fn phase(&self) -> OutputPhase {
        match (&self.life.stop_report(), self.stats.failure()) {
            (Some(report), _) => report.phase(),
            (None, Some(_)) => OutputPhase::Failed,
            (None, None) => self.life.phase(),
        }
    }

    /// A snapshot of the output's phase and counters.
    pub fn state(&self) -> OutputState {
        let stop = self.life.stop_report();
        let error = self.stats.failure();
        let phase = match (&stop, &error) {
            (Some(report), _) => report.phase(),
            (None, Some(_)) => OutputPhase::Failed,
            (None, None) => self.life.phase(),
        };
        OutputState {
            phase,
            bytes_written: stop
                .as_ref()
                .map(|r| r.bytes_written)
                .unwrap_or_else(|| self.stats.muxer_bytes()),
            bytes_piped: self.stats.bytes_piped.load(Ordering::Relaxed),
            frames_written: self.stats.frames_written.load(Ordering::Relaxed),
            bitrate_kbps: self.stats.bitrate_kbps(),
            speed: self.stats.speed(),
            audio_chunks_dropped: self.stats.audio_chunks_dropped.load(Ordering::Relaxed),
            replay: self.replay(),
            error,
            stop,
        }
    }

    /// The replay ring's current contents, or `None` for a file/stream output.
    ///
    /// Reads the segment directory on demand: this is called by a status snapshot, never by a
    /// timer, so an idle engine does no I/O. The directory holds a handful of small entries.
    pub fn replay(&self) -> Option<ReplayBuffer> {
        let Target::Replay {
            dir,
            segment_secs,
            count,
        } = &self.target
        else {
            return None;
        };
        let (segments, bytes) = replay_usage(dir);
        Some(ReplayBuffer {
            segment_secs: *segment_secs,
            segments_retained: *count,
            segments,
            bytes,
            seconds: segments.saturating_mul(*segment_secs),
        })
    }

    /// Bytes the output finally produced: the file size on disk, the replay directory's total or
    /// the stream's last muxed count. Only meaningful once a stop finished; while running,
    /// [`state().bytes_written`](OutputState::bytes_written) is the live counter.
    pub(crate) fn final_bytes(&self) -> u64 {
        let muxed = self.stats.muxer_bytes();
        let bytes = match &self.target {
            // The file's own length is exact; FFmpeg's `size=` is only as precise as its last
            // progress line (KiB, about a second stale), so it is only the fallback.
            Target::File { path, .. } => std::fs::metadata(path)
                .map(|m| m.len())
                .ok()
                .filter(|len| *len > 0)
                .unwrap_or(muxed),
            Target::Replay { .. } => self
                .replay()
                .map(|r| r.bytes)
                .filter(|bytes| *bytes > 0)
                .unwrap_or(muxed),
            Target::Stream { .. } => muxed,
        };
        if bytes > 0 {
            bytes
        } else {
            self.stats.bytes_piped.load(Ordering::Relaxed)
        }
    }

    /// A receiver of lifecycle transitions. Cloning the receiver shares the channel.
    pub fn events(&self) -> Receiver<OutputEvent> {
        self.life.events.1.clone()
    }

    /// How long the output has been alive (including its finalise).
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// `(segments, bytes)` currently in a replay directory. Missing/racing entries are skipped.
fn replay_usage(dir: &Path) -> (u32, u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut segments = 0u32;
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "ts") {
            segments += 1;
            bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
        }
    }
    (segments, bytes)
}
