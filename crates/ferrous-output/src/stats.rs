//! Output statistics: frames, bytes, and performance metrics for recording and streaming.
//!
//! This file tracks output statistics (frames written, bytes written, timing)
//! and provides metrics for the UI and logging. Agents working on output
//! monitoring or performance reporting should read this first.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// No first picture yet.
const NO_OFFSET: i64 = i64::MIN;

use parking_lot::Mutex;

/// Packet→mux latency samples kept for p50/p95. A power of two: the ring index is a mask.
const MUX_WAIT_SAMPLES: usize = 512;

/// Smoothing weight of the encode-submission average: ~10 frames to converge, the same constant the
/// engine uses for the render-time EMA. One float multiply-add per frame.
const ENCODE_EMA: f32 = 0.1;

/// Why an output stopped, so the engine can decide whether a retry is plausible.
///
/// This is deliberately a classification only: retry counts, backoff and "stop vs restart"
/// policy belong to the engine (see `docs/PLUGIN-ISOLATION.md` M3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    /// The encoder/GPU device is gone, busy or unavailable.
    Device,
    /// The GPU's **concurrent encode-session limit** is in the way (the driver reports it as
    /// out-of-memory). Distinct from [`Self::Device`] because nothing is broken and a retry can
    /// only make it worse: the fix is to run fewer outputs at once.
    SessionLimit,
    /// The ingest endpoint, socket or connection failed.
    Network,
    /// The recording/replay path cannot be written (space, permissions, missing directory).
    Disk,
    /// The encoder or muxer rejected the stream/settings (codec, parameters, initialisation).
    Encoder,
    /// No usable clue in the message.
    Unknown,
}

impl FailureClass {
    /// Lowercase name for this failure class.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::SessionLimit => "session-limit",
            Self::Network => "network",
            Self::Disk => "disk",
            Self::Encoder => "encoder",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for FailureClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The first failure an output recorded, with its class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputFailure {
    pub class: FailureClass,
    pub message: String,
}

/// Live numbers for the status bar, updated from FFmpeg's progress output.
pub struct OutputStats {
    pub running: AtomicBool,
    pub frames_written: AtomicU64,
    /// Frames the encoder couldn't keep up with ("skipped frames" in OBS).
    pub frames_skipped: AtomicU64,
    /// Bytes of video handed to FFmpeg.
    pub bytes_piped: AtomicU64,
    /// Bytes the muxer has produced, from FFmpeg's `size=` progress field. Monotonic; 0 until
    /// FFmpeg prints its first progress line. For a stream this is what actually went out on the
    /// wire; for a file it is the container size (within one progress period of the final size).
    muxer_bytes: AtomicU64,
    /// Display PTS (frame index) of the first and last compressed packet written; `u64::MAX` until
    /// the first packet. Used for the A/V drift at stop (see [`Self::av_drift_ms`]).
    first_video_pts: AtomicU64,
    last_video_pts: AtomicU64,
    /// Sample frames (per channel) of the first audio track actually written to FFmpeg. 48 kHz, so
    /// this is also the muxed audio position in 1/48000 s.
    audio_frames: AtomicU64,
    /// Wall-clock span of the video the muxer received, in microseconds: the time from the first
    /// frame written to the last. Raw frames carry no timestamp of their own (FFmpeg dates them by
    /// wall clock), so the span *is* the video timeline, and a gap is part of it; `frames / fps`
    /// would report a stalled output as short instead. 0 until the second frame.
    video_span_us: AtomicU64,
    /// When the first video frame was written, in microseconds since the output started. The audio
    /// writer uses it to start its own timeline at the picture's first frame (FFmpeg opens the
    /// audio input only after it has probed the video, so the sound would otherwise start late).
    first_video_offset_us: AtomicI64,
    /// When the sound was told to end.
    sound_ended: OnceLock<Instant>,
    /// True while the video writer is inside a blocking `write` to FFmpeg. The stall watchdog reads
    /// it together with `last_write_us` to tell "idle" from "stuck": a live stream whose write has
    /// not completed for [`crate::STALL_BOUND`] is a dead connection, not a slow one.
    pub(crate) write_in_flight: AtomicBool,
    /// Microseconds since the output started at the last successful video write.
    pub(crate) last_write_us: AtomicU64,
    /// Chunks the mixer discarded for this output because its subscriber queue was full (see
    /// [`crate::AudioFeed`]). Non-zero means the output could not consume audio fast enough; the
    /// file keeps time (the gap becomes silence), so this counter is the only evidence of it.
    pub audio_chunks_dropped: AtomicU64,
    /// Compressed packets the zero-copy encoder produced for this output but the output's packet
    /// consumer dropped because the muxer could not keep up (E4 in
    /// `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`). For a file that is the disk (a slow volume, an
    /// antivirus scan); for a live stream it is the link. Unlike the audio counter the missing
    /// packets are **not** replaced: a file with a non-zero count is valid but has a gap. 0 for an
    /// FFmpeg-encoded output (FFmpeg owns its queue) and for a clean run. Written by the engine's
    /// packet drain from `ferrous_nvenc::share::Consumer::dropped`, never by this crate's writers.
    pub packets_dropped: AtomicU64,
    bitrate_kbps_bits: AtomicU32,
    speed_bits: AtomicU32,
    error: Mutex<Option<String>>,
    /// Classified only when the first error is recorded, so a later FFmpeg line cannot change it.
    failure_class: Mutex<Option<FailureClass>>,
    /// Last non-progress line FFmpeg printed.
    last_line: Mutex<String>,
    /// Stream keys to hide from FFmpeg's own messages (it often prints the full URL when a connection fails).
    secrets: Mutex<Vec<String>>,
    /// Packet ready (handed to the output) → mux write (FFmpeg pipe accepted it). Fixed-size ring,
    /// written with plain atomics so the per-packet path does not allocate.
    mux_wait_us: [AtomicU64; MUX_WAIT_SAMPLES],
    mux_wait_head: AtomicU64,
    mux_wait_count: AtomicU64,
    mux_wait_total_us: AtomicU64,
    mux_wait_max_us: AtomicU64,
    /// Keyframe control calls and how many reached an external (NVENC) encoder.
    pub(crate) keyframe_requests: AtomicU64,
    pub(crate) keyframes_forwarded: AtomicU64,
    /// Encode submission time of one frame, EMA-smoothed (see [`Self::record_encode_submit`]).
    /// `encode_ms_bits` is the bits of the average; `encode_samples` is the guard that separates
    /// "never timed" from a real 0 ms, so the readout can print a dash instead of a fake zero.
    encode_ms_bits: AtomicU32,
    encode_samples: AtomicU64,
}

impl Default for OutputStats {
    fn default() -> Self {
        Self {
            running: AtomicBool::new(false),
            frames_written: AtomicU64::new(0),
            frames_skipped: AtomicU64::new(0),
            bytes_piped: AtomicU64::new(0),
            muxer_bytes: AtomicU64::new(0),
            first_video_pts: AtomicU64::new(u64::MAX),
            last_video_pts: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            video_span_us: AtomicU64::new(0),
            first_video_offset_us: AtomicI64::new(NO_OFFSET),
            sound_ended: OnceLock::new(),
            write_in_flight: AtomicBool::new(false),
            last_write_us: AtomicU64::new(0),
            audio_chunks_dropped: AtomicU64::new(0),
            packets_dropped: AtomicU64::new(0),
            bitrate_kbps_bits: AtomicU32::new(0),
            speed_bits: AtomicU32::new(0),
            error: Mutex::new(None),
            failure_class: Mutex::new(None),
            last_line: Mutex::new(String::new()),
            secrets: Mutex::new(Vec::new()),
            mux_wait_us: std::array::from_fn(|_| AtomicU64::new(0)),
            mux_wait_head: AtomicU64::new(0),
            mux_wait_count: AtomicU64::new(0),
            mux_wait_total_us: AtomicU64::new(0),
            mux_wait_max_us: AtomicU64::new(0),
            keyframe_requests: AtomicU64::new(0),
            keyframes_forwarded: AtomicU64::new(0),
            encode_ms_bits: AtomicU32::new(0),
            encode_samples: AtomicU64::new(0),
        }
    }
}

impl OutputStats {
    /// Sets the secrets (stream keys) that must never reach the log or the UI.
    pub(crate) fn set_secrets(&self, secrets: Vec<String>) {
        *self.secrets.lock() = secrets;
    }

