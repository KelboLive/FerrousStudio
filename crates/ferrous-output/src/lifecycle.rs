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
    /// Lowercase name for this phase.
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
    /// Lowercase name for this stop status.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::StoppedWithError => "stopped-with-error",
            Self::Cancelled => "cancelled",
        }
    }

    /// Lifecycle phase this stop status corresponds to.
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

/// How a stop ended, in the terms a user needs: a clean stop, a valid file that has holes, a failed
/// finalise, or nothing written at all.
///
/// [`StopStatus`] stays the three *lifecycle* states (and the shell's contract for them);
/// `StopOutcome` is the honest classification of the same stop. The one it adds is
/// [`Self::StoppedWithGaps`]: FFmpeg finalised the file, so it is valid and must not be deleted,
/// but encoded packets were lost to a muxer that could not keep up — the recording has a gap and
/// saying "stopped" would be a lie. It is deliberately neither [`Self::Stopped`] (nothing was lost)
/// nor [`Self::StoppedWithError`] (the output failed; nothing retries a gap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    /// Every packet reached the muxer and FFmpeg finalised cleanly.
    Stopped,
    /// The file/connection is valid, but encoded packets were lost on the way to the muxer: the
    /// output is complete in the container's terms and has a gap in its video. See
    /// [`StopReport::packets_dropped`].
    StoppedWithGaps,
    /// The finalise failed, or a failure was recorded before the stop.
    StoppedWithError,
    /// Nothing reached the muxer (a cancelled start).
    Cancelled,
}

impl StopOutcome {
    /// Lowercase name for this stop outcome.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::StoppedWithGaps => "stopped-with-gaps",
            Self::StoppedWithError => "stopped-with-error",
            Self::Cancelled => "cancelled",
        }
    }

    /// The lifecycle phase this outcome maps to. A gapped file is still a stopped output (it is
    /// valid and nothing is retried); the gap itself is what [`Self::as_str`] reports.
    pub fn phase(self) -> OutputPhase {
        match self {
            Self::Stopped | Self::StoppedWithGaps => OutputPhase::Stopped,
            Self::StoppedWithError => OutputPhase::Failed,
            Self::Cancelled => OutputPhase::Cancelled,
        }
    }
}

impl fmt::Display for StopOutcome {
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
    /// Compressed packets the output's zero-copy consumer dropped because the muxer could not keep
    /// up (E4). The file is valid but the missing packets are not replaced: its video has a gap from
    /// each loss until the next keyframe. 0 for an FFmpeg-encoded output and for a clean run. This
    /// is a **different** failure from the low-space guard, which stops the output with a `disk`
    /// error before the volume is full; see [`StopReport::gap_note`].
    pub packets_dropped: u64,
    /// The user-facing sentence for a stop with holes, or `None` when nothing was lost. Built at
    /// stop time because it names the resource that could not keep up (the disk for a file or
    /// replay ring, the network for a stream).
    pub gap_note: Option<String>,
    /// The finalise error, or the first failure that took the output down.
    pub error: Option<String>,
}

impl StopReport {
    /// Whether the output ended cleanly (a cancelled start counts as "nothing was left behind").
    ///
    /// A gapped stop is **ok**: FFmpeg finalised the file, it is valid, and nothing retries it. The
    /// gap is surfaced separately by [`Self::outcome`] and [`Self::gap_note`].
    pub fn is_ok(&self) -> bool {
        matches!(self.status, StopStatus::Stopped | StopStatus::Cancelled)
    }

    /// Lifecycle phase for this stop report.
    pub fn phase(&self) -> OutputPhase {
        self.status.phase()
    }

    /// The stop's honest classification, including [`StopOutcome::StoppedWithGaps`]: a valid file
    /// that lost encoded packets is not reported as a clean stop.
    pub fn outcome(&self) -> StopOutcome {
        match self.status {
            StopStatus::Stopped if self.packets_dropped > 0 => StopOutcome::StoppedWithGaps,
            StopStatus::Stopped => StopOutcome::Stopped,
            StopStatus::StoppedWithError => StopOutcome::StoppedWithError,
            StopStatus::Cancelled => StopOutcome::Cancelled,
        }
    }