    /// `line` with every known secret replaced.
    pub(crate) fn scrub(&self, line: &str) -> String {
        let mut out = line.to_string();
        for s in self.secrets.lock().iter() {
            if !s.is_empty() && out.contains(s.as_str()) {
                out = out.replace(s.as_str(), "****");
            }
        }
        out
    }

    /// Current output bitrate in kbps.
    pub fn bitrate_kbps(&self) -> f32 {
        f32::from_bits(self.bitrate_kbps_bits.load(Ordering::Relaxed))
    }

    /// Bytes the muxer has produced so far (FFmpeg's `size=`), monotonic.
    ///
    /// This is the shell's "bytes written": for a stream it is what went out, for a file it is the
    /// container size. It stays 0 until FFmpeg's first progress line (about a second), so a caller
    /// that needs the exact final size should read a [`StopReport`](crate::StopReport) instead.
    pub fn muxer_bytes(&self) -> u64 {
        self.muxer_bytes.load(Ordering::Relaxed)
    }

    /// Records one compressed packet's display PTS (a frame index, see `es_mux`). The first and the
    /// highest are kept, which is the display span regardless of decode order (B-frames).
    pub(crate) fn record_video_pts(&self, pts: u64) {
        self.first_video_pts.fetch_min(pts, Ordering::Relaxed);
        self.last_video_pts.fetch_max(pts, Ordering::Relaxed);
    }

    /// Records how long ago the video timeline started, at the point a frame was written. The
    /// writer calls this with the same `Instant` base for every frame, so the last stored value is
    /// the wall-clock span the muxer received (a stalled stretch is included, as it should be).
    pub(crate) fn record_video_span(&self, span: Duration) {
        let us = span.as_micros().min(u128::from(u64::MAX)) as u64;
        self.video_span_us.fetch_max(us, Ordering::Relaxed);
    }

    /// Records the moment the first picture stands for: when it was taken (compressed packets), or
    /// when FFmpeg stamped it (raw frames). That is where the file's video begins, so it is where
    /// its sound has to begin. Only the first call counts.
    pub(crate) fn record_first_video(&self, at: Instant, started: Instant) {
        // Negative when the picture was taken before the muxer was up, which is the usual case for
        // the GPU encoder: its session opens first.
        let us = match at.checked_duration_since(started) {
            Some(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX),
            None => -i64::try_from(started.duration_since(at).as_micros()).unwrap_or(i64::MAX),
        };
        let _ = self.first_video_offset_us.compare_exchange(
            NO_OFFSET,
            us,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    /// The sound ends now. Only the first call counts.
    pub(crate) fn end_sound(&self) {
        let _ = self.sound_ended.set(Instant::now());
    }

    pub(crate) fn sound_ended(&self) -> Option<Instant> {
        self.sound_ended.get().copied()
    }

    /// Microseconds from the output's start to the moment its first picture stands for; negative
    /// when that was earlier. `None` until there is one.
    pub fn first_video_offset_us(&self) -> Option<i64> {
        Some(self.first_video_offset_us.load(Ordering::Relaxed)).filter(|us| *us != NO_OFFSET)
    }

    /// Records `frames` stereo sample frames handed to FFmpeg's audio input. Called by the first
    /// audio track only (every track carries the same mixer timeline).
    pub(crate) fn record_audio_frames(&self, frames: u64) {
        self.audio_frames.fetch_add(frames, Ordering::Relaxed);
    }

    /// A/V drift at this instant, in milliseconds: video timeline minus audio timeline.
    ///
    /// * Video is what the file will say. Compressed packets carry their own times, so it is the
    ///   span of those; a wall-clock span hid a shifted timeline, and counted the encoder's delay
    ///   as picture. Raw frames are stamped by FFmpeg as they arrive
    ///   (`-use_wallclock_as_timestamps`), so for them it is the wall-clock span of the writes.
    /// * Audio is `audio_frames / 48_000`: the 48 kHz f32 input FFmpeg reads, including the
    ///   silence written for spans the mixer had to drop.
    ///
    /// Positive means video is ahead of audio. `None` until both a video frame and an audio sample
    /// have reached FFmpeg, so a video-only output does not report its duration as "drift". Read at
    /// stop (after the writer threads joined); cheap enough to call at control rate while running.
    pub fn av_drift_ms(&self, fps: u32) -> Option<f32> {
        let fps = f64::from(fps.max(1));
        let audio = self.audio_frames.load(Ordering::Relaxed) as f64 / 48_000.0;
        let span = self.video_span_us.load(Ordering::Relaxed);
        let first = self.first_video_pts.load(Ordering::Relaxed);
        let video = if first != u64::MAX {
            let last = self.last_video_pts.load(Ordering::Relaxed);
            (last.saturating_sub(first) + 1) as f64 / fps
        } else if span > 0 {
            span as f64 / 1_000_000.0
        } else {
            // Before the writer has seen two frames (a very short output): fall back to the count.
            self.frames_written.load(Ordering::Relaxed) as f64 / fps
        };
        if audio <= 0.0 || video <= 0.0 {
            return None;
        }
        Some(((video - audio) * 1000.0) as f32)
    }

    /// Encoder speed relative to real time; below ~0.98 means overloaded.
    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed))
    }

    /// First error recorded for this output, if any.
    pub fn error(&self) -> Option<String> {
        self.error.lock().clone()
    }

    /// The first failure, including its class.
    pub fn failure(&self) -> Option<OutputFailure> {
        let error = self.error.lock();
        error.as_ref().map(|message| OutputFailure {
            class: self.failure_class.lock().unwrap_or(FailureClass::Unknown),
            message: message.clone(),
        })
    }

    /// The class of the first failure, or `None` while the output is healthy.
    pub fn failure_class(&self) -> Option<FailureClass> {
        let error = self.error.lock();
        error
            .as_ref()
            .map(|_| self.failure_class.lock().unwrap_or(FailureClass::Unknown))
    }

    /// Records the first failure without a hint; the message is classified heuristically.
    pub fn fail(&self, why: &str) {
        self.fail_classified(FailureClass::Unknown, why);
    }

    /// Records the first failure. `class` is a hint from the call site (a full queue means disk for
    /// a file and network for a stream); a precise cause in FFmpeg's own message wins over it, so a
    /// file output that died because the encoder is missing is reported as `Encoder`, not `Disk`.
    /// The hint is used only when the message says nothing recognisable.
    pub fn fail_classified(&self, class: FailureClass, why: &str) {
        let mut error = self.error.lock();
        if error.is_none() {
            let detail = self.last_error();
            let message = if detail.is_empty() {
                why.to_string()
            } else {
                format!("{why}: {detail}")
            };
            let detected = classify_failure(&message);
            let class = if detected == FailureClass::Unknown {
                class
            } else {
                detected
            };
            *self.failure_class.lock() = Some(class);
            *error = Some(message);
        }
        self.running.store(false, Ordering::Relaxed);
    }

    /// Last non-progress line FFmpeg printed.
    pub fn last_error(&self) -> String {
        self.last_line.lock().clone()
    }

    /// One packet's journey from "ready to mux" to "written to FFmpeg's stdin", in microseconds.
    ///
    /// Called once per compressed packet from the output's video thread. Allocation-free. Only
    /// zero-copy outputs can record this: when FFmpeg owns the encoder, the packet-ready instant
    /// happens inside FFmpeg and cannot be observed from here.
    pub fn record_mux_wait(&self, wait: Duration) {
        let us = wait.as_micros().min(u64::MAX as u128) as u64;
        let head = self.mux_wait_head.fetch_add(1, Ordering::Relaxed) as usize;
        self.mux_wait_us[head & (MUX_WAIT_SAMPLES - 1)].store(us, Ordering::Relaxed);
        self.mux_wait_total_us.fetch_add(us, Ordering::Relaxed);
        self.mux_wait_max_us.fetch_max(us, Ordering::Relaxed);
        // Publish the count last: a reader that sees it also sees this packet's sample, total and
        // max. The count is the guard for the percentile snapshot.
        self.mux_wait_count.fetch_add(1, Ordering::Relaxed);
    }