    /// Whether this stop left a valid file/stream with holes in it.
    pub fn has_gaps(&self) -> bool {
        self.outcome() == StopOutcome::StoppedWithGaps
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

/// The sentence a stop with holes carries in its report, its log line and its event (E4).
///
/// `lost` encoded packets were dropped on the way to the muxer; `target` says what could not keep
/// up — a file or replay ring writes to a **disk**, a live stream sends over the **network**. The
/// closing clause says what that means for the output: the file is valid but has a gap (the packets
/// are gone, not replaced), or the stream lost pictures.
///
/// This is deliberately distinct from the low-space stop (`LOW_SPACE_FLOOR` in the output crate):
/// that one *fails* the output with a `disk` error while the volume still has room to finalise the
/// trailer (`stopped-with-error`, nothing retried). Here the muxer was simply too slow for what it
/// was given, so the file is kept — never truncated, never deleted — and only its video has a gap.
pub fn gap_note_for(target: &Target, lost: u64) -> String {
    let (noun, closing) = match target {
        Target::Stream { .. } => ("network", "the stream lost pictures"),
        Target::File { .. } | Target::Replay { .. } => ("disk", "the file is valid but has a gap"),
    };
    let (packet, was) = if lost == 1 {
        ("packet", "was")
    } else {
        ("packets", "were")
    };
    format!("the {noun} could not keep up: {lost} encoded {packet} {was} lost, so {closing}")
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
    /// Compressed packets the output's consumer dropped because the muxer could not keep up (see
    /// [`StopReport::packets_dropped`]). Non-zero while running means the file (or stream) is
    /// already losing pictures.
    pub packets_dropped: u64,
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
    /// Creates an uncanceled start-cancellation token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation. Idempotent and safe from any thread.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// How long a replay ring's directory reading is reused by the display path.
///
/// A status snapshot may be read every frame (the multiview dock does), while the ring's contents
/// change once per segment (seconds). Two seconds matches the output's own low-space poll
/// (`LOW_SPACE_POLL` in `lib.rs`), so the ring is inspected at the cadence the output already uses
/// for the disk: at most one `read_dir` per 2 s per replay output, rather than one per status call.
pub(crate) const REPLAY_USAGE_REFRESH: Duration = Duration::from_secs(2);

/// The last reading of a [`Target::Replay`] directory, and when it was taken.
#[derive(Default)]
struct ReplayUsageCache {
    /// `None` until the first read, and again after a stop: both make the next read fresh.
    at: Option<Instant>,
    segments: u32,
    bytes: u64,
}

/// The shared, cheaply-cloneable half of an output: phase, event channel and terminal report.
pub(crate) struct Lifecycle {
    phase: AtomicU8,
    stop: Mutex<Option<StopReport>>,
    events: (Sender<OutputEvent>, Receiver<OutputEvent>),
    /// The replay ring's last directory reading (see `REPLAY_USAGE_REFRESH`). Only a
    /// [`Target::Replay`] output ever fills it.
    replay: Mutex<ReplayUsageCache>,
}

impl Lifecycle {
    fn new() -> Self {
        let (tx, rx) = crossbeam_channel::bounded(EVENTS);
        Self {
            phase: AtomicU8::new(OutputPhase::Starting as u8),
            stop: Mutex::new(None),
            events: (tx, rx),
            replay: Mutex::new(ReplayUsageCache::default()),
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

    /// The replay ring's contents from the cache, refreshed at most once per
    /// `REPLAY_USAGE_REFRESH`. This is what a status snapshot reads: it never walks the directory
    /// on every call, only on the first call after the interval.
    fn replay_usage(&self, dir: &Path) -> (u32, u64) {
        self.replay_usage_with(dir, false)
    }

    /// A fresh reading for a decision rather than a display (the terminal report's byte count).
    /// The reading replaces the cached one, so a later status shows what the decision saw.
    fn replay_usage_fresh(&self, dir: &Path) -> (u32, u64) {
        self.replay_usage_with(dir, true)
    }

    fn replay_usage_with(&self, dir: &Path, fresh: bool) -> (u32, u64) {
        let mut cache = self.replay.lock();
        let stale = fresh
            || cache
                .at
                .is_none_or(|at| at.elapsed() >= REPLAY_USAGE_REFRESH);
        if stale {
            let (segments, bytes) = replay_usage(dir);
            *cache = ReplayUsageCache {
                at: Some(Instant::now()),
                segments,
                bytes,
            };
        }
        (cache.segments, cache.bytes)
    }

    /// A stopped ring is closed and final: drop the reading so a post-stop snapshot reads again
    /// instead of serving the last pre-stop figure as if it were now.
    fn clear_replay_usage(&self) {
        *self.replay.lock() = ReplayUsageCache::default();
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
        // The ring is final now (and may already be gone): never serve the pre-stop reading again.
        self.life.clear_replay_usage();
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
            packets_dropped: self.stats.packets_dropped.load(Ordering::Relaxed),
            replay: self.replay(),
            error,
            stop,
        }
    }

    /// The replay ring's current contents, or `None` for a file/stream output.
    ///
    /// **Cached for display.** The directory is read at most once per `REPLAY_USAGE_REFRESH`
    /// (2 s) and the cached reading is served in between, so a status snapshot read every frame does
    /// not walk the ring. A decision that needs the exact figure (the terminal report) goes through
    /// `final_bytes`, which reads fresh. The first call, and the first after a stop, read from disk.
    pub fn replay(&self) -> Option<ReplayBuffer> {
        let Target::Replay {
            dir,
            segment_secs,
            count,
        } = &self.target
        else {
            return None;
        };
        let (segments, bytes) = self.life.replay_usage(dir);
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
            // The ring's total is a decision (the report's final bytes), not a display: read it now,
            // and leave that reading in the cache so a later status agrees with the report.
            Target::Replay { dir, .. } => {
                let (_, bytes) = self.life.replay_usage_fresh(dir);
                if bytes > 0 {
                    bytes
                } else {
                    muxed
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn replay_handle(dir: &Path) -> OutputHandle {
        OutputHandle::new(
            Arc::new(OutputStats::default()),
            Target::Replay {
                dir: dir.to_path_buf(),
                segment_secs: 1,
                count: 4,
            },
            Instant::now(),
        )
    }

    fn ring(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferrous-replay-cache-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_status_read_does_not_touch_the_directory_when_the_cache_is_warm() {
        let dir = ring("warm");
        std::fs::write(dir.join("seg000.ts"), vec![0u8; 4096]).unwrap();
        let h = replay_handle(&dir);
        let first = h.replay().expect("a replay ring");
        assert_eq!((first.segments, first.bytes), (1, 4096));
        // Deleted under it: an uncached read would report 0 files and 0 bytes.
        std::fs::remove_dir_all(&dir).unwrap();
        let second = h.replay().expect("a replay ring");
        assert_eq!(
            (second.segments, second.bytes),
            (1, 4096),
            "the cached reading is served"
        );
        assert_eq!(
            h.state().replay.expect("a replay ring").bytes,
            4096,
            "state() uses the cache too"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_reading_is_re_taken_once_the_interval_has_passed() {
        let dir = ring("expiry");
        std::fs::write(dir.join("seg000.ts"), vec![0u8; 4096]).unwrap();
        let h = replay_handle(&dir);
        assert_eq!(h.replay().expect("a replay ring").segments, 1);
        std::fs::write(dir.join("seg001.ts"), vec![0u8; 2048]).unwrap();
        assert_eq!(
            h.replay().expect("a replay ring").segments,
            1,
            "inside the window the cache is served"
        );
        // Expire the cache without sleeping out the whole interval.
        h.life.replay.lock().at = Some(
            Instant::now()
                .checked_sub(REPLAY_USAGE_REFRESH + Duration::from_millis(1))
                .expect("now is past the refresh interval"),
        );
        let held = h.replay().expect("a replay ring");
        assert_eq!((held.segments, held.bytes), (2, 6144));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_terminal_byte_count_reads_the_ring_fresh() {
        let dir = ring("fresh");
        std::fs::write(dir.join("seg000.ts"), vec![0u8; 4096]).unwrap();
        let h = replay_handle(&dir);
        assert_eq!(h.replay().expect("a replay ring").bytes, 4096);
        std::fs::write(dir.join("seg001.ts"), vec![0u8; 2048]).unwrap();
        assert_eq!(
            h.final_bytes(),
            6144,
            "a decision must not use the display cache"
        );
        // The decision's reading is what a later status sees.
        assert_eq!(h.replay().expect("a replay ring").bytes, 6144);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