    /// `(p50, p95)` packet→mux latency in microseconds over the rolling sample window.
    ///
    /// `None` until the first packet is written. The returned values are sorted copies, so the
    /// caller may format them without touching the live counters.
    pub fn mux_wait_percentiles(&self) -> Option<(u64, u64)> {
        let count = self.mux_wait_count.load(Ordering::Relaxed);
        if count == 0 {
            return None;
        }
        let n = count.min(MUX_WAIT_SAMPLES as u64) as usize;
        let mut samples = [0u64; MUX_WAIT_SAMPLES];
        for (i, sample) in samples.iter_mut().take(n).enumerate() {
            *sample = self.mux_wait_us[i].load(Ordering::Relaxed);
        }
        let samples = &mut samples[..n];
        samples.sort_unstable();
        let at = |q: f64| samples[((n as f64 * q) as usize).min(n - 1)];
        Some((at(0.50), at(0.95)))
    }

    /// Mean packet→mux wait in microseconds, or `None` before the first packet.
    pub fn mux_wait_avg_us(&self) -> Option<u64> {
        let count = self.mux_wait_count.load(Ordering::Relaxed);
        (count > 0).then(|| self.mux_wait_total_us.load(Ordering::Relaxed) / count)
    }

    /// Worst packet→mux wait in microseconds.
    pub fn mux_wait_max_us(&self) -> u64 {
        self.mux_wait_max_us.load(Ordering::Relaxed)
    }

    /// Total packet→mux wait in microseconds (monotonic).
    pub fn mux_wait_total_us(&self) -> u64 {
        self.mux_wait_total_us.load(Ordering::Relaxed)
    }

    /// Compressed packets timed since the output started (monotonic).
    pub fn muxed_packets(&self) -> u64 {
        self.mux_wait_count.load(Ordering::Relaxed)
    }

    /// Publishes the packet consumer's drop count for this output (see
    /// [`Self::packets_dropped`]).
    ///
    /// Called by the engine's packet drain from `ferrous_nvenc::share::Consumer::dropped`: once per
    /// packet it hands to the muxer and once more when the stop protocol ends. Monotonic on purpose
    /// (`fetch_max`): the counter only ever grows, and a stale or repeated sample must not lower it.
    /// The final sample is published before the drain's `done` flag, and the stop paths wait on that
    /// flag (bounded, like the E3 flush itself) before building the report — so a normal stop reads
    /// the whole count, and a stop whose flush bound expired reads the last delivered packet's count.
    pub fn set_packets_dropped(&self, dropped: u64) {
        self.packets_dropped.fetch_max(dropped, Ordering::Relaxed);
    }

    /// Keyframe requests made through [`crate::Output::request_keyframe`] (monotonic).
    pub fn keyframe_requests(&self) -> u64 {
        self.keyframe_requests.load(Ordering::Relaxed)
    }

    /// Keyframe requests delegated to an external encoder (monotonic).
    pub fn keyframes_forwarded(&self) -> u64 {
        self.keyframes_forwarded.load(Ordering::Relaxed)
    }

    /// Records one frame's encode submission: how long the output's video thread spent handing that
    /// frame to the encoder, EMA-smoothed.
    ///
    /// * FFmpeg-encoded outputs time the write of the composed (or converted) frame into FFmpeg's
    ///   encoder pipe — the tightest single call this crate owns on the frame path. That includes
    ///   the pipe write and any back-pressure FFmpeg's input queue exerts; it does **not** include
    ///   the BGRA→YUV conversion done before it, nor FFmpeg's own scale/encode/mux work.
    /// * Zero-copy NVENC outputs are already compressed when they reach the output thread, so they
    ///   do not call this: the session's own submission time is copied in with
    ///   [`Self::set_encode_ms`].
    ///
    /// Called once per written frame with two relaxed atomics and one float multiply-add.
    pub fn record_encode_submit(&self, took: Duration) {
        let ms = took.as_secs_f32() * 1000.0;
        let samples = self.encode_samples.load(Ordering::Relaxed);
        let previous = f32::from_bits(self.encode_ms_bits.load(Ordering::Relaxed));
        let next = if samples == 0 {
            ms
        } else {
            previous + (ms - previous) * ENCODE_EMA
        };
        // Value first, count last: a reader that sees a sample also sees the average it belongs to.
        self.encode_ms_bits.store(next.to_bits(), Ordering::Relaxed);
        self.encode_samples
            .store(samples.saturating_add(1), Ordering::Relaxed);
    }

    /// Copies an encoder session's own submission average (the in-process NVENC session, which
    /// produces this output's packets) into this output's snapshot, without smoothing it twice.
    ///
    /// Called once per compressed packet; the value is the session's EMA, so a reader always sees
    /// the newest one. Cheap: one relaxed store each for the value and the "has a sample" guard.
    pub fn set_encode_ms(&self, ms: f32) {
        self.encode_ms_bits.store(ms.to_bits(), Ordering::Relaxed);
        self.encode_samples.store(1, Ordering::Relaxed);
    }

    /// Encode submission time in milliseconds, EMA-smoothed, or `None` until a frame was timed
    /// (no output running, or the output has not handed a frame to its encoder yet).
    pub fn encode_ms(&self) -> Option<f32> {
        (self.encode_samples.load(Ordering::Relaxed) > 0)
            .then(|| f32::from_bits(self.encode_ms_bits.load(Ordering::Relaxed)))
    }

    /// Writes one `FERROUS_PERF_LOG` line for this output, if any packet was timed.
    pub(crate) fn log_mux_wait(&self, label: &str) {
        let Some((p50, p95)) = self.mux_wait_percentiles() else {
            return;
        };
        let avg = self.mux_wait_avg_us().unwrap_or(0);
        let max = self.mux_wait_max_us();
        log::info!(
            "perf: output {label}: packet->mux p50 {:.2} ms / p95 {:.2} ms, avg {:.2} ms, max {:.2} ms, {} packets",
            p50 as f64 / 1000.0,
            p95 as f64 / 1000.0,
            avg as f64 / 1000.0,
            max as f64 / 1000.0,
            self.muxed_packets(),
        );
    }

    pub(crate) fn ingest_line(&self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if line.starts_with("frame=") || line.contains(" bitrate=") {
            if let Some(v) = field(line, "bitrate=") {
                if let Ok(kbps) = v.trim_end_matches("kbits/s").parse::<f32>() {
                    self.bitrate_kbps_bits
                        .store(kbps.to_bits(), Ordering::Relaxed);
                }
            }
            if let Some(v) = field(line, "size=") {
                if let Some(bytes) = size_bytes(v) {
                    // `size=` is cumulative, but a final `Lsize=` or a restarted muxer can repeat
                    // an earlier figure: keep the high-water mark so the counter never goes back.
                    self.muxer_bytes.fetch_max(bytes, Ordering::Relaxed);
                }
            }
            if let Some(v) = field(line, "speed=") {
                if let Ok(s) = v.trim_end_matches('x').parse::<f32>() {
                    self.speed_bits.store(s.to_bits(), Ordering::Relaxed);
                }
            }
            return;
        }
        let line = self.scrub(line);
        log::warn!("ffmpeg: {line}");
        *self.last_line.lock() = line.clone();
        self.upgrade_unknown_failure(&line);
    }

    /// A writer can record a failure before FFmpeg's own line arrives (the input pipe breaks while
    /// FFmpeg is still printing why). When the class is only `Unknown`, that next real line is the
    /// cause: append it and re-classify, so a full disk becomes `Disk` (permanent, not retried)
    /// instead of staying an unexplained exit. A failure already classified keeps its first class
    /// and detail, as [`Self::fail_classified`] promises.
    fn upgrade_unknown_failure(&self, line: &str) {
        let mut error = self.error.lock();
        let Some(message) = error.as_mut() else {
            return;
        };
        let mut class = self.failure_class.lock();
        if class.as_ref() != Some(&FailureClass::Unknown) || message.contains(line) {
            return;
        }
        let combined = format!("{message}: {line}");
        let detected = classify_failure(&combined);
        if detected != FailureClass::Unknown {
            *message = combined;
            *class = Some(detected);
        }
    }
}

/// Classifies an FFmpeg or output error message into the four retry-relevant buckets.
///
/// The order matters: device/GPU errors mention "encoder" too, and a message that fails to open
/// the *output* may be an encoder error ("Error opening output files: Encoder not found") just as
/// often as a disk one, so the encoder's own markers are checked before the broad output-path
/// ones. The most specific family wins.
pub fn classify_failure(message: &str) -> FailureClass {
    const DEVICE: &[&str] = &[
        "device not found",
        "device_not_found",
        "device not exist",
        "device_not_exist",
        "device_removed",
        "device removed",
        "device lost",
        "device_is_lost",
        "dxgi_error_device",
        "no capable devices",
        "no capable device",
        "cannot load nvcuda",
        "nvcuda.dll",
        "cuda driver",
        "driver version",
        "failed to open device",
        "invalid device",
        "unsupported device",
        "no device",
        "d3d11",
        "d3d12",
        "dxva",
        "vulkan",
        "vaapi",
        "videotoolbox",
        "out of memory",
        "insufficient resources",
        "gpu memory",
        "hardware device",
        "hwaccel",
    ];
    const NETWORK: &[&str] = &[
        "connection refused",
        "actively refused",
        "connection reset",
        "connection timed out",
        "timed out",
        "no route to host",
        "network is unreachable",
        "network unreachable",
        "failed to resolve",
        "name resolution",
        "getaddrinfo",
        "broken pipe",
        "server error",
        "http error",
        "http/1.1 4",
        "404 not found",
        "403 forbidden",
        "401 unauthorized",
        "unable to open url",
        "failed to open url",
        "error opening url",
        "could not open url",
        "rtmp://",
        "rtmps://",
        "srt://",
        "udp://",
        "tcp://",
        "socket",
        "stream ends",
        "already publishing",
        "connection closed",
        "host not found",
        "eof",
        "network",
        "dns",
        "unreachable",
    ];
    const DISK: &[&str] = &[
        "no space left",
        "not enough space",
        "disk full",
        "disk quota",
        "quota exceeded",
        "permission denied",
        "access is denied",
        "read-only file system",
        "read only file system",
        "input/output error",
        "no such file or directory",
        "system cannot find the path",
        "system cannot find the file",
        "filename too long",
        "could not open file",
        "error opening output file",
        "failed to open output",
        "cannot open output",
        "error opening output",
        "invalid output file",
        "not a directory",
        "is a directory",
    ];
    const ENCODER: &[&str] = &[
        "unknown encoder",
        "encoder not found",
        "could not find encoder",
        "error while opening encoder",
        "error initializing output stream",
        "initializeencoder",
        "failed to initialize encoder",
        "invalid encoder",
        "unsupported encoder",
        "encoder not supported",
        "conversion failed",
        "codec not supported",
        "unsupported codec",
        "error while opening codec",
        "incorrect parameters",
        "invalid argument",
        "error submitting",
        "error encoding",
        "encode failed",
        "encoder error",
    ];
    let m = message.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(*n));
    // Before the device arm on purpose: the driver reports a full session table as out-of-memory
    // ("OpenEncodeSessionEx failed: out of memory (10)"), which would otherwise read as a lost
    // device and be retried five times. The matcher is the encoder crate's, so the two never drift.
    if ferrous_nvenc::is_session_limit_message(message) {
        FailureClass::SessionLimit
    } else if has(DEVICE) {
        FailureClass::Device
    } else if has(NETWORK) {
        FailureClass::Network
    } else if has(ENCODER) {
        FailureClass::Encoder
    } else if has(DISK) {
        FailureClass::Disk
    } else {
        FailureClass::Unknown
    }
}

/// Value after `key` in an FFmpeg progress line, which pads with spaces
/// (`bitrate=5996.1kbits/s`, `speed=   1x`).
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(key)? + key.len()..];
    rest.split_whitespace().next()
}

/// FFmpeg's `size=` value (`1234KiB`, `12.5MiB`, `N/A`) in bytes. Binary units: FFmpeg prints KiB.
fn size_bytes(value: &str) -> Option<u64> {
    let value = value.trim();
    if value == "N/A" {
        return None;
    }
    const UNITS: [(&str, u64); 6] = [
        ("KiB", 1024),
        ("MiB", 1024 * 1024),
        ("GiB", 1024 * 1024 * 1024),
        ("kB", 1000),
        ("MB", 1000 * 1000),
        ("GB", 1000 * 1000 * 1000),
    ];
    for (suffix, scale) in UNITS {
        if let Some(number) = value.strip_suffix(suffix) {
            return number
                .trim()
                .parse::<f64>()
                .ok()
                .map(|n| (n * scale as f64).max(0.0) as u64);
        }
    }
    value.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress() {
        let s = OutputStats::default();
        s.ingest_line("frame=  600 fps= 60 q=23.0 size=    4352KiB time=00:00:10.00 bitrate=3565.1kbits/s dup=0 drop=0 speed=1.01x");
        assert!((s.bitrate_kbps() - 3565.1).abs() < 0.1);
        assert!((s.speed() - 1.01).abs() < 0.001);
        s.ingest_line("[rtmp @ 0x1] Server error: Already publishing");
        assert!(s.last_error().contains("Already publishing"));
    }

    #[test]
    fn speed_with_padding() {
        let s = OutputStats::default();
        s.ingest_line("frame=1 fps=0.0 q=0.0 size=0KiB time=00:00:00.00 bitrate=N/A speed=   1x");
        assert!((s.speed() - 1.0).abs() < 0.001);
    }

    /// The muxer byte counter comes from FFmpeg's `size=`/`Lsize=` field, is monotonic, and an
    /// `N/A` (before the first packet) is not read as zero bytes.
    #[test]
    fn muxer_bytes_are_parsed_and_monotonic() {
        let s = OutputStats::default();
        assert_eq!(s.muxer_bytes(), 0);
        s.ingest_line(
            "frame=  600 fps= 60 q=23.0 Lsize=    4352KiB time=00:00:10.00 bitrate=3565.1kbits/s speed=1.01x",
        );
        assert_eq!(s.muxer_bytes(), 4352 * 1024);
        // A final 10.5 MiB summary wins; a later, smaller `size=` (a restarted muxer) does not.
        s.ingest_line("frame=1 size=10.5MiB bitrate=1.0kbits/s speed=1x");
        assert_eq!(s.muxer_bytes(), (10.5 * 1024.0 * 1024.0) as u64);
        s.ingest_line("frame=1 size=1KiB bitrate=1.0kbits/s speed=1x");
        assert_eq!(s.muxer_bytes(), (10.5 * 1024.0 * 1024.0) as u64);
        s.ingest_line("frame=0 size=N/A bitrate=N/A speed=N/A");
        assert_eq!(s.muxer_bytes(), (10.5 * 1024.0 * 1024.0) as u64);
    }

    /// A/V drift: written frames (raw video) or the PTS span (compressed packets) against the
    /// 48 kHz audio samples actually handed to FFmpeg. `None` until both sides have data.
    #[test]
    fn av_drift_compares_the_video_timeline_with_the_audio_position() {
        let raw = OutputStats::default();
        assert_eq!(raw.av_drift_ms(30), None, "nothing written yet");
        raw.frames_written.store(30, Ordering::Relaxed); // 1 s at 30 fps
        assert_eq!(raw.av_drift_ms(30), None, "video only is not drift");
        raw.record_audio_frames(44_000); // 916.7 ms
        let drift = raw.av_drift_ms(30).unwrap();
        assert!((drift - 83.33).abs() < 1.0, "{drift}");

        // Packets: the display span wins over the frame count, including B-frame decode order.
        let packets = OutputStats::default();
        for pts in [0u64, 3, 1, 2] {
            packets.record_video_pts(pts);
        }
        packets.record_audio_frames(6_400); // 133 ms: four pictures at 30 fps
        let drift = packets.av_drift_ms(30).unwrap();
        assert!(drift.abs() < 1.0, "{drift}");

        // A two-hour soak: video at 7200 s, audio 500 ms behind it.
        let soak = OutputStats::default();
        soak.record_video_pts(0);
        soak.record_video_pts(30 * 7_200 - 1);
        soak.record_audio_frames(7_200 * 48_000 - 24_000);
        let drift = soak.av_drift_ms(30).unwrap();
        assert!((drift - 500.0).abs() < 1.0, "{drift}");
    }

    /// The writer can see the pipe break before FFmpeg prints why (a full disk is the common
    /// case). The first failure is then `Unknown`; the next real FFmpeg line must upgrade it so a
    /// full disk is `Disk` and M3 does not retry it. A known class is never rewritten.
    #[test]
    fn a_late_ffmpeg_line_upgrades_an_unknown_failure() {
        let s = OutputStats::default();
        s.set_secrets(Vec::new());
        s.fail_classified(FailureClass::Unknown, "FFmpeg stopped accepting video");
        assert_eq!(s.failure_class(), Some(FailureClass::Unknown));
        s.ingest_line("av_interleaved_write_frame(): No space left on device");
        let failure = s.failure().unwrap();
        assert_eq!(failure.class, FailureClass::Disk);
        assert!(failure.message.contains("No space left"), "{failure:?}");
        assert!(
            !crate::recovery::is_recoverable(&failure),
            "a full disk must not be retried: {failure:?}"
        );
        // A later, different line leaves the now-known failure alone.
        let before = s.failure().unwrap();
        s.ingest_line("Connection reset by peer");
        assert_eq!(s.failure().unwrap(), before);
    }

    #[test]
    fn timing_counters_are_monotonic() {
        let s = OutputStats::default();
        assert_eq!(s.muxed_packets(), 0);
        assert_eq!(s.mux_wait_percentiles(), None);
        for us in 1..=10 {
            s.record_mux_wait(Duration::from_micros(us));
        }
        assert!(s.muxed_packets() >= 10);
        assert!(s.mux_wait_total_us() >= 55);
        assert_eq!(s.mux_wait_max_us(), 10);
        assert_eq!(s.mux_wait_avg_us(), Some(5));
        let (p50, p95) = s.mux_wait_percentiles().unwrap();
        assert!(p50 <= p95, "{p50} > {p95}");
        assert!((5..=6).contains(&p50), "p50 {p50}");
        assert!(p95 >= 9, "p95 {p95}");
        let before = s.mux_wait_total_us();
        s.record_mux_wait(Duration::from_micros(100));
        assert!(s.mux_wait_total_us() > before);
        assert_eq!(s.mux_wait_max_us(), 100);
    }

    #[test]
    fn latency_window_wraps_without_panicking() {
        let s = OutputStats::default();
        for i in 0..(MUX_WAIT_SAMPLES as u64 * 2 + 7) {
            s.record_mux_wait(Duration::from_micros(i));
        }
        assert_eq!(s.muxed_packets(), MUX_WAIT_SAMPLES as u64 * 2 + 7);
        assert!(s.mux_wait_percentiles().is_some());
        assert_eq!(s.mux_wait_max_us(), MUX_WAIT_SAMPLES as u64 * 2 + 6);
    }

    #[test]
    fn classifies_representative_failures() {
        assert_eq!(
            classify_failure("No space left on device"),
            FailureClass::Disk
        );
        assert_eq!(
            classify_failure("Error opening output file C:\\rec\\a.mkv: Permission denied"),
            FailureClass::Disk
        );
        assert_eq!(
            classify_failure("Connection reset by peer while writing to rtmp://host/app"),
            FailureClass::Network
        );
        assert_eq!(
            classify_failure("[rtmp @ 0x1] Server error: Already publishing"),
            FailureClass::Network
        );
        assert_eq!(
            classify_failure("NVENC: DEVICE_NOT_EXIST"),
            FailureClass::Device
        );
        assert_eq!(
            classify_failure("Cannot load nvcuda.dll"),
            FailureClass::Device
        );
        assert_eq!(
            classify_failure("Unknown encoder 'h264_nvenc'"),
            FailureClass::Encoder
        );
        assert_eq!(
            classify_failure("Error initializing output stream 0:0 -- Conversion failed!"),
            FailureClass::Encoder
        );
        // FFmpeg reports a missing encoder while "opening the output": the encoder, not the disk.
        assert_eq!(
            classify_failure("Error opening output files: Encoder not found"),
            FailureClass::Encoder
        );
        assert_eq!(classify_failure("something odd"), FailureClass::Unknown);
    }

    /// The GPU's concurrent-session limit arrives as a driver out-of-memory, not as a lost device:
    /// misclassifying it as `Device` made the engine retry a limit five times. The marker is the
    /// encoder crate's, so FFmpeg's shape and this crate's shape cannot drift apart.
    #[test]
    fn a_session_limit_is_its_own_class_and_never_a_device_loss() {
        for message in [
            // FFmpeg's shape (what `last_stop.error` used to carry verbatim).
            "OpenEncodeSessionEx failed: out of memory (10)",
            "NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): out of memory (10)",
            // This crate's shape (the shared marker).
            ferrous_nvenc::SESSION_LIMIT_MARKER,
            "NVENC session limit reached: close another recording",
            "out of sessions",
            "too many concurrent encode sessions",
        ] {
            assert_eq!(
                classify_failure(message),
                FailureClass::SessionLimit,
                "{message}"
            );
        }
        // The neighbours the new arm must not swallow.
        assert_eq!(
            classify_failure("DXGI_ERROR_DEVICE_REMOVED: device lost during present"),
            FailureClass::Device
        );
        assert_eq!(
            classify_failure("NVENC: DEVICE_NOT_EXIST"),
            FailureClass::Device
        );
        // A generic out-of-memory is still the device family, as it was before this class existed.
        assert_eq!(classify_failure("out of memory"), FailureClass::Device);
        assert_eq!(
            classify_failure("No space left on device"),
            FailureClass::Disk
        );
        assert_eq!(
            classify_failure("[rtmp @ 0x1] Connection reset by peer"),
            FailureClass::Network
        );
        assert_eq!(
            classify_failure("Unknown encoder 'h264_nvenc'"),
            FailureClass::Encoder
        );
        assert_eq!(
            FailureClass::SessionLimit.as_str(),
            "session-limit",
            "the report/event text is part of the contract"
        );
    }

    /// The call-site hint (a stalled file pipe means "disk") must not mask a precise cause in
    /// FFmpeg's message: a recording that died because the encoder is missing is `Encoder`.
    #[test]
    fn a_precise_message_beats_the_stall_hint() {
        let s = OutputStats::default();
        s.ingest_line("Error opening output files: Encoder not found");
        s.fail_classified(FailureClass::Disk, "FFmpeg stopped accepting video");
        assert_eq!(s.failure_class(), Some(FailureClass::Encoder));
        assert!(s.failure().unwrap().message.contains("Encoder not found"));
    }

    #[test]
    fn first_failure_keeps_its_class_and_detail() {
        let s = OutputStats::default();
        s.ingest_line("No space left on device");
        s.fail_classified(FailureClass::Disk, "FFmpeg exited with status 1");
        assert_eq!(s.failure_class(), Some(FailureClass::Disk));
        let failure = s.failure().unwrap();
        assert_eq!(failure.class, FailureClass::Disk);
        assert!(failure.message.contains("No space left"), "{failure:?}");
        // A later, different failure must not rewrite the first one.
        s.fail_classified(FailureClass::Network, "connection refused");
        assert_eq!(s.failure_class(), Some(FailureClass::Disk));
        assert!(!s.failure().unwrap().message.contains("connection refused"));
    }

    #[test]
    fn failure_without_detail_uses_the_message() {
        let s = OutputStats::default();
        s.fail("NVENC: DEVICE_NOT_EXIST");
        assert_eq!(s.failure_class(), Some(FailureClass::Device));
    }

    #[test]
    fn encode_time_is_none_until_a_frame_is_timed_then_smoothed() {
        let s = OutputStats::default();
        assert_eq!(s.encode_ms(), None, "no frame timed yet is not 0 ms");
        s.record_encode_submit(Duration::from_millis(10));
        let first = s.encode_ms().unwrap();
        assert!(
            (first - 10.0).abs() < 0.001,
            "the first sample seeds the EMA: {first}"
        );
        // A single real 0 ms reading is a value, not "no data".
        let zero = OutputStats::default();
        zero.record_encode_submit(Duration::ZERO);
        assert_eq!(zero.encode_ms(), Some(0.0));
        // The second sample moves the average by ENCODE_EMA, not to the new reading.
        s.record_encode_submit(Duration::from_millis(20));
        let after = s.encode_ms().unwrap();
        assert!((after - 11.0).abs() < 0.001, "EMA was {after}");
        // A burst of fast frames converges on the new cost.
        for _ in 0..200 {
            s.record_encode_submit(Duration::from_micros(500));
        }
        let settled = s.encode_ms().unwrap();
        assert!((settled - 0.5).abs() < 0.01, "EMA was {settled}");
    }

    /// A zero-copy output copies the NVENC session's own average: no second smoothing, and the
    /// value stays "present" even when it is 0 ms.
    #[test]
    fn an_external_encode_average_replaces_the_gauge() {
        let s = OutputStats::default();
        s.set_encode_ms(0.8);
        assert_eq!(s.encode_ms(), Some(0.8));
        s.set_encode_ms(1.6);
        assert_eq!(s.encode_ms(), Some(1.6));
    }

    /// E4: the drain's sample is monotonic, so a repeated or stale reading can never make a file
    /// look cleaner than it is.
    #[test]
    fn the_dropped_packet_counter_only_grows() {
        let s = OutputStats::default();
        assert_eq!(s.packets_dropped.load(Ordering::Relaxed), 0);
        s.set_packets_dropped(3);
        assert_eq!(s.packets_dropped.load(Ordering::Relaxed), 3);
        s.set_packets_dropped(3);
        assert_eq!(s.packets_dropped.load(Ordering::Relaxed), 3);
        s.set_packets_dropped(1);
        assert_eq!(
            s.packets_dropped.load(Ordering::Relaxed),
            3,
            "a stale sample must not lower the count"
        );
        s.set_packets_dropped(11);
        assert_eq!(s.packets_dropped.load(Ordering::Relaxed), 11);
    }
}
