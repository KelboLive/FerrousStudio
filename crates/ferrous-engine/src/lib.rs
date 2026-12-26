//! The engine: a fixed-rate render clock that samples sources, composes the
//! current scene, feeds the preview and every active output, and supervises
//! outputs (stream auto-reconnect, error reporting).

pub mod logging;
pub mod studio;
mod transition;

pub use studio::{StudioChange, StudioError, StudioState, TakePlan};
pub use transition::TransitionStatus;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use ferrous_audio::soundboard::SoundboardEngine;
use ferrous_audio::{AudioEngine, Mixer};
use ferrous_capture::Source;
pub use ferrous_core::{GpuVendor, HardwareFacts, OutputMode};
use ferrous_core::{GroupMap, SceneCollection, Settings, SourceConfig, VideoFrame};
pub use ferrous_link::{LinkQuality, SenderStats};
pub use ferrous_output::{
    gap_note_for, OutputPhase, ReplayBuffer, StopOutcome, StopReport, StopStatus, STOP_BOUND,
};
use ferrous_output::{Output, OutputConfig, Target};
use ferrous_render::{AsideKind, AsideSize, Layer, PipelineCounters, Renderer, SEGMENTS};
use parking_lot::Mutex;

pub use ferrous_output::OutputStats;
pub use ferrous_render::{CanvasTarget, SharedPreview, SharedPreviewFormat};

/// Per-source cost, smoothed. CPU is measured; GPU is the compositor pass's
/// measured GPU time shared by covered area (estimate).
#[derive(Clone, Debug, Default)]
pub struct SourcePerf {
    /// Grabbing/decoding the frame plus filters, ms per output frame.
    pub source_ms: f32,
    /// Compositing (scaling, blending), ms per output frame.
    pub composite_ms: f32,
    pub gpu_ms: Option<f32>,
    /// Helper processes (FFmpeg, browser) whose CPU/GPU belongs to this source.
    pub pids: Vec<u32>,
}

/// A running Ferrous Link receiver's connection-quality window, with the scene item it belongs to.
///
/// `quality` is the link crate's [`ferrous_link::LinkQuality`]: jitter (p95 and standard deviation),
/// missing frame slots, reordered frames, late pictures and decode p50/p95/p99 over the receiver's
/// last 300 frames. All of it is measured at the receiver; nothing crosses the wire.
///
/// `state` is the receiver's *live* session state and lifetime counters, read from
/// [`ferrous_link::ReceiverStats`] at the same moment as the quality window. The window alone cannot
/// answer "is this link up right now": a receiver that dropped ten minutes ago still has 300
/// samples. Consumers must gate the quality numbers on [`LinkReceiverState::connected`].
#[derive(Clone, Debug, PartialEq)]
pub struct LinkReceiverQuality {
    /// Scene item id (unique within the collection).
    pub id: u64,
    /// Scene item name, as shown in the Sources list.
    pub name: String,
    /// The configured sender target (a discovered name, `host` or `host:port`).
    pub sender: String,
    /// Whether the receiver currently has a live session, and its live numbers.
    pub state: LinkReceiverState,
    /// The last 300 frames of connection quality (the last window, live or not).
    pub quality: LinkQuality,
}

/// A receiver's live session state and counters at one instant.
///
/// Every field comes from the link crate's public [`ferrous_link::ReceiverStats`] or one of its
/// accessors ([`ferrous_link::ReceiverStats::handoff_latency`],
/// [`ferrous_link::ReceiverStats::connected_secs`]); nothing new is measured here. The link crate
/// exposes no queue-depth figure on the receiving side (its bounded queues are internal), so the
/// buffer side is told by `frames_dropped`/`frames_late` instead.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkReceiverState {
    /// The receiver has a session right now. False while connecting/retrying, and after a drop.
    pub connected: bool,
    /// The receiver's last session error (`ReceiverStats::error`), cleared when it reconnects.
    pub error: Option<String>,
    /// Video frame rate the receiver measures, frames per second (0 until it has measured).
    pub fps: f64,
    /// Round-trip time from the receiver's PING/PONG, ms (0 when not measured).
    pub rtt_ms: u32,
    /// One-way sender-capture → display estimate, ms (0 when not measured).
    pub latency_ms: u32,
    /// The link's measured bitrate at the receiver, kbit/s.
    pub kbps: u32,
    /// Pictures discarded before display (decode failure, decoder backlog, superseded).
    pub frames_dropped: u64,
    /// Pictures that missed their due time in the pacer.
    pub frames_late: u64,
    /// Pictures dropped without being decoded because nothing was drawing the source (C5).
    pub frames_idle_skipped: u64,
    /// Polls handed the same picture as the previous poll, i.e. no new serial had come due.
    pub stale_frame_polls: u64,
    /// Decode attempts that failed (the decoder produced no picture).
    pub decode_errors: u64,
    /// Pictures dropped because every decoder was busy (the job queue was full). The decode itself
    /// did nothing wrong; this is "this PC cannot decode this fast" (AUDIT-LINK-FULL L7).
    pub decode_backlog_drops: u64,
    /// Audio chunks the playout line discarded (queue caps, an unschedulable timestamp, or a
    /// post-stall batch larger than the mixer holds).
    pub audio_chunks_dropped: u64,
    /// Interleaved samples removed with those chunks (48 kHz stereo → 96 000/s), so an audible gap
    /// has a number (AUDIT-LINK-FULL L6).
    pub audio_samples_cut: u64,
    /// The receive-side audio path measured (AUDIT-LINK-FULL §14.14): chunks that reached the jitter
    /// buffer, chunks handed to the sink, chunks that arrived after their scheduled time (they play
    /// immediately: a shorter hold, not a drop), underruns longer than 30 ms with their total silence
    /// in ms, the queue's current depth in ms, and the jitter buffer itself (extra hold and the
    /// arrival-jitter p95 that sized it, ms). `audio_late_play_ms` is how late the newest sink call
    /// was against its due time.
    pub audio_chunks_received: u64,
    pub audio_chunks_played: u64,
    pub audio_late_chunks: u64,
    pub audio_underruns: u64,
    pub audio_silence_ms: u64,
    pub audio_buffer_ms: u32,
    pub audio_hold_ms: u32,
    pub audio_jitter_ms: u32,
    pub audio_late_play_ms: u32,
    /// Clock drift between the ends from the audio queue-depth slope (ppm; positive = the queue is
    /// growing), and the window it was measured over. Only meaningful after a minute and a
    /// non-empty queue; the 30-minute pair run is the real measurement (§14.14).
    pub audio_drift_ppm: i32,
    /// Pictures the receiver's timeline is holding and the system bytes they keep alive. The
    /// receiver-side "ring memory" gauge (AUDIT-LINK-FULL L8): a 1080p BGRA picture is 8.29 MB, so
    /// the 32-picture cap is ~265 MB and an idle source holds one picture.
    pub timeline_frames: u32,
    pub timeline_bytes: u64,
    /// The cap `timeline_frames` is measured against, sized from the hand-off p95 and the frame
    /// period (AUDIT-LINK-FULL §14.12), and that p95 in ms. `0` in `timeline_cap` means the receiver
    /// has not published one (an old engine); the reason reads e.g. "p95 29 ms, display 16.7 ms →
    /// 5 frames".
    pub timeline_cap: u32,
    pub timeline_cap_p95_ms: f32,
    /// The receiving socket's kernel buffers at connect (bytes, capacity not occupancy). The other
    /// half of the backlog bound the sender can only publish its own end of (AUDIT-LINK-FULL L1).
    pub socket_send_bytes: u64,
    pub socket_recv_bytes: u64,

    /// End-to-end picture latency at the actual hand-off (the pacer's scheduled latency plus how
    /// late the consumer took the picture), p50 over the receiver's newest 512 pictures, ms.
    pub handoff_ms_p50: f32,
    /// The same series, p95, ms.
    pub handoff_ms_p95: f32,
    /// The same series, worst of the newest 512 pictures, ms.
    pub handoff_ms_max: f32,

    /// Seconds the current session has been connected; 0 while not connected.
    pub connected_secs: u64,
    /// Time from the start of the latest connection attempt to its first message, ms. Includes
    /// address resolve, TCP connect and the handshake; excludes the retry interval.
    pub connect_ms: u32,
    /// Time from the end of the previous session to the latest session's first message, ms. Includes
    /// the fixed 2 s retry interval; 0 until the receiver has reconnected once.
    pub reconnect_ms: u32,
    /// Successful connections after the first one.
    pub reconnects: u64,
    /// Sessions that reached a live session (the first message arrived) and then ended while the
    /// receiver was not being stopped (sender restart, cable pull, watchdog timeout). Failed attempts
    /// are not counted.
    pub unexpected_disconnects: u64,

    /// What the receiver is doing right now: `connecting`, `live`, `recovering`, `stalled`,
    /// `reconnecting` or `stopped` (AUDIT-LINK-FULL C10). **Use this, not [`Self::connected`], to
    /// decide whether to show a live picture**: unlike a bare flag it separates "the transport is
    /// dead" (`stalled`, `reconnecting`) from "the session is up but the first picture/keyframe has
    /// not arrived yet" (`recovering`). `connected` is false in every state but the two live ones, so
    /// a consumer that only knows the old flag still cannot show "live" through a dead socket.
    pub state: &'static str,
    /// Consecutive connection attempts since the last session that reached a message; 0 after a live
    /// session. Lets a UI say "attempt 6".
    pub attempts: u32,
    /// Milliseconds until the next attempt while `reconnecting`/`connecting`, else 0.
    pub retry_in_ms: u32,
    /// A session is up but no picture has been handed to the consumer yet (the `recovering` state).
    pub awaiting_picture: bool,
    /// Times the decode orderer gave up on a picture that never arrived (L16), and the longest wait.
    /// Non-zero means a decoder worker died rather than the link being slow; the picture skipped
    /// ahead instead of freezing.
    pub orderer_stalls: u64,
    pub orderer_stall_ms: u32,
}

/// Why a Link receiver's quality could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkQualityError {
    /// No scene item has that id or name.
    UnknownSource(String),
    /// The item exists but its source is not a [`SourceConfig::LinkReceiver`].
    NotALinkReceiver(String),
    /// It is a Link receiver, but no receiver is running for it (hidden and stopped, still
    /// connecting, or the source failed to start).
    NotRunning(String),
}

impl std::fmt::Display for LinkQualityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownSource(query) => write!(
                f,
                "no source named \"{query}\": pass a scene item id or its name"
            ),
            Self::NotALinkReceiver(name) => {
                write!(f, "\"{name}\" is not a Ferrous Link receiver")
            }
            Self::NotRunning(name) => write!(
                f,
                "the Ferrous Link receiver \"{name}\" is not running (the item is hidden, or the source has not started)"
            ),
        }
    }
}

impl std::error::Error for LinkQualityError {}

/// What the engine needs from a live Link receiver: its quality window and its live session state.
/// Implemented by the link crate's [`ferrous_link::ReceiverStats`]; a test can substitute a fixed
/// snapshot.
pub(crate) trait LinkQualitySource: Send + Sync {
    fn quality(&self) -> LinkQuality;
    /// The live session state and counters. Read with [`Self::quality`] so the UI never combines a
    /// fresh `connected` with an older window (or the reverse).
    fn state(&self) -> LinkReceiverState;
    #[cfg(test)]
    fn reset_quality(&self);
}

impl LinkQualitySource for ferrous_link::ReceiverStats {
    fn quality(&self) -> LinkQuality {
        self.quality_snapshot()
    }

    fn state(&self) -> LinkReceiverState {
        let handoff = self.handoff_latency().unwrap_or_default();
        LinkReceiverState {
            connected: self.connected.load(Ordering::Relaxed),
            error: self.error.lock().clone(),
            fps: f64::from(self.fps.load(Ordering::Relaxed)),
            rtt_ms: self.rtt_ms.load(Ordering::Relaxed),
            latency_ms: self.latency_ms.load(Ordering::Relaxed),
            kbps: self.kbps.load(Ordering::Relaxed),
            frames_dropped: self.frames_dropped.load(Ordering::Relaxed),
            frames_late: self.frames_late.load(Ordering::Relaxed),
            frames_idle_skipped: self.frames_idle_skipped.load(Ordering::Relaxed),
            stale_frame_polls: self.stale_frame_polls.load(Ordering::Relaxed),
            decode_errors: self.decode_errors.load(Ordering::Relaxed),
            decode_backlog_drops: self.decode_backlog_drops.load(Ordering::Relaxed),
            audio_chunks_dropped: self.audio_chunks_dropped.load(Ordering::Relaxed),
            audio_samples_cut: self.audio_samples_cut.load(Ordering::Relaxed),
            audio_chunks_received: self.audio_chunks_received.load(Ordering::Relaxed),
            audio_chunks_played: self.audio_chunks_played.load(Ordering::Relaxed),
            audio_late_chunks: self.audio_late_chunks.load(Ordering::Relaxed),
            audio_underruns: self.audio_underruns.load(Ordering::Relaxed),
            audio_silence_ms: self.audio_silence_ms.load(Ordering::Relaxed),
            audio_buffer_ms: self.audio_buffer_ms.load(Ordering::Relaxed),
            audio_hold_ms: self.audio_hold_ms.load(Ordering::Relaxed),
            audio_jitter_ms: self.audio_jitter_ms.load(Ordering::Relaxed),
            audio_late_play_ms: self.audio_late_play_ms.load(Ordering::Relaxed),
            audio_drift_ppm: self.audio_drift_ppm.load(Ordering::Relaxed),
            timeline_frames: self.timeline_frames.load(Ordering::Relaxed),
            timeline_bytes: self.timeline_bytes.load(Ordering::Relaxed),
            timeline_cap: self.timeline_cap.load(Ordering::Relaxed),
            timeline_cap_p95_ms: self.timeline_cap_p95_us.load(Ordering::Relaxed) as f32 / 1000.0,
            socket_send_bytes: self.socket_send_bytes.load(Ordering::Relaxed),
            socket_recv_bytes: self.socket_recv_bytes.load(Ordering::Relaxed),
            handoff_ms_p50: handoff.p50_us as f32 / 1000.0,
            handoff_ms_p95: handoff.p95_us as f32 / 1000.0,
            handoff_ms_max: handoff.max_us as f32 / 1000.0,
            connected_secs: self.connected_secs(),
            connect_ms: self.connect_ms.load(Ordering::Relaxed),
            reconnect_ms: self.reconnect_ms.load(Ordering::Relaxed),
            reconnects: self.reconnects.load(Ordering::Relaxed),
            unexpected_disconnects: self.unexpected_disconnects.load(Ordering::Relaxed),
            state: self.session_state().as_str(),
            attempts: self.attempt(),
            retry_in_ms: self.retry_in_ms(),
            awaiting_picture: self.awaiting_picture(),
            orderer_stalls: self.orderer_stalls.load(Ordering::Relaxed),
            orderer_stall_ms: self.orderer_stall_ms.load(Ordering::Relaxed),
        }
    }

    #[cfg(test)]
    fn reset_quality(&self) {
        ferrous_link::ReceiverStats::reset_quality(self);
    }
}

/// Running Link receivers by scene item id. Published by the render thread (which owns the
/// sources) and read by the UI thread; a receiver leaves the map when its source stops.
pub(crate) type LinkReceivers = HashMap<u64, Arc<dyn LinkQualitySource>>;

/// One running Link output as the engine publishes it: its display name, its port, and the live
/// sender stats (queue, drops, published codec facts).
///
/// The counters are [`ferrous_link::SenderStats`]'s own, so new additions (the L13 split of
/// `frames_skipped` into `frames_skipped_in_flight` + `frames_encode_shed`, with the total kept)
/// reach the UI through [`Engine::link_stats`] with no engine-side copy to update.
pub type LinkSenderStats = (String, u16, Arc<ferrous_link::SenderStats>);

/// Whether a vertical canvas has a consumer this frame. Work follows demand: a configured vertical
/// canvas is not a consumer by itself.
///
/// The consumers are exactly: a vertical output (record/stream/replay in `OutputMode::Vertical` or
/// the vertical companion — `v_outputs`), a vertical preview dock on screen (`preview`), or a
/// shared ring request for the vertical target (`ring`). A scene transition, studio mode, a
/// projector or a Link target does not by itself demand the vertical canvas; if one ever shows it,
/// it must add itself here. Encoders ride on `v_outputs`.
fn vertical_demanded(output: bool, preview: bool, ring: bool) -> bool {
    output || preview || ring
}

#[cfg(test)]
mod vertical_demand_tests {
    use super::vertical_demanded;

    #[test]
    fn a_configured_vertical_canvas_alone_is_not_a_consumer() {
        assert!(!vertical_demanded(false, false, false));
        assert!(vertical_demanded(true, false, false));
        assert!(vertical_demanded(false, true, false));
        assert!(vertical_demanded(false, false, true));
    }
}

/// What the UI wants from the preview: whether to make one at all, how
/// often (every rendered frame, or a lower cap), and how wide (the size it
/// is shown at, so a small dock costs little and a large one stays sharp).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewConfig {
    pub enabled: bool,
    /// The main canvas's preview is shown (off when only the vertical canvas is on screen: then the
    /// main preview isn't drawn at all).
    pub main: bool,
    /// The vertical canvas's preview is shown.
    pub vertical: bool,
    /// 0 = every rendered frame.
    pub max_fps: u32,
    /// Pixel width for the program/studio preview, and for the vertical one.
    pub width: u32,
    pub vertical_width: u32,
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            main: true,
            // Work follows demand: a vertical canvas is not composed until a vertical dock/output/
            // ring actually asks. The shell sets this from `preview_px`/the dock's visibility.
            vertical: false,
            max_fps: 0,
            width: 1280,
            vertical_width: 720,
        }
    }
}

/// Request for one shareable D3D12 preview target. The ring is allocated at the canvas size of the
/// renderer that composes it (the program size for `"program"`/`"preview"`, the vertical canvas
/// size for `"vertical"`); `width`/`height` are hints for future scaled canvases and are reported
/// back in [`SharedPreview`]. `format` is BGRA8 today (`Rgba16F` is defined for the future HDR
/// canvas and currently fails with an unsupported error).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedPreviewConfig {
    pub width: u32,
    pub height: u32,
    pub format: SharedPreviewFormat,
    /// Frames per second this target composes at; `0` = the target's default (the program target
    /// every rendered frame, the preview target 30, the rate a UI pane is drawn at). Independent of
    /// the CPU `PreviewConfig` rate.
    pub max_fps: u32,
    /// Consumers that may lease one generation (`0`/`1` = one window, up to
    /// [`ferrous_render::MAX_CONSUMERS`]). Every consumer gets its own fence per slot, so values
    /// and waits are today's protocol at one consumer.
    pub consumers: u32,
}

/// Whether the active renderer can host the shared preview, and why not when it cannot.
#[derive(Clone, Debug, Default)]
pub struct SharedPreviewSupport {
    pub supported: bool,
    pub reason: Option<String>,
}

/// FILTERS-AB: which picture of the selected item the preview target shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterPreviewSide {
    /// The item as it is, with no filter chain: the pane's "before" picture. Default, because a
    /// request that does not name a side must not silently show a chain's result as the original.
    #[default]
    Original,
    /// The item through the requested (staged) chain: the pane's "after" picture.
    Filtered,
}

/// FILTERS-AB: the preview target's request to show **one item alone**, instead of studio mode's
/// staging scene.
///
/// The two pictures of the comparison are this one request with two sides: the same item, the same
/// placement, once with no chain and once with `chain`. The chain is the *staged* one — what the
/// filters pane is editing — never the applied document, because the picture has to follow the edit.
///
/// The engine composes it into the existing `preview` shared ring (route A of the design): no fourth
/// target, no read-back, and the program and vertical targets are untouched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterPreview {
    /// The scene item to show. `0` clears the request (the same as passing `None`).
    pub item_id: u64,
    /// The staged chain. Ignored on [`FilterPreviewSide::Original`] (A is the item with no plan).
    ///
    /// Plans come from the item's second filter chain, which shares the applied chain's
    /// background-removal model: one model and one mask per item, never two ONNX workers.
    pub chain: ferrous_core::filters::VideoFilters,
    pub side: FilterPreviewSide,
    /// Bumped by the caller for every accepted edit. The preview target's memo keys on it, so an
    /// edit that leaves every layer input equal — a `.cube` rewritten in place at the same path,
    /// FILTERS-AB's finding 4 — still forces one compose. An edit the caller refused must not bump
    /// it: the picture then stays valid.
    pub serial: u64,
}

/// What the render loop last did with a [`FilterPreview`] request.
///
/// The pane must never present an old picture as the requested chain's result, so the caller
/// compares [`Self::serial`] with its own and shows a badge while [`Self::stale`] is set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterPreviewStatus {
    pub item_id: u64,
    pub side: FilterPreviewSide,
    /// The request serial the picture in the ring was drawn for (the last accepted edit the engine
    /// composited; the pane's own serial is newer while a coalesced edit is in flight).
    pub serial: u64,
    /// The preview target is composing this request (it is not studio mode's, and a ring exists).
    pub active: bool,
    /// The picture is not the requested chain's result: it is missing (no frame yet, no ring) or a
    /// step could not run (a plugin, a LUT that failed to load, a model without a mask yet).
    pub stale: bool,
    pub reason: Option<String>,
}

/// A generation kept alive by an FFI acquire/release pair.
struct SharedPreviewLease {
    lifetime: ferrous_render::SharedPreviewLifetime,
    count: usize,
}

/// Multiview tier (b): how a tile's source is placed inside its cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MultiviewFit {
    /// The whole source, letterboxed inside the cell (the grid's default).
    #[default]
    Contain,
    /// The source fills the cell, cropped by the cell's edges.
    Cover,
    /// The source is stretched to the cell (its aspect is not kept).
    Stretch,
}

/// Multiview tier (b): what one tile of the grid shows.
///
/// A tile names either a scene item or a scene; a scene means "its first drawable item", which is
/// tier (b)'s shape (one source per tile, composed alone at tile size). Tier (c) — a whole scene
/// composed as the projector would show it — is a different tier and is not this request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MultiviewTileSource {
    /// One scene item, by id (a source projector's identity).
    Item(u64),
    /// A scene by name: its first drawable item is the tile's picture.
    Scene(String),
}

/// Multiview tier (b): one tile's request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiviewTileRequest {
    /// Row-major cell index. Cells are laid out `columns` wide; the engine derives the cell's
    /// rectangle from it, and the shell must sample the same cell (same arithmetic).
    pub index: u32,
    pub source: MultiviewTileSource,
    pub fit: MultiviewFit,
    /// Per-tile serial: bump it whenever the tile's picture must be redrawn even though its layers
    /// compare equal (the same rule as the filters pane's A/B chain serial).
    pub serial: u64,
}

/// Multiview tier (b): the grid's request — one picture per tile, at tile size, into one sheet ring.
///
/// The sheet is `columns * tile_width` by `rows * tile_height` and is **not** a canvas target: it is
/// allocated at that size, filled only by the tile composes, and it never takes part in
/// `force_base`, so opening the dock cannot put the programme compose back at the base size (the
/// trap `docs/archive/wip/perf/MULTIVIEW-DESIGN.md` 1.2 records for the thumbnail carousel).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiviewGrid {
    /// Tile picture width in pixels. The engine composes each cell at this size; the design's rule
    /// is `canvas_width / 4` at most (the reduction the compositor's area-average kernel covers).
    pub tile_width: u32,
    /// Tile picture height in pixels. `0` derives it from the canvas aspect (rounded to even), so a
    /// tile is a scaled copy of the canvas rather than a crop.
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    /// Compose rate: the sheet is published at most this often, and only while a consumer holds it.
    pub max_fps: u32,
    /// Consumers the sheet ring serves per generation (the grid item takes one).
    pub consumers: u32,
    pub tiles: Vec<MultiviewTileRequest>,
}

impl MultiviewGrid {
    /// The sheet size this request asks for, from `canvas` (the base canvas, for the tile height).
    pub fn sheet_size(&self, canvas: (u32, u32)) -> Option<(u32, u32)> {
        let tile_w = self.tile_width & !1;
        let tile_h = if self.tile_height == 0 {
            if self.tile_width == 0 || canvas.0 == 0 {
                return None;
            }
            let h = (u64::from(tile_w) * u64::from(canvas.1) + u64::from(canvas.0) / 2)
                / u64::from(canvas.0);
            ((h.min(u64::from(u32::MAX)) as u32) & !1).max(2)
        } else {
            (self.tile_height & !1).max(2)
        };
        if tile_w < 16 || self.columns == 0 || self.rows == 0 {
            return None;
        }
        Some((tile_w * self.columns, tile_h * self.rows))
    }
}

/// Multiview tier (b): what the render loop last did with the grid request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MultiviewStatus {
    /// The engine has a sheet ring and is composing the request.
    pub active: bool,
    /// The sheet's size in pixels (`columns * tile_w` by `rows * tile_h`).
    pub sheet: Option<(u32, u32)>,
    /// Tiles the request names.
    pub requested_tiles: u32,
    /// Tiles whose source resolved to a picture at the last compose (a tile waiting for its first
    /// frame is counted out: the cell shows black and the panel must not present it as live).
    pub served_tiles: u32,
    /// Cells the last published frame drew (the rest reused the pixels already in the slot).
    pub drawn_tiles: u32,
    /// Sheet frames published since the request was applied.
    pub composes: u64,
    /// GPU time of the last sheet pass that could be read (the whole pass, all drawn cells).
    pub gpu_ms: Option<f32>,
    pub generation: Option<u64>,
    pub serial: Option<u64>,
    /// Why the grid is not composing, when it is not.
    pub reason: Option<String>,
}

impl MultiviewStatus {
    /// The last sheet pass's GPU time divided by the cells it drew: the per-tile compose cost the
    /// budget is stated in (`GPU-BUDGET.md`, `MULTIVIEW-DESIGN.md` 4.3). `None` when nothing was
    /// measured or nothing was drawn.
    pub fn per_tile_gpu_ms(&self) -> Option<f32> {
        let ms = self.gpu_ms?;
        (self.drawn_tiles > 0).then_some(ms / self.drawn_tiles as f32)
    }
}

/// The published metadata plus a lease that keeps its generation alive until it is replaced.
/// The compositor may retire a ring as soon as a new generation is created; this hold guarantees
/// that a consumer which acquired the old metadata can still open its handles.
struct PublishedSharedPreview {
    preview: SharedPreview,
    _hold: PublishedGeneration,
}

struct PublishedGeneration(ferrous_render::SharedPreviewLifetime);

impl Drop for PublishedGeneration {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Timing of one rendered frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameSample {
    /// Time since the previous frame started (ideal: the frame period).
    pub interval_ms: f32,
    /// Time spent rendering this frame.
    pub work_ms: f32,
    /// Where it went: see [`FRAME_STAGES`].
    pub stages_ms: [f32; 6],
    /// GPU time of the main composite pass for the frame collected this tick, when timestamps are
    /// available (the GPU path; `None` on the CPU path or without timestamp support).
    pub gpu_ms: Option<f32>,
}

/// Names of [`FrameSample::stages_ms`].
pub const FRAME_STAGES: [&str; 6] = [
    "sources + compose",
    "vertical canvas",
    "outputs",
    "Ferrous Link",
    "previews",
    "housekeeping",
];

/// Stopwatch splitting a frame into stages.
struct Laps {
    t: Instant,
    ms: [f32; 6],
}

impl Laps {
    fn new() -> Self {
        Self {
            t: Instant::now(),
            ms: [0.0; 6],
        }
    }
    fn lap(&mut self, stage: usize) {
        let now = Instant::now();
        self.ms[stage] += (now - self.t).as_secs_f32() * 1000.0;
        self.t = now;
    }
}

/// Rolling frame-time summary for `FERROUS_PERF_LOG=1`: every 5 seconds one log line with the frame
/// rate, how long frames took (average, 95th percentile, worst), where the time went, and how long the
/// render thread sat blocked on the GPU. Off by default, so it costs nothing in normal use.
struct PerfLog {
    since: Instant,
    work: Vec<f32>,
    interval: Vec<f32>,
    stages: [f32; 6],
    wait: f32,
    lagged_at_start: u64,
    /// Frames in which the main (horizontal) canvas was composed, and how many frames each reason kept it on.
    main_frames: u32,
    main_reasons: [u32; MAIN_REASONS.len()],
    /// GPU time sums and sample counts (see [`GPU_PASSES`]); a pass is only timed on frames it ran.
    gpu: [(f32, u32); GPU_PASSES.len()],
    /// The compose submission's segment spans summed over the interval, in the order the marks are
    /// written: copy+restore, read-back copy, NV12 conversion, preview, encoder feed. These are what
    /// `other` used to swallow; `seg_frames` counts the frames that reported one.
    segs: [f32; SEGMENTS],
    seg_frames: u32,
    /// Pipeline work counters summed over the interval (see [`ferrous_render::PipelineCounters`]).
    pipe: PipelineCounters,
    /// Frames in which each kind of consumer needed an NV12 surface (E10).
    nv12_encode: u64,
    nv12_output: u64,
    nv12_preview: u64,
    /// The app shell's UI-pass GPU time (microseconds) and sample count over the interval.
    ui_us: u64,
    ui_samples: u64,
}

/// The GPU passes whose time the perf log reports.
const GPU_PASSES: [&str; 6] = [
    "main canvas",
    "vertical canvas",
    "compose total",
    "NV12 conversion (main)",
    "NV12 conversion (vertical)",
    "preview pass",
];

/// What can keep the main (horizontal) canvas rendering when its preview is hidden.
///
/// A **vertical primary** (record or stream started in [`OutputMode::Vertical`]) is deliberately not
/// "stream or recording": it reads the vertical renderer, so in a vertical-only session nothing here
/// is on and the main canvas is never composed (and its texture is not even allocated — see
/// `Renderer::set_canvas_usage`).
const MAIN_REASONS: [&str; 10] = [
    "preview readback",
    "program ring request",
    "stream or recording",
    "replay buffer",
    "virtual camera",
    "studio mode",
    "Ferrous Link output",
    "scene transition",
    "GPU encoder",
    "non-vertical extra output",
];

/// Index of the program-ring request in [`MAIN_REASONS`] (keep in sync with the list above; the
/// `a_ring_only_frame_reuses_its_picture` test fails if the order changes).
const MAIN_REASON_RING: usize = 1;

/// Rounds a dimension down to an even number (4:2:0 needs even sizes).
fn even(v: u32) -> u32 {
    (v & !1).max(2)
}

/// Same aspect within one base pixel (M1 only shrinks same-aspect canvases).
fn same_aspect(base: (u32, u32), size: (u32, u32)) -> bool {
    if base.0 == 0 || base.1 == 0 || size.0 == 0 || size.1 == 0 {
        return false;
    }
    let left = u64::from(size.0) * u64::from(base.1);
    let right = u64::from(size.1) * u64::from(base.0);
    left.abs_diff(right) <= u64::from(base.0.max(base.1))
}

/// P0-6's composition resolution policy.
///
/// Compose at the largest size a current consumer needs, never above the logical base:
///
/// * `force_base` (a display/shared-ring/projector/studio/transition/vcam/nested/encoder consumer)
///   keeps the old behaviour;
/// * otherwise the preview's compose width (see [`preview_compose_width`]: at least 2x its pane,
///   never above the base) and every FFmpeg output's encoder input size compete;
/// * a consumer with another aspect, or one asking for more than the base, falls back to base.
///
/// The caller still has to reconfigure the renderer; this only decides the target.
fn compose_size(
    base: (u32, u32),
    force_base: bool,
    preview_width: Option<u32>,
    outputs: &[(u32, u32)],
) -> (u32, u32) {
    if force_base || base.0 < 16 || base.1 < 16 {
        return base;
    }
    let mut w = 0u32;
    let mut h = 0u32;
    if let Some(pw) = preview_width {
        let pw = even(pw.clamp(16, base.0));
        w = w.max(pw);
        h = h.max(even(
            (u64::from(base.1) * u64::from(pw) / u64::from(base.0)) as u32,
        ));
    }
    for &(ow, oh) in outputs {
        let (ow, oh) = (even(ow), even(oh));
        if ow > base.0 || oh > base.1 || !same_aspect(base, (ow, oh)) {
            return base;
        }
        w = w.max(ow);
        h = h.max(oh);
    }
    if w == 0 || h == 0 {
        return base;
    }
    let (w, h) = (even(w.min(base.0)), even(h.min(base.1)));
    if (w, h) == base || w >= base.0 || h >= base.1 || !same_aspect(base, (w, h)) {
        return base;
    }
    (w, h)
}

/// The smallest canvas width the preview's compose is floored to (see [`preview_compose_width`]).
///
/// Below ~640 the compose costs *more*, not less: the full-size source is minified so hard that
/// each output pixel strides across source cache lines. Measured on a 1080p source: 320 -> 0.10 ms,
/// 480 -> 0.062-0.070, 640 -> 0.03, 960 -> 0.03, 1280 -> 0.02, 1920 -> 0.03
/// (`docs/archive/PREVIEW-GPU-COST.md` §2, branch `perf/preview-cost`).
const PREVIEW_COMPOSE_MIN_WIDTH: u32 = 640;

/// The canvas width to compose at when a preview pane is a consumer (P0-6).
///
/// The rule is **at least 2x the pane, never more than the canvas, never below
/// [`PREVIEW_COMPOSE_MIN_WIDTH`]**:
///
/// * **2x the pane** makes the preview pass a 2x area downsample of a canvas that already averaged
///   2x2 source texels, instead of a 4x minification inside the compose. On a 1080p source (480
///   pane) the 2x shape measured **0.018 + 0.002 = 0.020 ms/frame** of 3D against **0.061** for
///   composing at the pane itself (`REBUILD-PROGRESS.md`, 2026-12-09; the cost document's table has
///   the same ranking, 0.03 + 0.01 against 0.062-0.070). The picture is at least as good, measured
///   against an exact box kernel: 38.70 dB -> 43.75 dB aligned, equal (-0.21 dB) off the tap grid.
/// * **never more than the canvas**: a compose above `base` would upscale (and `compose_size` would
///   refuse it anyway). When 2x the pane does not fit, the pane's own width is kept — there the
///   source is minified 2x or less, which is the same cheap regime, so growing to the canvas would
///   pay for pixels nobody sees.
/// * **never below the floor**: a small pane still composes at 640 and lets the pass reduce from
///   there, because 480-and-below is the expensive side of the curve.
///
/// `pane_width` is the pane's logical width; `base_width` is the canvas the picture would otherwise
/// be composed at.
fn preview_compose_width(pane_width: u32, base_width: u32) -> u32 {
    let base = base_width.max(16);
    let pane = pane_width.clamp(16, base);
    let floor = PREVIEW_COMPOSE_MIN_WIDTH.min(base);
    // 2x the pane while it fits under the canvas; the pane's own width otherwise (see above).
    let want = if pane.saturating_mul(2) < base {
        pane * 2
    } else {
        pane
    };
    want.clamp(floor, base)
}

/// What the program's NV12 conversion pass should write this frame (P1-1).
///
/// One pass serves one size. The engine asks for the size of the consumers that take the GPU's
/// NV12 without a BGRA read-back ([`ferrous_output::Output::takes_nv12`]):
///
/// * [`Nv12Plan::Scaled`] when every such output wants the same smaller size: the pass scales the
///   canvas to it, the outputs drop their BGRA read-back and their CPU conversion;
/// * [`Nv12Plan::Canvas`] when something needs the canvas size (a hardware Program Link, or an
///   output at the canvas size): the pass writes it exactly as before P1-1. A scaled output in
///   that situation keeps the BGRA read-back and its CPU conversion, as it always did;
/// * [`Nv12Plan::Off`] when nobody can be served: nothing takes NV12, or two scaled outputs
///   disagree on the size. Reading BGRA back only to run the conversion as well would be double
///   work, so the old path wins and no pass runs.
///
/// `fuse` is the `FERROUS_NV12_FUSE=0` A/B switch: false ignores the scaled sizes, which is exactly
/// the pre-P1-1 behaviour (a scaled output reads BGRA back and converts on the CPU).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nv12Plan {
    Off,
    Canvas,
    Scaled((u32, u32)),
}

fn plan_nv12(
    base: (u32, u32),
    link_wants_canvas: bool,
    output_sizes: &[(u32, u32)],
    fuse: bool,
) -> Nv12Plan {
    let mut canvas = link_wants_canvas;
    let mut scaled: Option<(u32, u32)> = None;
    let mut conflict = false;
    for &size in output_sizes {
        if size == base {
            canvas = true;
        } else if fuse {
            match scaled {
                None => scaled = Some(size),
                Some(s) if s == size => {}
                Some(_) => conflict = true,
            }
        }
    }
    if canvas {
        // The canvas pass is needed anyway; a scaled output cannot be served from it.
        Nv12Plan::Canvas
    } else if let Some(size) = scaled.filter(|_| !conflict) {
        Nv12Plan::Scaled(size)
    } else {
        Nv12Plan::Off
    }
}

/// The size the NV12 pass writes for `plan`: the fused output size, or the canvas.
///
/// It is also the size a consumer is served at (`ferrous_output::Output::needs_bgra_at`), so the
/// engine asks this once per target instead of writing the match out at each call site.
fn nv12_served(plan: Nv12Plan, canvas: (u32, u32)) -> (u32, u32) {
    match plan {
        Nv12Plan::Scaled(size) => size,
        _ => canvas,
    }
}

/// One Program JPEG Link's wish for the frame's single NV12 pass: its wire size and chroma layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct JpegLinkNeed {
    size: (u32, u32),
    full_chroma: bool,
}

/// What the frame's one NV12 pass should be, and what it cannot serve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Nv12Served {
    plan: Nv12Plan,
    /// JPEG's YCbCr (BT.601 full range). Never set together with a video consumer: one pass has
    /// one colour formula, and the encoders' NV12 (BT.709 limited) wins when they need it.
    jfif: bool,
    /// JPEG chroma at full resolution (4:4:4). Implies `jfif` (the pair is the link's format).
    full_chroma: bool,
    /// Program JPEG links this pass cannot serve (different size, or a 4:4:4 link when the pass
    /// serves 4:2:0). They keep their BGRA fallback; nothing is sent with the wrong format.
    unserved_jpeg: usize,
}

/// `FERROUS_LINK_GPU_YUV=0`: the pre-L3 A/B, forcing every JPEG link through the BGRA read-back and
/// CPU scale/convert path. Read once; the render loop never looks up the environment.
fn link_gpu_yuv_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        std::env::var_os("FERROUS_LINK_GPU_YUV")
            .is_some_and(|v| v.eq_ignore_ascii_case("0") || v.eq_ignore_ascii_case("off"))
    })
}

/// Choose the frame's NV12 pass from the video consumers (outputs and Hardware links at canvas
/// size) and the Program JPEG links (L3).
///
/// One pass, one size, one colour formula:
/// * a **video** consumer wins (an encoder's NV12 is the historical contract); JPEG links then fall
///   back to BGRA, as they did before;
/// * with no video consumer the **JPEG links** are served when they agree on one size — the canvas
///   or one scaled size. All 4:4:4 links get a full-chroma pass; a mix of 4:2:0 and 4:4:4 serves
///   4:2:0 (the default/cheaper format) and the 4:4:4 links fall back rather than being sent an
///   upsampled 4:2:0 picture dressed as 4:4:4.
fn plan_nv12_served(
    base: (u32, u32),
    video_canvas: bool,
    video_sizes: &[(u32, u32)],
    jpeg: &[JpegLinkNeed],
    fuse: bool,
) -> Nv12Served {
    let video = plan_nv12(base, video_canvas, video_sizes, fuse);
    if video != Nv12Plan::Off {
        return Nv12Served {
            plan: video,
            jfif: false,
            full_chroma: false,
            unserved_jpeg: jpeg.len(),
        };
    }
    if link_gpu_yuv_disabled() {
        return Nv12Served {
            plan: Nv12Plan::Off,
            jfif: false,
            full_chroma: false,
            unserved_jpeg: jpeg.len(),
        };
    }
    let Some(first) = jpeg.first() else {
        return Nv12Served {
            plan: Nv12Plan::Off,
            jfif: false,
            full_chroma: false,
            unserved_jpeg: 0,
        };
    };
    if jpeg.iter().any(|j| j.size != first.size) {
        // Two JPEG links at different sizes: one pass cannot serve both; BGRA serves each.
        return Nv12Served {
            plan: Nv12Plan::Off,
            jfif: false,
            full_chroma: false,
            unserved_jpeg: jpeg.len(),
        };
    }
    let plan = if first.size == base {
        Nv12Plan::Canvas
    } else {
        Nv12Plan::Scaled(first.size)
    };
    let full_chroma = jpeg.iter().all(|j| j.full_chroma);
    Nv12Served {
        plan,
        jfif: true,
        full_chroma,
        unserved_jpeg: jpeg.iter().filter(|j| j.full_chroma != full_chroma).count(),
    }
}

/// The filter the NV12 pass uses when it scales the canvas down to an encoder's input size.
///
/// `VideoSettings` has no output scale filter yet (it belongs next to the output size in the Qt
/// Video settings, and adding it to `ferrous_core` without that UI would be a dead setting). Until
/// then the pass uses `Auto`, which is the exact single bilinear tap it has always used: the
/// default output is unchanged, and wiring the setting in is this one line.
///
/// `Bicubic`/`Lanczos` are deliberately not the default. On the fixed 4x4 / 6x6 kernel footprint
/// (`gpu.rs` `Nv12Filter`) bicubic raises SSIM at a fixed bitrate (0.9589 -> 0.9924 for a 4K ->
/// 1080p text scene) but slightly lowers VMAF (99.14 -> 97.61) because Catmull-Rom rings at the
/// kernel's fixed size; the footprint has to scale with the ratio first (P1-8). `Bilinear`/`Area`
/// map to the same tap (the pass has no area mode yet), so selecting a setting cannot silently
/// change pixels.
fn output_scale_filter(_video: &ferrous_core::VideoSettings) -> ferrous_core::ScaleFilter {
    ferrous_core::ScaleFilter::Auto
}

impl PerfLog {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            work: Vec::new(),
            interval: Vec::new(),
            stages: [0.0; 6],
            wait: 0.0,
            lagged_at_start: 0,
            main_frames: 0,
            main_reasons: [0; MAIN_REASONS.len()],
            gpu: [(0.0, 0); GPU_PASSES.len()],
            segs: [0.0; SEGMENTS],
            seg_frames: 0,
            pipe: PipelineCounters::default(),
            nv12_encode: 0,
            nv12_output: 0,
            nv12_preview: 0,
            ui_us: 0,
            ui_samples: 0,
        }
    }

    /// Adds the app shell's UI-pass samples for this interval (microseconds, count).
    fn ui(&mut self, us: u64, samples: u64) {
        self.ui_us = self.ui_us.saturating_add(us);
        self.ui_samples = self.ui_samples.saturating_add(samples);
    }

    /// D8 / GPU-STRESS: the app's own GPU cost per second, from timestamp deltas only.
    ///
    /// `ui` is the shell's UI pass (reported through [`Engine::report_ui_gpu`]); the rest come from
    /// the compositors' timestamp pairs. `compose total` brackets the whole compose submission (the
    /// timed passes, the copies and restore passes between them, and the encoder feed), so `other`
    /// is measured work, not a guess: busy = ui + compose-total, and other = the part the named
    /// passes do not cover.
    /// When the device cannot write timestamps on an encoder there is no total, and busy is the sum
    /// of the timed passes with `other` 0.
    ///
    /// `ts pairs` counts the timestamp pairs read in the interval (UI samples included): a number
    /// well below the frame count means reads were dropped, which is an instrument bug, not GPU work.
    fn gpu_busy_line(&self, interval_s: f32) -> String {
        let secs = interval_s.max(1e-6);
        let per_s = |ms_sum: f32| ms_sum / secs;
        let ui = self.ui_us as f32 / 1000.0 / secs;
        let compose = per_s(self.gpu[0].0 + self.gpu[1].0);
        let total = per_s(self.gpu[2].0);
        let convert = per_s(self.gpu[3].0 + self.gpu[4].0);
        let (busy, other) = if self.gpu[2].1 > 0 {
            (ui + total, (total - compose - convert).max(0.0))
        } else {
            (ui + compose + convert, 0.0)
        };
        let pairs: u64 = self.gpu.iter().map(|(_, c)| u64::from(*c)).sum::<u64>() + self.ui_samples;
        // The segment spans split what used to be `other` into work a reader can name. They are
        // summed across both canvases, like `compose total`, so they subtract cleanly from it.
        let seg = |i: usize| self.segs[i] / secs;
        let seg_sum: f32 = (0..SEGMENTS).map(seg).sum();
        let other = if self.seg_frames > 0 {
            (other - seg_sum).max(0.0)
        } else {
            other
        };
        let segs = if self.seg_frames > 0 {
            format!(
                ", copy {:.2}, readback {:.2}, nv12 {:.2}, preview {:.2}, feed {:.2}",
                seg(0),
                seg(1),
                seg(2),
                seg(3),
                seg(4)
            )
        } else {
            String::new()
        };
        format!(
            "| gpu busy {busy:.2} ms/s (ui {ui:.2}, compose {compose:.2}, encode {convert:.2}{segs}, other {other:.2}), ts pairs {pairs} (ui {}) ",
            self.ui_samples
        )
    }

    /// Notes which consumers the NV12 surfaces were made for this frame (E10).
    ///
    /// `encode` is the in-process encoder's own BGRA→NV12 conversion (the ring's video-processor
    /// blit), `output` is the compositor's NV12 pass serving FFmpeg/Link outputs, `preview` is the
    /// same pass serving a JPEG/YUV Link. The line makes a *duplicate* visible: two conversions of
    /// one picture show up as `encode 1, output 1`.
    fn nv12_consumers(&mut self, encode: bool, output: bool, preview: bool) {
        self.nv12_encode += u64::from(encode);
        self.nv12_output += u64::from(output);
        self.nv12_preview += u64::from(preview);
    }

    /// The per-frame consumer breakdown, for the summary line and its test.
    fn nv12_consumers_line(&self, frames: f32) -> String {
        let frames = frames.max(1.0);
        format!(
            " | nv12 consumers/frame: encode {:.2}, output {:.2}, preview {:.2}",
            self.nv12_encode as f32 / frames,
            self.nv12_output as f32 / frames,
            self.nv12_preview as f32 / frames
        )
    }

    /// Pipeline work measured this frame (main and vertical compositors together).
    fn pipeline(&mut self, c: PipelineCounters) {
        self.pipe += c;
    }

    /// Notes whether this frame composed the main canvas, and what kept it on.
    fn main_canvas(&mut self, rendered: bool, reasons: [bool; MAIN_REASONS.len()]) {
        self.main_frames += u32::from(rendered);
        for (n, on) in self.main_reasons.iter_mut().zip(reasons) {
            *n += u32::from(on);
        }
    }

    /// GPU pass times measured this frame (None where the pass didn't run or can't be timed).
    fn gpu_passes(&mut self, times: [Option<f32>; GPU_PASSES.len()]) {
        for (slot, t) in self.gpu.iter_mut().zip(times) {
            if let Some(ms) = t {
                slot.0 += ms;
                slot.1 += 1;
            }
        }
    }

    /// The submission's segment spans for this frame, in milliseconds.
    ///
    /// A segment is only counted on frames that reported one, so a canvas that submits nothing does
    /// not dilute the average.
    fn gpu_segments(&mut self, segs: [Option<f32>; SEGMENTS]) {
        if segs.iter().all(Option::is_none) {
            return;
        }
        for (slot, t) in self.segs.iter_mut().zip(segs) {
            if let Some(ms) = t {
                *slot += ms;
            }
        }
        self.seg_frames += 1;
    }

    fn frame(
        &mut self,
        interval_ms: f32,
        work_ms: f32,
        stages: [f32; 6],
        gpu_wait_ms: f32,
        lagged: u64,
    ) {
        if self.work.is_empty() {
            self.lagged_at_start = lagged;
        }
        self.work.push(work_ms);
        self.interval.push(interval_ms);
        for (a, b) in self.stages.iter_mut().zip(stages) {
            *a += b;
        }
        self.wait += gpu_wait_ms;
        if self.since.elapsed() < Duration::from_secs(5) {
            return;
        }
        let n = self.work.len() as f32;
        let mut sorted = self.work.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p95 = sorted[((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1)];
        let mut line = format!(
            "perf: {:.1} fps, work avg {:.2} ms / p95 {:.2} ms / max {:.2} ms, gpu wait avg {:.2} ms, missed {} | ",
            n / self.since.elapsed().as_secs_f32(),
            self.work.iter().sum::<f32>() / n,
            p95,
            sorted[sorted.len() - 1],
            self.wait / n,
            lagged.saturating_sub(self.lagged_at_start),
        );
        for (name, ms) in FRAME_STAGES.iter().zip(self.stages) {
            line.push_str(&format!("{name} {:.2} ms; ", ms / n));
        }
        let timed: Vec<String> = GPU_PASSES
            .iter()
            .zip(self.gpu)
            .filter(|(_, (_, c))| *c > 0)
            .map(|(name, (sum, c))| format!("{name} {:.2} ms x{c}", sum / c as f32))
            .collect();
        line.push_str(&format!(
            "| GPU per pass: {} ",
            if timed.is_empty() {
                "not measured".to_string()
            } else {
                timed.join(", ")
            }
        ));
        line.push_str(&self.gpu_busy_line(self.since.elapsed().as_secs_f32()));
        line.push_str(&format!(
            "| main canvas rendered {:.0}% of frames",
            100.0 * self.main_frames as f32 / n
        ));
        let on: Vec<String> = MAIN_REASONS
            .iter()
            .zip(self.main_reasons)
            .filter(|(_, c)| *c > 0)
            .map(|(r, c)| format!("{r} {:.0}%", 100.0 * c as f32 / n))
            .collect();
        line.push_str(&if on.is_empty() {
            "; nothing needs it".to_string()
        } else {
            format!("; kept on by: {}", on.join(", "))
        });
        line.push_str(&format!(" | pipe/frame: {}", self.pipe.summary(n as u64)));
        line.push_str(&self.nv12_consumers_line(n));
        log::info!("{line}");
        *self = Self::new();
    }
}

/// See [`Engine::window_preview`] and [`Engine::window_multiview_sheet`].
#[derive(Clone)]
pub struct WindowPreview {
    /// The picture, on the window's own device, in the ring's format: plain RGBA8 holding
    /// sRGB-encoded values for the programme preview (like egui's own textures), BGRA8 for the
    /// multiview sheet (the sheet contract's format). The shell registers it as it is; egui takes
    /// the format from the texture.
    pub texture: ferrous_render::wgpu::Texture,
    /// Changes when the texture is replaced (a new size), and for the sheet whenever the ring's
    /// slot rotates under it: the window must register the new one.
    pub generation: u64,
    /// Changes with every new picture drawn into it.
    pub serial: u64,
}

pub struct PreviewFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub serial: u64,
}

/// A cheap, cloneable view of the newest preview publication, for the shell's repaint gate.
///
/// The window samples preview textures without a lease, so nothing tells it when the picture it
/// holds stops changing. [`Self::get`] changes only when a preview slot publishes a new picture; a
/// shell stores the value it drew and compares before repainting instead of redrawing at the
/// preview's rate. A device rebuild or a withdrawn slot also changes it (the contribution drops out),
/// so a reset serial is not mistaken for "nothing happened".
#[derive(Clone)]
pub struct PreviewSerial(std::sync::Arc<Shared>);

impl PreviewSerial {
    /// A number that changes when any preview the window can draw publishes a new picture.
    pub fn get(&self) -> u64 {
        combined_preview_serial(&self.0)
    }

    /// Changes when showing the newest pictures takes more than painting the window again: a
    /// texture was replaced, or a picture came as pixels that have to be uploaded. Stays the same
    /// while pictures are drawn into the textures the window already has.
    pub fn textures(&self) -> u64 {
        let s = &self.0;
        let mut h = 0u64;
        let mut mix = |v: Option<u64>| {
            h = h
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add(v.map_or(1, |v| v.wrapping_add(2)));
        };
        for slot in [
            &s.window_preview,
            &s.window_vertical_preview,
            &s.window_studio_preview,
            &s.window_multiview_sheet,
        ] {
            mix(slot.lock().as_ref().map(|p| p.generation));
        }
        for slot in [
            &s.preview,
            &s.vertical_preview,
            &s.studio_preview,
            &s.source_view,
        ] {
            mix(slot.lock().as_ref().map(|p| p.serial));
        }
        for thumb in s.multiview_thumbs.lock().iter() {
            mix(thumb.as_ref().map(|p| p.serial));
        }
        h
    }
}

fn combined_preview_serial(shared: &Shared) -> u64 {
    let mut h = 0u64;
    let mut mix = |serial: u64| {
        h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(serial);
    };
    if let Some(p) = shared.window_preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.window_vertical_preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.vertical_preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.studio_preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.window_studio_preview.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.window_multiview_sheet.lock().as_ref() {
        mix(p.serial);
    }
    if let Some(p) = shared.source_view.lock().as_ref() {
        mix(p.serial);
    }
    for thumb in shared.multiview_thumbs.lock().iter().flatten() {
        mix(thumb.serial);
    }
    h
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    Info(String),
    Error(String),
    /// Studio mode was switched on or off. Sent by the engine itself, once per change, whoever
    /// made it (the FFI, the remote host or the egui shell).
    StudioModeStateChanged {
        enabled: bool,
    },
    /// The studio preview scene changed; `scene` is `None` when studio mode went off.
    CurrentPreviewSceneChanged {
        scene: Option<String>,
    },
}

impl From<StudioChange> for EngineEvent {
    fn from(change: StudioChange) -> Self {
        match change {
            StudioChange::Mode(enabled) => Self::StudioModeStateChanged { enabled },
            StudioChange::Preview(scene) => Self::CurrentPreviewSceneChanged { scene },
        }
    }
}

/// Studio mode as one consistent reading: the flag, the preview and program scenes (name and
/// index in the same collection) and whether the GPU is rebuilding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StudioSnapshot {
    /// The engine publishes a preview target the shell can display ([`studio::studio_available`]).
    pub available: bool,
    pub enabled: bool,
    pub preview: Option<(usize, String)>,
    pub program: Option<(usize, String)>,
    /// A GPU device rebuild is in progress (`EngineStatus::gpu_recovering`).
    pub recovering: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OutputStatus {
    pub active: bool,
    /// Ferrous encodes this output on the GPU itself and FFmpeg only writes it out (zero copy).
    /// `false` while active means FFmpeg does the encoding from raw frames. Meaningless when the
    /// output is not active, and for the virtual camera (which has no encoder).
    pub zero_copy: bool,
    pub reconnecting: bool,
    /// Where the output is in its life (`starting`/`running`/`stopping`/`stopped`/`failed`/
    /// `cancelled`). For a live output this is the output crate's own phase; a recovery gap reports
    /// `starting`/`failed` from the retry state; a stopped output keeps its terminal phase until
    /// the next start.
    pub phase: OutputPhase,
    pub elapsed: Duration,
    pub bitrate_kbps: f32,
    pub speed: f32,
    pub frames_written: u64,
    pub frames_skipped: u64,
    /// Encoded packets the output's consumer dropped because the muxer could not keep up (E4): a
    /// file with a non-zero count is valid but has a gap. 0 for an FFmpeg-encoded output and for a
    /// clean run. The final count is in [`last_stop`](Self::last_stop).
    pub packets_dropped: u64,
    /// Bytes handed to the muxer: video/audio written to FFmpeg's pipe, or NV12 written to the
    /// virtual camera's region. 0 until the output has written something.
    pub bytes_written: u64,
    /// Bytes the muxer has produced (FFmpeg's `size=`), monotonic — what a shell should show as
    /// "written". 0 until FFmpeg's first progress line; the exact final size is in
    /// [`last_stop`](Self::last_stop).
    pub bytes_output: u64,
    /// The replay ring's contents, for the replay output.
    pub replay: Option<ReplayBuffer>,
    /// The last stop's report, once that output stopped: final bytes, terminal status and error.
    /// Cleared when the output starts again.
    pub last_stop: Option<StopReport>,
}

#[derive(Clone, Debug, Default)]
pub struct EngineStatus {
    pub render_ms: f32,
    pub fps: f32,
    /// Frames the compositor itself missed its deadline on.
    pub lagged_frames: u64,
    pub recording: OutputStatus,
    /// The vertical companion file (`RecordSettings::vertical_too`), when the main recording has
    /// one. `reconnecting` is always false here: a vertical-file failure is dropped, not retried
    /// (see `Outputs::record_vertical`'s doc comment); `active` alone tells whether it is still
    /// writing.
    pub recording_vertical: OutputStatus,
    pub streaming: OutputStatus,
    /// The replay buffer (main canvas). The vertical buffer, when on, adds its own encoder; its
    /// numbers are not reported separately yet.
    pub replay: OutputStatus,
    /// The virtual camera: `active` while it is registered, `frames_written`/`bytes_written` are
    /// frames and NV12 bytes a camera app has accepted.
    pub vcam: OutputStatus,
    /// Per-frame encode submission time of the busiest running output, EMA-smoothed in ms (the
    /// Stats dock's ENCODE readout), or `None` while nothing encodes.
    ///
    /// The worst of the running outputs is reported (the encoder that would drop a frame first), so
    /// one number describes the pipeline. For FFmpeg-encoded outputs it is the write of the composed
    /// frame into FFmpeg's encoder input (pipe write plus FFmpeg's input back-pressure); for
    /// zero-copy NVENC outputs it is the session's own `nvEncEncodePicture` submission, including
    /// the collection of the oldest in-flight picture when the bitstream pool is full. It never
    /// includes FFmpeg's mux/network or a GPU read-back, and it is a CPU clock around the
    /// submission, not a per-frame GPU query.
    pub encode_ms: Option<f32>,
    pub recording_path: Option<PathBuf>,
    pub recording_vertical_path: Option<PathBuf>,
    /// "GPU: `<adapter>`" or "CPU".
    pub renderer: String,
    /// GPU time of the main compositing pass (GPU compositor with timestamp support).
    pub gpu_ms: Option<f32>,
    /// GPU time Ferrous's own timed work took over the last second, in milliseconds per second (10
    /// is 1 % of the time): both canvases' whole submissions plus the shell's window pass, the
    /// `gpu busy` figure of the perf log. Side renders (the studio preview, the multiview sheet) and
    /// the video encoder's own hardware are not in it. `None` while timings are off
    /// ([`Engine::set_gpu_timestamps`]) or the adapter cannot time its work.
    pub gpu_busy_ms_per_s: Option<f32>,
    /// GPU time of the last studio preview compose (a side render into the preview target's ring),
    /// when timestamps are collected. `None` when no preview target composed recently.
    pub preview_gpu_ms: Option<f32>,
    /// Worst frame time in the last second.
    pub max_frame_ms: f32,
    /// Milliseconds the render thread last spent blocked waiting for the GPU read-back.
    pub gpu_wait_ms: f32,
    /// Frames given up because the GPU didn't finish them in time (0 on a healthy system).
    pub gpu_stalls: u64,
    /// The GPU device was lost (removed, reset or destroyed). Stage 1 of M2 only detects and reports
    /// this; nothing is rebuilt yet, so it stays true until the engine restarts.
    pub gpu_device_lost: bool,
    /// What was recorded when it was lost (wgpu's reason and message, or the error text).
    pub gpu_loss_reason: Option<String>,
    /// The device epoch: 1 at start, +1 for every compositor rebuild after a loss. Everything opened
    /// from the compositor's device under an earlier epoch (shared textures, fences, encoder groups)
    /// is dead once this moves.
    pub gpu_epoch: u64,
    /// A loss is recorded and the rebuild has not finished (`gpu_device_lost` is true meanwhile).
    pub gpu_recovering: bool,
    /// Compositor rebuilds since start.
    pub gpu_resets: u64,
    /// The rebuilds gave up on the GPU: the CPU compositor is in use until restart.
    pub gpu_cpu_fallback: bool,
    /// The last rebuild: how long no picture was produced (ms), how many in-process encoder outputs
    /// were failed into M3's restart, and how many copies of the last picture the FFmpeg-process
    /// outputs were given to cover the gap.
    pub gpu_gap_ms: u64,
    pub gpu_outputs_restarted: u32,
    pub gpu_frames_repeated: u32,
    /// Pipeline work counters accumulated since startup (see `ferrous_render::PipelineCounters`).
    pub pipeline: PipelineCounters,
    /// Number of frames `pipeline` covers: divide a counter by it for a per-frame figure.
    pub pipeline_frames: u64,
    /// Live state of the three audio device slots (mic, desktop, monitor): what is open, its
    /// generation, and the follow/lost/returned counters (§14.15). Filled by
    /// [`Engine::status`], not by the render loop.
    pub audio_devices: Vec<ferrous_audio::AudioDeviceState>,
    /// What the Link GPU picture path is doing (AUDIT-LINK-FULL C8/L9, §14.17): the decoders'
    /// per-picture decision state, the two counters that separate "a consumer asked for pixels" from
    /// "the path is broken", and the L10 blit/copy counters. Filled by the render loop's supervise
    /// tick.
    pub link_gpu: LinkGpuState,
}

/// Ferrous Link pictures kept on the GPU, as a shell can show it (AUDIT-LINK-FULL C8/L9).
///
/// The switch is process-wide (one "Keep Link pictures on the GPU" setting for every hardware Link),
/// so this is one state and not one per receiver; `receivers` says how many decoders it covers.
/// `state` is how the decoders are doing with it:
///
/// * `"off"` - not wanted (the setting is off, or the compositor cannot take shared pictures);
/// * `"on"` - pictures are being published on the GPU (or the next one will be);
/// * `"cooling"` - a publication failed and the retry schedule is waiting (`retry_in_ms`);
/// * `"adapter-wait"` - the compositor draws on another adapter; the decoder rebuilds at the next
///   keyframe (`rebuilds` counts those);
/// * `"gave-up"` - six failures in a row; pictures are read into memory until the compositor's
///   device changes (which gives the path another session);
/// * `"cpu-requested"` - a consumer polled for readable pixels and cleared the preference; the engine
///   re-asserts it after [`ferrous_link::PIXELS_REQUEST_GRACE`] (`cpu_requests`/`rearms` count the
///   requests and the re-asserts).
///
/// It is not a per-receiver breakdown: the decoders are identified by their adapter, not by the scene
/// item they belong to (that needs the receiver to carry the flag; see §14.17).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkGpuState {
    /// The setting is on and the compositor can take shared textures.
    pub enabled: bool,
    /// The compositor's adapter (the LUID the decoders were told to follow).
    pub adapter_luid: Option<i64>,
    pub state: &'static str,
    /// Hardware Link decoders running right now.
    pub receivers: u32,
    /// Consumers that asked for readable pixels (and so cleared the preference), and the times the
    /// engine re-asserted its own choice after the grace.
    pub cpu_requests: u64,
    pub rearms: u64,
    /// Pictures whose GPU publication failed, in a row and over the session, and the last reason.
    pub failures: u64,
    pub consecutive_failures: u32,
    pub last_error: Option<String>,
    /// Pictures read into memory because every ring slot was still held by a consumer (not a fault).
    pub slot_busy: u64,
    /// Pictures published on the GPU, ones read into memory, and the split of the published ones
    /// between a blit straight into the ring slot (L10) and a copy.
    pub on_gpu: u64,
    pub in_memory: u64,
    pub direct: u64,
    pub copies: u64,
    /// Decoder devices rebuilt on the compositor's adapter (a device change, or the compositor
    /// answering after the decoder opened).
    pub rebuilds: u64,
    /// Milliseconds until the next attempt while `"cooling"`.
    pub retry_in_ms: u32,
}

/// Completion of an asynchronous stop.
///
/// A stop closes a file/connection on a helper thread (FFmpeg gets 15 s to flush before it is
/// killed; even a wedged muxer detaches its writer threads after two more seconds, so the whole
/// stop is bounded by [`STOP_BOUND`]). The engine hands the caller one message: `Ok` once the file
/// or connection is finalised, `Err` with the reason when finalising failed. Dropping the receiver
/// never cancels the stop; it only makes the result unobserved. The final byte count, terminal
/// status and A/V drift travel in [`OutputStatus::last_stop`] (an [`OutputStatus`] snapshot taken
/// after the receiver fired carries them), so a caller that needs bytes, not just success, reads
/// the status rather than the file.
///
/// This is per-call rather than an [`EngineEvent`] because events are shared, unordered with respect
/// to other callers and carry only text: the shell that asked for a stop needs *its* stop's result,
/// in order, while its worker is already parked on it.
pub type StopCompletion = Receiver<anyhow::Result<()>>;

/// A start's cancellation token.
///
/// Hand the same token to a start and to the control path that accepts a stop: the start checks it
/// while it waits for the render thread to attach a GPU encoder (up to three seconds) and inside the
/// output's own FFmpeg spawn, so a stop accepted during `Starting` aborts the spawn instead of
/// waiting for it and then tearing the fresh output down. Clones share the flag.
pub use ferrous_output::StartCancel;
/// How one stream destination started.
#[derive(Clone, Debug)]
pub struct DestinationReport {
    pub name: String,
    /// The engine's reason as text when the destination could not start.
    pub result: Result<(), String>,
}

/// Per-destination outcome of a stream start: the main stream plus every enabled destination.
///
/// Reporting each separately lets a caller keep a partially successful session alive, name the
/// destination that failed (instead of one flattened `Result`) and drive its own state exactly.
#[derive(Clone, Debug, Default)]
pub struct StreamStartReport {
    /// `None` when no main server is configured (only extra destinations were attempted).
    pub main: Option<Result<(), String>>,
    /// One entry per enabled destination, in settings order.
    pub destinations: Vec<DestinationReport>,
}

impl StreamStartReport {
    /// Something is live: the session is worth keeping.
    pub fn any_live(&self) -> bool {
        self.main.as_ref().is_some_and(Result::is_ok)
            || self.destinations.iter().any(|d| d.result.is_ok())
    }

    /// Nothing was attempted at all.
    pub fn is_empty(&self) -> bool {
        self.main.is_none() && self.destinations.is_empty()
    }

    /// `main: reason` and `Name: reason` for every failure, in start order.
    pub fn failures(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(Err(error)) = &self.main {
            out.push(format!("main: {error}"));
        }
        out.extend(self.destinations.iter().filter_map(|d| match &d.result {
            Err(error) => Some(format!("{}: {error}", d.name)),
            Ok(()) => None,
        }));
        out
    }
}

struct CachedSource {
    config: SourceConfig,
    source: Option<Box<dyn Source>>,
    /// For an auto-sized browser: the live size its capture is taken at (see `CaptureSize`).
    capture: Option<ferrous_capture::browser::CaptureSize>,
    last_attempt: Instant,
    error: Option<String>,
    size: (u32, u32),
    /// The source's own mixer channel, kept alive with the source.
    audio: Option<Arc<ferrous_audio::AudioChannel>>,
    /// The item audio block last applied to `audio`. `None` after a (re)start or while the
    /// channel was released, so the whole block is applied again rather than only what changed.
    audio_applied: Option<AudioBlock>,
    filters: ferrous_render::filters::VideoFilterChain,
    /// FILTERS-AB: the *staged* chain's own object, so the preview plans a second chain instead of
    /// planning the applied one (which would reload the LUT cache and flip the model's settings
    /// every frame). It plans against the same background-removal model as `filters`: one model, one
    /// thread, one mask per item.
    filters_preview: ferrous_render::filters::VideoFilterChain,
    filter_error: Option<String>,
    perf: SourcePerf,
    /// This frame's accumulated cost (source, composite, gpu).
    acc: (f32, f32, f32, bool),
    /// Since when the source hasn't been needed (not on screen).
    idle_since: Option<Instant>,
    /// A start running on a helper thread: the settings it was started with, its mixer channel and
    /// where its result arrives. Dropping this abandons the start (the source is dropped on arrival).
    starting: Option<PendingStart>,
    /// Last seen visibility and when it changed, for show / hide transitions.
    shown: Option<(bool, Instant)>,
    /// The cursor image last built for this source, keyed by the capture's shared image. A moving
    /// cursor whose shape did not change reuses the frame (and with it the compositor's texture);
    /// the per-compose cost is then just the position in the sprite's transform.
    #[cfg(windows)]
    cursor: Option<(std::sync::Arc<ferrous_capture::CursorImage>, VideoFrame)>,
    /// The source's own `frame_serial` at the last compose: equal means it produced no new picture.
    /// `None` is "the source cannot tell", which the static gate treats as always-changing.
    frame_serial: Option<u64>,
    /// The cursor overlay last composed, so a pointer move on an otherwise still source still
    /// forces a compose (DXGI reports those without a new desktop image).
    cursor_key: Option<(i32, i32, i32, i32, usize)>,
    /// What the engine last told the source it needs (AUDIT-CAPTURE finding 5). Kept so a change can
    /// force one compose on a video resume even for a source whose `frame_serial` does not move.
    activity: ferrous_capture::SourceActivity,
}

/// The per-item audio block as last **applied** to a source's mixer channel.
///
/// The item is the persisted document; the channel atomic is the live authority. The engine
/// re-applies this block only when it differs from the last one applied, so a channel-only edit (a
/// Qt fader drag, a hotkey, the remote protocol) is not reverted by the next frame, while a
/// collection reload, an OBS import, an undo or another pane's edit still reaches the channel on
/// the next pass. Cost is one six-word comparison per cached source per frame: no lock, no
/// allocation, nothing on the mixer thread.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AudioBlock {
    volume: f32,
    muted: bool,
    balance: f32,
    tracks: u32,
    monitor: u8,
    sync_ms: u32,
}

impl AudioBlock {
    fn of(item: &ferrous_core::SceneItem) -> Self {
        Self {
            volume: item.audio_volume,
            muted: item.audio_muted,
            balance: item.audio_balance,
            tracks: item.audio_tracks,
            monitor: item.audio_monitor,
            sync_ms: item.audio_sync_ms,
        }
    }

    /// The block as the channel should hear it with its groups above it: the faders multiply (the
    /// product stays inside the mixer's 0 to 2 range) and any muted group mutes the member. The
    /// item itself is not changed, so ungrouping or unmuting the group restores its own settings.
    fn through_groups(mut self, groups: Option<&(f32, bool)>) -> Self {
        if let Some(&(volume, muted)) = groups {
            self.volume = (self.volume * volume).clamp(0.0, 2.0);
            self.muted |= muted;
        }
        self
    }

    /// Writes the block to the channel: fader, mute, balance, tracks, monitoring and sync offset.
    /// Balance is a post-fader pan in `ferrous-audio`, applied before the meters, the monitor sum
    /// and the track sends, so it changes the channel's contribution and never the fader's range.
    fn apply(self, channel: &ferrous_audio::AudioChannel) {
        channel.set_volume(self.volume);
        channel.set_balance(self.balance);
        channel.set_muted(self.muted);
        channel.set_tracks(self.tracks);
        channel.set_monitor(monitor_mode(self.monitor));
        channel.set_delay_ms(self.sync_ms);
    }
}

struct LaunchedSource {
    source: Box<dyn Source>,
    /// Set for an auto-sized browser, whose capture size can follow the item while it runs.
    capture: Option<ferrous_capture::browser::CaptureSize>,
}

type StartResult = anyhow::Result<LaunchedSource>;

struct PendingStart {
    config: SourceConfig,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    rx: crossbeam_channel::Receiver<StartResult>,
}

/// Sources that start instantly are made on the render thread; everything else (capture, media,
/// devices, browser, plugins, images to decode, a Link to connect) starts on a helper thread, so a
/// slow driver, a hung window or a big file can never hold up rendering, and with it every recording,
/// stream and Link.
fn starts_instantly(config: &SourceConfig) -> bool {
    matches!(
        config,
        SourceConfig::Color { .. } | SourceConfig::TestPattern { .. } | SourceConfig::Text { .. }
    )
}

/// How long an unseen source keeps running, so switching back and forth
/// between scenes (or toggling an item) stays instant.
const IDLE_GRACE: Duration = Duration::from_secs(10);

/// Sources that can bring sound with them. They keep running while visible on either layout, because
/// what is heard doesn't depend on which canvas draws the picture.
///
/// Public so the FFI's source list (`ferrous_source_audio_json`) and any editor agree with the
/// capture wiring instead of duplicating the predicate.
pub fn may_have_audio(config: &SourceConfig) -> bool {
    matches!(
        config,
        SourceConfig::Media { .. }
            | SourceConfig::VideoDevice { .. }
            | SourceConfig::ApplicationAudio { .. }
            | SourceConfig::LinkReceiver { .. }
            | SourceConfig::ObsPlugin { .. }
            | SourceConfig::GameCapture {
                capture_audio: true,
                ..
            }
    )
}

/// Which canvases are being drawn, from the last frame: the program scene's items only need to run for
/// a canvas that shows them (an item can be visible on the main layout and hidden on the vertical one, or
/// the other way round).
#[derive(Clone, Copy, PartialEq, Debug)]
struct CanvasUse {
    main: bool,
    vertical: bool,
}

impl CanvasUse {
    /// Both, which is the safe reading when nothing is known yet (or nothing is drawn at all).
    const BOTH: Self = Self {
        main: true,
        vertical: true,
    };

    fn from_frame(main_drawn: bool, vertical_drawn: bool) -> Self {
        // Nothing drawn is a real state after the first frame (minimised/preview off): sources can
        // rest. The caller starts with `BOTH` before it knows what will be drawn.
        Self {
            main: main_drawn,
            vertical: vertical_drawn,
        }
    }
}

/// [`CanvasUse`] over the last moments instead of one frame. A preview slower than the canvas (30 of
/// 60 frames) draws every other frame: read from a single frame, its sources would be "on screen" and
/// "off screen" in turn, which re-checks every source each frame and lets the still-scene gate take a
/// playing source for a hidden one.
struct CanvasSeen {
    main: Instant,
    vertical: Instant,
}

impl CanvasSeen {
    /// Longer than the slowest preview's interval.
    const HOLD: Duration = Duration::from_secs(1);

    fn new(now: Instant) -> Self {
        Self {
            main: now,
            vertical: now,
        }
    }

    fn frame(&mut self, now: Instant, drawn: CanvasUse) -> CanvasUse {
        if drawn.main {
            self.main = now;
        }
        if drawn.vertical {
            self.vertical = now;
        }
        CanvasUse {
            main: now.saturating_duration_since(self.main) < Self::HOLD,
            vertical: now.saturating_duration_since(self.vertical) < Self::HOLD,
        }
    }
}

/// Items whose sources should be running: the visible items of every scene
/// on screen (program, studio preview, a transition's outgoing scene, and
/// whatever Ferrous Link outputs send), through nested scenes.
#[cfg(test)]
fn shown_items(
    scenes: &SceneCollection,
    program: usize,
    studio: Option<usize>,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
) -> HashSet<u64> {
    shown_items_for(scenes, program, studio, from, links, CanvasUse::BOTH, None)
}

/// Every item whose source must run (see [`shown_items`]), plus `filter_preview`: FILTERS-AB's
/// watched item, which may be invisible, off canvas or in a scene that is not on air.
#[allow(clippy::too_many_arguments)]
fn shown_items_for(
    scenes: &SceneCollection,
    program: usize,
    studio: Option<usize>,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
    canvases: CanvasUse,
    filter_preview: Option<u64>,
) -> HashSet<u64> {
    // `canvases` is Some for the program scene itself (the one drawn by canvas layout); scenes inside it
    // are drawn with the main layout on both canvases.
    fn walk<'a>(
        sc: &'a ferrous_core::Scene,
        all: &'a SceneCollection,
        seen: &mut Vec<&'a str>,
        out: &mut HashSet<u64>,
        canvases: Option<CanvasUse>,
    ) {
        if seen.contains(&sc.name.as_str()) {
            return;
        }
        seen.push(&sc.name);
        // `walk` expands groups in place and skips the members of a hidden group; a scene without
        // groups iterates its items as before.
        for (item, _) in sc.walk().filter(|(i, group)| match canvases {
            None => i.visible,
            Some(c) => {
                (c.main && i.visible)
                    || (c.vertical && sc.vertical_layout_in(i, group, (1, 1), (1, 1)).1)
                    || (i.visible && may_have_audio(&i.source))
            }
        }) {
            out.insert(item.id);
            match &item.source {
                SourceConfig::Scene { name } => {
                    if let Some(inner) = all.scenes.iter().find(|s| s.name == *name) {
                        walk(inner, all, seen, out, None);
                    }
                }
                // A clone keeps its original running.
                SourceConfig::Clone { source } => {
                    out.insert(*source);
                }
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    let mut roots: Vec<&ferrous_core::Scene> = Vec::new();
    roots.extend(studio.and_then(|i| scenes.scenes.get(i)));
    roots.extend(from);
    for l in links {
        match l {
            ferrous_core::LinkSourceTarget::Scene { name } => {
                roots.extend(scenes.scenes.iter().find(|s| s.name == *name))
            }
            ferrous_core::LinkSourceTarget::Source { name } => {
                out.extend(
                    scenes
                        .scenes
                        .iter()
                        .flat_map(|s| &s.items)
                        .filter(|i| i.name == *name)
                        .map(|i| i.id),
                );
            }
            ferrous_core::LinkSourceTarget::Program => {}
        }
    }
    for sc in roots {
        walk(sc, scenes, &mut Vec::new(), &mut out, None);
    }
    if let Some(sc) = scenes.scenes.get(program) {
        walk(sc, scenes, &mut Vec::new(), &mut out, Some(canvases));
    }
    out.extend(filter_preview);
    out
}

/// The items viewers may hear: the program scene's, those of the scene it is coming from, what a
/// Link sends, and anything the person listens to themselves. A scene that is only lined up in
/// studio mode or shown in a multiview tile runs too, but is not among them.
fn heard_items(
    scenes: &SceneCollection,
    program: usize,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
    canvases: CanvasUse,
) -> HashSet<u64> {
    let mut out = shown_items_for(scenes, program, None, from, links, canvases, None);
    let kept = scenes
        .scenes
        .iter()
        .flat_map(|s| &s.items)
        .filter(|i| i.audio_monitor != 0);
    out.extend(kept.map(|i| i.id));
    out
}

/// The subset of [`shown_items_for`] that must actually **produce video**: the items drawn by a
/// canvas (main/vertical layout), a studio scene, a transition's outgoing scene, a Link target, a
/// multiview tile (added by the caller) or the filter A/B preview.
///
/// The difference from `shown_items_for` is the "visible item that may have audio" clause: that
/// clause keeps an audio path alive when the item is not drawn, which must not also keep video
/// acquisition running (AUDIT-CAPTURE finding 5). A hidden, audio-monitored source is told
/// `audio` only; a `keep_running` source is told neither and parks itself for an instant re-show.
#[allow(clippy::too_many_arguments)]
fn video_items_for(
    scenes: &SceneCollection,
    program: usize,
    studio: Option<usize>,
    from: Option<&ferrous_core::Scene>,
    links: &[ferrous_core::LinkSourceTarget],
    canvases: CanvasUse,
    filter_preview: Option<u64>,
) -> HashSet<u64> {
    fn walk<'a>(
        sc: &'a ferrous_core::Scene,
        all: &'a SceneCollection,
        seen: &mut Vec<&'a str>,
        out: &mut HashSet<u64>,
        canvases: Option<CanvasUse>,
    ) {
        if seen.contains(&sc.name.as_str()) {
            return;
        }
        seen.push(&sc.name);
        for (item, group) in sc.walk() {
            let video = match canvases {
                None => item.visible,
                Some(c) => {
                    (c.main && item.visible)
                        || (c.vertical && sc.vertical_layout_in(item, &group, (1, 1), (1, 1)).1)
                }
            };
            if !video {
                continue;
            }
            out.insert(item.id);
            match &item.source {
                SourceConfig::Scene { name } => {
                    if let Some(inner) = all.scenes.iter().find(|s| s.name == *name) {
                        walk(inner, all, seen, out, None);
                    }
                }
                SourceConfig::Clone { source } => {
                    out.insert(*source);
                }
                _ => {}
            }
        }
    }

    let mut out = HashSet::new();
    let mut roots: Vec<&ferrous_core::Scene> = Vec::new();
    roots.extend(studio.and_then(|i| scenes.scenes.get(i)));
    roots.extend(from);
    for l in links {
        match l {
            ferrous_core::LinkSourceTarget::Scene { name } => {
                roots.extend(scenes.scenes.iter().find(|s| s.name == *name))
            }
            ferrous_core::LinkSourceTarget::Source { name } => {
                out.extend(
                    scenes
                        .scenes
                        .iter()
                        .flat_map(|s| &s.items)
                        .filter(|i| i.name == *name)
                        .map(|i| i.id),
                );
            }
            ferrous_core::LinkSourceTarget::Program => {}
        }
    }
    for sc in roots {
        walk(sc, scenes, &mut Vec::new(), &mut out, None);
    }
    if let Some(sc) = scenes.scenes.get(program) {
        walk(sc, scenes, &mut Vec::new(), &mut out, Some(canvases));
    }
    out.extend(filter_preview);
    out
}

/// What the engine should tell a source it needs. Video is the `video_items_for` membership; audio
/// follows the existing `shown` set (which includes the audio-capable off-canvas clause and every
/// video item) or an explicit audio monitor. Video is never wider than `shown`.
fn source_activity(
    item: &ferrous_core::SceneItem,
    video: bool,
    shown: bool,
) -> ferrous_capture::SourceActivity {
    ferrous_capture::SourceActivity {
        video,
        audio: shown || item.audio_monitor != 0,
    }
}

struct StreamRetry {
    config: OutputConfig,
    attempts: u32,
    at: Instant,
    /// A reconnect is running on a helper thread.
    starting: bool,
}

struct ExtraStream {
    name: String,
    vertical: bool,
    cfg: OutputConfig,
    output: Option<Output>,
    attempts: u32,
    retry_at: Option<Instant>,
    /// A reconnect is running on a helper thread.
    starting: bool,
}

/// A record or replay output that failed and may be restarted (M3).
///
/// The failed output is gone (dropped on a helper thread, its file left exactly as FFmpeg closed
/// it); this keeps what a restart needs. Record restarts write a **new** segment named
/// `… (recovered).mkv` (then ` (recovered 2)`); a replay restart opens a fresh ring directory.
/// The policy is bounded: `1/2/4/8` s delays, [`ferrous_output::MAX_OUTPUT_RECOVERIES`] attempts,
/// and non-recoverable failures (bad path, full disk, unsupported codec) never schedule one.
struct OutputRecovery {
    /// The configuration of the output that failed, with its **original** target. Each restart
    /// derives a new path/directory from it, so the failed file is never appended to or replaced.
    cfg: OutputConfig,
    /// Replay ring generation the next restart will use (2 = the first restart; the original
    /// buffer is generation 1).
    generation: u32,
    /// Recovery attempts started so far.
    attempts: u32,
    /// When the next attempt may run.
    at: Instant,
    /// A restart is running on a helper thread.
    starting: bool,
    /// Set when a restarted output is live: if it survives until then, its next failure starts the
    /// backoff at 1 s again instead of continuing the previous streak.
    healthy_at: Option<Instant>,
    /// The failure that took the output down (class + message, the existing taxonomy).
    failure: ferrous_output::OutputFailure,
}

/// What an [`OutputRecovery`] belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputKind {
    Record,
    Replay,
    ReplayVertical,
}

/// A stopped output being dropped off the render thread, plus a replay directory to remove once
/// its FFmpeg has exited (a new ring generation never writes into the old one).
struct Retired {
    out: Output,
    dir: Option<PathBuf>,
}

/// The virtual camera while it's on: frames go to a worker that converts
/// them to the camera's NV12 format and writes the shared region.
///
/// The worker also owns the Windows camera object (it creates, starts and removes it), so the
/// camera never crosses threads; see [`vcam_worker`] for the apartment requirement.
struct VirtualCamera {
    tx: crossbeam_channel::Sender<VideoFrame>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    status: Arc<VcamStats>,
    /// When the camera was registered: the elapsed time in [`EngineStatus::vcam`].
    started: Instant,
    last_sent: Instant,
}

/// Virtual camera state for the UI.
#[derive(Default)]
pub struct VcamStats {
    /// A camera app has the camera open (the shared region is connected).
    pub connected: std::sync::atomic::AtomicBool,
    pub frames: std::sync::atomic::AtomicU64,
    /// NV12 bytes written into the camera's region.
    pub bytes: std::sync::atomic::AtomicU64,
}

impl Drop for VirtualCamera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            // The worker removes the camera from the system before it exits, so the join also
            // guarantees nothing is left registered.
            let _ = t.join();
        }
    }
}

/// The recording's configured (never suffixed) path and FFmpeg, kept for the final join of the
/// recovered segments (M3 follow-up). `enabled` is the setting as it was when this recording began.
struct RecordJoinTarget {
    base: PathBuf,
    /// The vertical companion's configured path (`X-vertical.mkv`), when the session has one. Its
    /// recovered twins (`X (recovered)-vertical.mkv`, …) are derived from the main segments, so a
    /// recovered pair is joined as a pair instead of leaving the user with two vertical files and
    /// one joined main.
    vertical_base: Option<PathBuf>,
    ffmpeg: PathBuf,
    enabled: bool,
}

#[derive(Default)]
struct Outputs {
    vcam: Option<VirtualCamera>,
    extras: Vec<ExtraStream>,
    replay_vertical: Option<(Output, PathBuf)>,
    replay: Option<(Output, PathBuf)>,
    record: Option<Output>,
    record_path: Option<PathBuf>,
    /// The primary recording reads the vertical renderer (`OutputMode::Vertical`), not the main
    /// canvas. Set when the recording starts; the render loop feeds `vcanvas` and the main canvas
    /// does not count this output as a reason to compose.
    record_primary_vertical: bool,
    /// The recording as configured (before any `(recovered)` suffix), for the join on the final stop.
    record_base: Option<RecordJoinTarget>,
    /// The vertical companion file (`RecordSettings::vertical_too`), when the main recording has
    /// one. Started and stopped alongside `record`/`record_path`, but has no M3 bounded-restart of
    /// its own: a failure here is dropped and warned about, never retried, and never takes `record`
    /// down with it (see `docs/archive/wip/vertical-record/REPORT.md`).
    record_vertical: Option<Output>,
    record_vertical_path: Option<PathBuf>,
    stream: Option<Output>,
    /// The primary stream reads the vertical renderer (`OutputMode::Vertical`), same rule as
    /// [`Self::record_primary_vertical`].
    stream_primary_vertical: bool,
    stream_retry: Option<StreamRetry>,
    /// The configuration of the running record output, for an M3 restart.
    record_cfg: Option<OutputConfig>,
    /// The vertical companion's configuration (same settings, vertical canvas), kept so a record
    /// recovery can bring it back with the main file instead of leaving it dead (see
    /// `Restart::Record`). `None` when the session has no vertical companion.
    record_vertical_cfg: Option<OutputConfig>,
    /// The configurations of the running replay buffers (main and vertical), for an M3 restart.
    replay_cfg: Option<OutputConfig>,
    replay_vertical_cfg: Option<OutputConfig>,
    /// A failed record/replay output waiting for (or making) a bounded restart. Kept while the
    /// output is down so `is_recording()`/`is_replay_active()` stay true and the status reports
    /// `reconnecting`.
    record_retry: Option<OutputRecovery>,
    replay_retry: Option<OutputRecovery>,
    replay_vertical_retry: Option<OutputRecovery>,
    /// The last stop's report per output, kept after the output object is gone so a status
    /// snapshot can still carry the final bytes and terminal status. Cleared on the next start.
    record_last_stop: Option<StopReport>,
    record_vertical_last_stop: Option<StopReport>,
    stream_last_stop: Option<StopReport>,
    replay_last_stop: Option<StopReport>,
    vcam_last_stop: Option<StopReport>,
    /// A Save pressed while the replay buffer restarts (after a rebuild or an error): it runs once the
    /// restarted ring has been filling for [`QUEUED_SAVE_SETTLE`].
    replay_queued_save: Option<QueuedReplaySave>,
}

/// How long a restarted replay ring fills before a queued Save runs: long enough for the first
/// segment to be finished, so the clip is the picture since the restart and not an empty ring.
const QUEUED_SAVE_SETTLE: Duration = Duration::from_millis(1500 * REPLAY_SEGMENT_SECS as u64);

/// A Save the user asked for while the replay buffer was restarting. The path and the completion were
/// handed back at once; the clip is written when the new ring exists (`take_due_replay_save`).
struct QueuedReplaySave {
    /// Set when the restarted ring first exists: the save runs after it has filled for a moment.
    not_before: Option<Instant>,
    /// When to stop waiting for the restarted ring's first segment and report a real error.
    give_up_at: Option<Instant>,
    /// Writes the clip(s) from the restarted ring (and the vertical ring, when there is one).
    run: Box<dyn FnOnce(PathBuf, Option<PathBuf>) + Send>,
    /// Reports that the save will never run (the buffer was stopped or could not come back).
    cancel: Box<dyn FnOnce(String) + Send>,
}

/// How long a queued Save keeps waiting for the restarted ring's first segment before it reports
/// that no clip could be written. Longer than a segment plus the encoder's start, short enough that
/// the UI's completion is not left hanging.
const QUEUED_SAVE_GIVE_UP: Duration = Duration::from_secs(25);

/// Whether the ring has written a segment: `save_replay` concatenates `.ts` files, so this is the
/// exact condition for a clip to exist.
fn ring_has_segment(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .any(|e| e.path().extension().is_some_and(|x| x == "ts"))
        })
        .unwrap_or(false)
}

/// What the supervisor does with a queued Save on this pass.
enum QueuedSaveStep {
    Wait,
    Run(QueuedReplaySave, PathBuf, Option<PathBuf>),
    Cancel(QueuedReplaySave),
}

/// Decides, under the outputs lock, whether the queued Save runs, waits or is given up.
fn take_due_replay_save(o: &mut Outputs, now: Instant) -> QueuedSaveStep {
    if o.replay_queued_save.is_none() {
        return QueuedSaveStep::Wait;
    }
    let Some((_, dir)) = o.replay.as_ref() else {
        // No ring: wait while a restart is pending; give up when none is.
        if o.replay_retry.is_none() {
            if let Some(queued) = o.replay_queued_save.take() {
                return QueuedSaveStep::Cancel(queued);
            }
        }
        return QueuedSaveStep::Wait;
    };
    let dir = dir.clone();
    if o.replay_vertical_retry.is_some() {
        return QueuedSaveStep::Wait;
    }
    let vdir = o.replay_vertical.as_ref().map(|(_, d)| d.clone());

    // Decide with a short borrow, so taking the queued save afterwards does not fight it.
    let decision = {
        let Some(queued) = o.replay_queued_save.as_mut() else {
            return QueuedSaveStep::Wait;
        };
        match queued.not_before {
            None => {
                queued.not_before = Some(now + QUEUED_SAVE_SETTLE);
                queued.give_up_at = Some(now + QUEUED_SAVE_GIVE_UP);
                QueuedSaveStep::Wait
            }
            Some(due) if now < due => QueuedSaveStep::Wait,
            Some(_) => {
                // The restart's encoder writes its first `.ts` a moment after the output starts;
                // `save_replay` concatenates those files, so "no file yet" would make the clip
                // fail with "the replay buffer is empty". Wait for the first segment instead.
                let has_clip =
                    ring_has_segment(&dir) && vdir.as_ref().is_none_or(|d| ring_has_segment(d));
                if has_clip {
                    QueuedSaveStep::Run(
                        o.replay_queued_save
                            .take()
                            .expect("checked above that a save is queued"),
                        dir,
                        vdir,
                    )
                } else if queued.give_up_at.is_some_and(|at| now >= at) {
                    QueuedSaveStep::Cancel(
                        o.replay_queued_save
                            .take()
                            .expect("checked above that a save is queued"),
                    )
                } else {
                    queued.not_before = Some(now + Duration::from_millis(250));
                    QueuedSaveStep::Wait
                }
            }
        }
    };
    decision
}

/// Everything a replay save needs besides the ring directories, so it can run now or later.
struct ReplaySaveJob {
    ffmpeg: PathBuf,
    secs: u32,
    fmt: ferrous_core::RecordingFormat,
    events: Sender<EngineEvent>,
    path: PathBuf,
    vertical_path: PathBuf,
    result: Sender<anyhow::Result<()>>,
}

/// Writes the clip from `dir` (and the vertical clip from `vdir`) in the background; the result goes
/// to the job's completion once both are done.
fn spawn_replay_save(job: ReplaySaveJob, dir: PathBuf, vdir: Option<PathBuf>) {
    let ReplaySaveJob {
        ffmpeg,
        secs,
        fmt,
        events,
        path,
        vertical_path,
        result,
    } = job;
    let finaliser = Arc::new(Finaliser::new(result, 1 + usize::from(vdir.is_some())));
    if let Some(vdir) = vdir {
        let (ffmpeg, events, finaliser) = (ffmpeg.clone(), events.clone(), finaliser.clone());
        thread::spawn(move || {
            let result = ferrous_output::save_replay(
                &ffmpeg,
                &vdir,
                secs,
                REPLAY_SEGMENT_SECS,
                &vertical_path,
                fmt,
            );
            match &result {
                Ok(()) => {
                    let _ = events.try_send(EngineEvent::Info(format!(
                        "Vertical clip saved: {}",
                        vertical_path.display()
                    )));
                }
                Err(e) => {
                    let _ =
                        events.try_send(EngineEvent::Error(format!("Vertical clip failed: {e}")));
                }
            }
            finaliser.finish(result);
        });
    }
    thread::spawn(move || {
        let result =
            ferrous_output::save_replay(&ffmpeg, &dir, secs, REPLAY_SEGMENT_SECS, &path, fmt);
        match &result {
            Ok(()) => {
                let _ = events.try_send(EngineEvent::Info(format!(
                    "Replay saved: {}",
                    path.display()
                )));
            }
            Err(e) => {
                let _ = events.try_send(EngineEvent::Error(format!("Replay save failed: {e}")));
            }
        }
        finaliser.finish(result);
    });
}

/// The outputs fed by the program picture: record, stream, replay and the non-vertical extra
/// streams. (The vertical canvas has its own renderer and its own read-back decision.)
///
/// A primary output started in [`OutputMode::Vertical`] is **not** here: it reads `vcanvas`, like a
/// vertical destination, so the main canvas has no reason to compose for it.
fn program_outputs(o: &Outputs) -> Vec<&Output> {
    o.record
        .iter()
        .filter(|_| !o.record_primary_vertical)
        .chain(o.stream.iter().filter(|_| !o.stream_primary_vertical))
        .chain(o.replay.iter().map(|(x, _)| x))
        .chain(
            o.extras
                .iter()
                .filter(|e| !e.vertical)
                .filter_map(|e| e.output.as_ref()),
        )
        .collect()
}

/// The outputs fed by the vertical picture: the vertical companion, the vertical replay buffer, a
/// vertical destination stream and a primary started in [`OutputMode::Vertical`].
///
/// The counterpart of [`program_outputs`]: used for the per-frame vertical demand and, like it, for
/// the canvas-resize deferral (a live output that reads the canvas at its own size pins it).
fn vertical_outputs(o: &Outputs) -> Vec<&Output> {
    o.replay_vertical
        .iter()
        .map(|(r, _)| r)
        .chain(o.record_vertical.iter())
        .chain(o.record.iter().filter(|_| o.record_primary_vertical))
        .chain(o.stream.iter().filter(|_| o.stream_primary_vertical))
        .chain(
            o.extras
                .iter()
                .filter(|e| e.vertical)
                .filter_map(|e| e.output.as_ref()),
        )
        .collect()
}

/// The message both the primary and the destination path give when `Vertical` was chosen without a
/// vertical canvas (`video.vertical`).
const VERTICAL_OFF: &str = "turn on the vertical canvas in Settings > Video";

/// What one start of the primary stream or recording is made of, decided by [`Settings::output`].
///
/// The two start paths (`Control::start_streaming_report`, `Control::start_recording_cancellable`)
/// and their tests read this one mapping, so a mode cannot mean one thing for a stream and another
/// for a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrimaryPlan {
    /// Canvas the primary is composed from (the video settings' `base_*`).
    base: (u32, u32),
    /// Encoder input size (the video settings' `output_*`).
    output: (u32, u32),
    /// The primary reads the vertical renderer (and any GPU encoder attaches to it).
    vertical: bool,
    /// `Some(size)`: also write the vertical companion file off the vertical canvas. Only `Both`.
    companion: Option<(u32, u32)>,
}

/// The primary canvas/size rule.
///
/// * `Vertical`: the vertical canvas is the primary; no vertical canvas is a hard start error with
///   the destination path's message. The encoder input follows the vertical canvas unless
///   `record_size` says otherwise (an explicit recording size always wins).
/// * `Landscape`/`Both`: the main canvas is the primary, exactly as before this mode existed.
/// * The companion is written only by `Both`, and only when a vertical canvas exists (it is what the
///   companion is composed from).
fn primary_plan(s: &Settings, record_size: Option<(u32, u32)>) -> anyhow::Result<PrimaryPlan> {
    let Some((base_w, base_h)) = s.output.primary_canvas(&s.video) else {
        anyhow::bail!(VERTICAL_OFF);
    };
    let vertical = s.output.primary_is_vertical();
    let output = match record_size {
        Some((w, h)) => (w & !1, h & !1),
        None if vertical => (base_w, base_h),
        None => (s.video.output_width & !1, s.video.output_height & !1),
    };
    let companion = s
        .output
        .writes_vertical_companion()
        .then_some(s.video.vertical)
        .flatten();
    Ok(PrimaryPlan {
        base: (base_w, base_h),
        output,
        vertical,
        companion,
    })
}

/// The outputs that a restart of the render thread would pull out from under.
///
/// Every one of them is bound to the running pipeline: recording, streaming and replay hold an
/// encoder attached to the compositor, and the virtual camera is fed by the render loop. Used by
/// [`Engine::apply_settings`] to refuse a pipeline change while any is live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LiveOutputs {
    record: bool,
    stream: bool,
    replay: bool,
    vcam: bool,
}

impl LiveOutputs {
    /// Why an apply that restarts the pipeline is refused, or `None` when none is live.
    fn restart_refusal(self) -> Option<String> {
        let mut names = Vec::new();
        if self.record {
            names.push("recording");
        }
        if self.stream {
            names.push("streaming");
        }
        if self.replay {
            names.push("the replay buffer");
        }
        if self.vcam {
            names.push("the virtual camera");
        }
        let last = names.pop()?;
        let listed = if names.is_empty() {
            last.to_string()
        } else {
            format!("{} and {last}", names.join(", "))
        };
        Some(format!(
            "stop {listed} before changing video or audio devices"
        ))
    }
}

impl Outputs {
    /// The outputs bound to the current pipeline (record, stream and its retries/destinations,
    /// replay and its vertical twin, virtual camera).
    fn live(&self) -> LiveOutputs {
        LiveOutputs {
            record: self.record.is_some() || self.record_retry.is_some(),
            stream: self.stream.is_some() || self.stream_retry.is_some() || !self.extras.is_empty(),
            replay: self.replay.is_some()
                || self.replay_vertical.is_some()
                || self.replay_retry.is_some()
                || self.replay_vertical_retry.is_some(),
            vcam: self.vcam.is_some(),
        }
    }
}

/// A source's (size, last error) for the UI.
type SourceInfo = ((u32, u32), Option<String>);

struct Shared {
    /// Replaced (not mutated) on change, so the render loop takes a
    /// pointer copy each frame instead of deep-cloning every scene.
    scenes: Mutex<Arc<SceneCollection>>,
    /// Transient per-item placements for a canvas drag in progress (see
    /// [`ferrous_render::TransformOverrides`]). Replaced, not mutated, when the shell publishes a
    /// new draft, so the render loop takes one pointer copy per frame like `scenes`. Never part of
    /// `scenes`: a drag cannot reach the saved project, the history or the dirty flag.
    overrides: Mutex<Arc<ferrous_render::TransformOverrides>>,
    preview: Mutex<Option<Arc<PreviewFrame>>>,
    /// The program preview as a texture on the window's own device, when the compositor shares it.
    window_preview: Mutex<Option<WindowPreview>>,
    /// The same for the vertical canvas.
    window_vertical_preview: Mutex<Option<WindowPreview>>,
    /// The same for Studio Mode's pane.
    window_studio_preview: Mutex<Option<WindowPreview>>,
    source_info: Mutex<HashMap<u64, SourceInfo>>,
    outputs: Mutex<Outputs>,
    status: Mutex<EngineStatus>,
    /// Last started stream, for auto-reconnect. `None` once the user stops.
    stream_config: Mutex<Option<OutputConfig>>,
    /// Ferrous Link outputs.
    links: Mutex<Vec<ActiveLink>>,
    /// A Link restart after a device rebuild is running on its helper thread (only one at a time);
    /// `links_again` records a second rebuild that arrived meanwhile.
    links_busy: AtomicBool,
    links_again: AtomicBool,
    /// In-process encoders that died under a Link (see [`LinkEncoderFailures`]).
    link_encoder_failures: Mutex<LinkEncoderFailures>,
    /// Set once the rebuilt Link encoders are attached: the render loop then forces a keyframe on
    /// every Link session that holds static frames, as it does when a receiver first connects.
    link_keyframe_due: AtomicBool,
    perf: Mutex<HashMap<u64, SourcePerf>>,
    sysmon: ferrous_sysmon::SystemMonitor,
    /// The GPU device the render thread last ran on, for the thread that replaces it (R7): a
    /// video-settings change that only needs new textures re-initialises on this device instead of
    /// creating a D3D12 one. Written when a render loop exits, taken by the next one.
    render_handoff: Mutex<Option<ferrous_render::DeviceHandoff>>,
    /// The live `VideoSettings`, replaced (not mutated) by [`Engine::apply_settings`] (R7
    /// follow-up), so the render loop takes one `Arc` copy per frame instead of being re-spawned
    /// for an fps or canvas change. Seeded by `spawn_render`.
    video: Mutex<Arc<ferrous_core::VideoSettings>>,
    /// Bumped whenever `video` is replaced (while its lock is held, so a reader's pointer and
    /// generation can never disagree). The loop compares it once a frame and applies the diff.
    video_generation: AtomicU64,
    /// Studio mode preview scene index, and its rendered frame.
    studio_scene: Mutex<Option<usize>>,
    /// FILTERS-AB: the preview target's other source — one item alone, the pane's comparison. `None`
    /// leaves the target to studio mode's staging scene (the only source before the A/B existed).
    /// Studio mode wins when both are requested: one ring cannot show two pictures.
    filter_preview: Mutex<Option<FilterPreview>>,
    /// What the render loop last did with that request (the pane's stale badge reads this).
    filter_preview_status: Mutex<FilterPreviewStatus>,
    /// The transition the render loop is playing, polled by the shell (never awaited).
    /// Updated once per rendered frame; see `crate::transition`.
    transition: Mutex<TransitionStatus>,
    /// Set by a device loss so the render loop drops a transition that was mid-flight instead of
    /// drawing it from a dead device (`DESIGN-TRANSITIONS.md` §8).
    transition_abort: AtomicBool,
    /// Latched by the same loss and cleared when the next transition starts: the state readout
    /// reports `aborted: "device-lost"` until then, even across the frames after the drop.
    transition_aborted: AtomicBool,
    /// Studio mode's owner: the enabled flag and the preview scene's name. `studio_scene` above is
    /// derived from it (and from the scene list) and is what the render loop reads. Lock order is
    /// `scenes`, then `studio`, then `studio_scene`; the render loop never holds two of them.
    studio: Mutex<StudioState>,
    studio_preview: Mutex<Option<Arc<PreviewFrame>>>,
    preview_cfg: Mutex<PreviewConfig>,
    /// Requested shareable preview per target (`None` = off), including the vertical target the
    /// vertical renderer hosts. The render thread creates the rings.
    shared_preview_cfg: Mutex<[Option<SharedPreviewConfig>; CanvasTarget::SLOTS]>,
    /// Latest submitted shared slot per target, polled by the shell. Each published generation
    /// holds a lease while published.
    shared_preview: Mutex<[Option<PublishedSharedPreview>; CanvasTarget::SLOTS]>,
    /// Whether the active renderer can host a shared ring at all (set from the compositor probe,
    /// cleared when the device is rebuilt or the renderer falls back to the CPU). Studio mode's
    /// FFI availability bit reads this: a build with the render half still cannot show a preview
    /// pane on a compositor that cannot share a texture.
    studio_preview_ring: AtomicBool,
    /// Whether the current renderer reported support, and why not.
    shared_preview_support: Mutex<SharedPreviewSupport>,
    /// Sources the UI asked to retry (a plugin host that gave up). Drained by `sync_sources`.
    source_retry: Arc<Mutex<HashSet<u64>>>,
    /// Running Link receivers by scene item id. The render thread publishes them from
    /// `sync_sources`; the UI thread reads the quality window through [`Engine::link_receivers`].
    link_receivers: Arc<Mutex<LinkReceivers>>,
    /// Generations acquired by consumers but not released yet (keeps retired rings alive).
    shared_preview_leases: Mutex<HashMap<u64, SharedPreviewLease>>,
    /// The last few seconds of frame timings.
    frame_times: Mutex<std::collections::VecDeque<FrameSample>>,
    /// Called after a new preview is published (the UI wakes on it rather
    /// than polling at the preview rate).
    frame_notify: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    vertical_preview: Mutex<Option<Arc<PreviewFrame>>>,
    /// Multiview: while on, every scene is rendered small, one every 100 ms.
    multiview: AtomicBool,
    /// Collect GPU pass timestamps only while a stats consumer wants them (P1-4). Off unless a
    /// Stats/Performance dock asked ([`Engine::set_gpu_timestamps`]) or the environment did
    /// (`FERROUS_GPU_STATS`/`FERROUS_PERF_LOG`, held by `gpu_timestamps_forced`). The render loop
    /// mirrors the effective value into its compositors, so no environment lookup happens per frame.
    gpu_timestamps: AtomicBool,
    /// `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG`: the numbers were asked for before any dock could ask,
    /// so a dock closing can never turn them off (the evidence tools rely on that).
    gpu_timestamps_forced: bool,
    /// The app shell's own UI-pass GPU time (microseconds) and the number of pass timestamps that
    /// produced it, summed since the perf log last read them (D8 / GPU-STRESS). Only the eframe
    /// shell reports it (see [`Engine::report_ui_gpu`]); the Qt shell leaves both at zero.
    ui_gpu_us: AtomicU64,
    ui_gpu_samples: AtomicU64,
    multiview_thumbs: Mutex<Vec<Option<Arc<PreviewFrame>>>>,
    /// Multiview tier (b): the grid's request (`Some` = the dock is open and a visible pane holds
    /// it), the sheet publication the shell leases, and what the render loop last did with it. The
    /// sheet is **not** in `shared_preview_cfg`: it is not a canvas target and must not reach
    /// `force_base`.
    multiview_grid: Mutex<Option<MultiviewGrid>>,
    multiview_sheet: Mutex<Option<PublishedSharedPreview>>,
    multiview_status: Mutex<MultiviewStatus>,
    /// The sheet as a texture on the **window's** own device, when the compositor shares it: the
    /// slot the sheet last published, handed to the shell to sample directly (no read-back and no
    /// copy, exactly like [`Self::window_preview`]).
    window_multiview_sheet: Mutex<Option<WindowPreview>>,
    /// Whether the renderer draws on the window's device and can host the sheet ring at all: the
    /// shell's "can I present the tile sheet" bit ([`Engine::window_multiview_sheet_supported`]).
    /// Set from the compositor probe, cleared when the device is rebuilt.
    window_multiview_ready: AtomicBool,
    /// Set by a shell that **displays** the sheet without leasing it (the egui window samples the
    /// window-device texture). A lease holder keeps the preview target composing; a window
    /// texture has no lease to hold, so this stands in for one: while it is set and the grid is
    /// requested, the sheet keeps publishing on its due ticks even with no consumer.
    multiview_displayed: AtomicBool,
    /// Source projectors and source screenshots: the item being watched, and its picture (filters
    /// applied, at its own size up to the canvas size).
    source_watch: Mutex<Option<u64>>,
    source_view: Mutex<Option<Arc<PreviewFrame>>>,
    stop: AtomicBool,
    /// Outputs waiting for the render thread to start their GPU encoder (it owns the compositor).
    encoder_requests: Mutex<Vec<EncoderRequest>>,
    /// GPU encoder outputs currently attached to a shared session (P0-1/P0-2). Dropping a lease
    /// stops its drain thread, which detaches the consumer; the last detach closes the session.
    encoder_leases: Mutex<Vec<EncoderLease>>,
    events: Sender<EngineEvent>,
}

impl Shared {
    /// Tells the window a new picture is ready. The lock is let go before the call.
    fn notify_frame(&self) {
        let notify = self.frame_notify.lock().clone();
        if let Some(notify) = notify {
            notify();
        }
    }

    /// Forget every window-preview picture: the program canvas, the vertical canvas and the
    /// multiview sheet.
    ///
    /// Called wherever the pictures stop being *produced* — the render thread exits, a compositor
    /// is rebuilt or its device is lost, the compositor draws on a device of its own. The shell
    /// re-points its egui texture on a generation change and otherwise keeps what it registered
    /// (`app/src/app/preview.rs::register_window_preview`), so a slot left holding the last picture
    /// would keep a texture nobody draws into any more on screen. "No preview" is a state the shell
    /// already handles: it falls back to the uploaded frame (the CPU path) or shows "Starting…".
    ///
    /// **Safe while a frame is in flight.** Each slot holds a [`WindowPreview`], whose `texture` is a
    /// `wgpu::Texture` handle (an `Arc` internally). Dropping the slot drops only the *engine's*
    /// handle; a consumer that is still drawing (the shell's egui-wgpu registration) owns its own
    /// clone, and wgpu keeps the resource alive until the submitted work completes. Nothing here
    /// frees, rewrites or invalidates the texture.
    ///
    /// Not a timer: a compositor that *can* publish but has nothing new (a still scene, a memoised
    /// composition) must keep its last picture, which is still the current one. The trigger is
    /// "cannot produce", never "has not produced recently".
    fn clear_window_previews(&self) {
        *self.window_preview.lock() = None;
        *self.window_vertical_preview.lock() = None;
        *self.window_studio_preview.lock() = None;
        *self.window_multiview_sheet.lock() = None;
    }

    /// The drag overrides for one composition, with anything stale dropped first.
    ///
    /// Called once per rendered frame. The map is not shared at this point (the previous frame's
    /// copy is gone), so pruning is in place and allocation-free; an entry that expired is simply
    /// dropped, which is the one thing that can change the picture here. `get` on the returned map
    /// costs one hash lookup per visible item and reads no clock.
    fn transform_overrides(&self) -> Arc<ferrous_render::TransformOverrides> {
        let mut slot = self.overrides.lock();
        if !slot.is_empty() {
            let dropped = Arc::make_mut(&mut *slot).prune(Instant::now());
            if dropped {
                log::debug!("dropped a canvas drag override nothing refreshed");
            }
        }
        slot.clone()
    }

    /// Drops the GPU encoder leases for `kind` and returns one "flushed" flag per released output.
    ///
    /// Each lease's drain thread flushes and drains on its next poll, then sets its flag; the caller
    /// waits on the flags (bounded) *before* stopping the output, so the pictures the encoder still
    /// held reach the muxer instead of being refused (E3 in
    /// `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`). Cheap and non-blocking: dropping a lease only sets an
    /// atomic flag, so the UI thread can do it.
    fn release_encoder_leases(&self, kind: EncoderKind) -> Vec<Arc<AtomicBool>> {
        let mut released = Vec::new();
        self.encoder_leases.lock().retain(|l| {
            if l.kind == kind {
                released.push(Arc::clone(&l.done));
                false
            } else {
                true
            }
        });
        released
    }

    /// [`Self::release_encoder_leases`] for every kind: the engine is going away and every output's
    /// tail must get the same chance to reach its muxer before the outputs are stopped.
    fn release_all_encoder_leases(&self) -> Vec<Arc<AtomicBool>> {
        let mut released = Vec::new();
        for lease in self.encoder_leases.lock().drain(..) {
            released.push(Arc::clone(&lease.done));
        }
        released
    }
}

/// The write lock's last `install_scenes` hold, in nanoseconds (R12's instrument: the exact
/// duration a scene rebuild blocks the render loop's `shared.scenes.lock()` read). Test-only: the
/// production path pays nothing. Read through [`LAST_SCENE_SWAP_HOLD_NS`]; the tests that use it
/// serialise with a module lock so two swaps cannot overwrite each other's reading.
#[cfg(test)]
static LAST_SCENE_SWAP_HOLD_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Drops every drag override (see [`TransformOverrides`]).
///
/// Called when the picture the overrides were made for is gone: a new scene collection (a switch, an
/// item removal, an undo, a loaded project) or a rebuilt compositor. This is the safety net that
/// keeps a placement left behind — a gesture the shell never finished, a panic between publishing it
/// and clearing it — off the canvas; the shell also removes its own entry on release and on Escape,
/// and an entry nothing refreshes expires (`OVERRIDE_TTL`).
fn clear_drag_overrides(slot: &Mutex<Arc<ferrous_render::TransformOverrides>>) {
    Arc::make_mut(&mut *slot.lock()).clear();
}

/// R12: publishes `scenes` into `slot` without holding the write lock for the deep work.
///
/// `scenes` is a whole [`SceneCollection`] (every scene, every item and source), and the render loop
/// reads this slot once a frame (`shared.scenes.lock().clone()`). So the equality check and the
/// `Arc::new(scenes.clone())` run with **no lock held**; the lock covers only the `Arc` swap and
/// `on_swap`, which the engine uses for the `scenes -> studio -> studio_scene` section (the studio
/// index must never name a collection the render loop cannot see yet).
///
/// Returns `false` when the slot already holds an equal collection: nothing is published and
/// `on_swap` is not called. Because `new` is complete before the lock is taken, a concurrent reader
/// sees the old collection or the new one, never a partially built one.
fn install_scenes(
    slot: &Mutex<Arc<SceneCollection>>,
    scenes: &SceneCollection,
    on_swap: impl FnOnce(&Arc<SceneCollection>, &Arc<SceneCollection>),
) -> bool {
    // Deep work outside the lock: one `Arc` clone here, the whole collection below.
    let previous = slot.lock().clone();
    if *previous == *scenes {
        return false;
    }
    let new = Arc::new(scenes.clone());
    let mut guard = slot.lock();
    #[cfg(test)]
    let held_since = Instant::now();
    let old = std::mem::replace(&mut *guard, new.clone());
    on_swap(&old, &new);
    #[cfg(test)]
    LAST_SCENE_SWAP_HOLD_NS.store(held_since.elapsed().as_nanos() as u64, Ordering::Relaxed);
    true
}

pub struct Engine {
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    soundboard: Arc<SoundboardEngine>,
    render: Option<JoinHandle<()>>,
    events: Receiver<EngineEvent>,
    settings: Settings,
}

const MAX_RECONNECTS: u32 = 10;
const REPLAY_SEGMENT_SECS: u32 = 2;

/// A GPU encoder for the render thread to attach to a compositor encoder group.
struct EncoderRequest {
    /// Attach to the vertical canvas's renderer instead of the program's.
    vertical: bool,
    config: ferrous_render::ferrous_nvenc::Config,
    /// Sharing options (D5 exclusions, packet queue bound, hold-static) for this output.
    options: ferrous_render::EncoderGroupOptions,
    /// Set when the caller gave up waiting (a stop during the start): the render thread answers
    /// without attaching an encoder, so a cancelled start leaves no session or consumer behind.
    cancel: StartCancel,
    /// The attachment (its own consumer queue) or the reason the session could not be opened.
    /// Also carries the device epoch the session was opened under, so a start that raced a rebuild can
    /// tell its session is on the old device.
    reply: Sender<Result<(ferrous_render::EncoderAttachment, u64), String>>,
}

/// What a GPU encoder lease belongs to; releasing a lease detaches that output's consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EncoderKind {
    Record,
    Stream,
    Replay,
    /// A Ferrous Link sender; owned by its [`ActiveLink`], not by an output.
    Link,
}

/// Owns one output's end of a shared GPU encoder session.
///
/// The drain thread polls `stop`; dropping the lease (an output stopped) makes the drain flush the
/// session, take what it still held, and only then [`Consumer::detach`] — so the consumer does not
/// wait for a packet that may never come, and the encoder's tail is not refused. `done` is set by
/// that thread once the flush is over, so the stop path can wait for the tail (bounded) before it
/// closes the muxer. Dropping is only an atomic store, so it is safe from the UI thread.
struct EncoderLease {
    kind: EncoderKind,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl Drop for EncoderLease {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Waits (bounded) for the released outputs' encoders to finish their end-of-stream flush.
///
/// The bound is [`ferrous_nvenc::share::FLUSH_BOUND`] plus one poll: in the normal case this returns
/// as soon as the drain thread is done (a dozen bitstreams on the encoder's own thread), and in the
/// wedged case it expires and the stop continues exactly as it did before E3 — without the tail, with
/// a warning naming the bound. Never called on the render thread.
fn wait_for_encoder_flush(done: &[Arc<AtomicBool>], what: &str) -> bool {
    use ferrous_render::ferrous_nvenc::share::{DRAIN_POLL, FLUSH_BOUND};
    let bound = FLUSH_BOUND + DRAIN_POLL;
    let deadline = Instant::now() + bound;
    for flag in done {
        while !flag.load(Ordering::Acquire) {
            if Instant::now() >= deadline {
                log::warn!(
                    "{what}: the GPU encoder did not flush within {} ms; stopping without the \
                     pictures it still held (the file ends early)",
                    bound.as_millis()
                );
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
    true
}

/// The terminal event for a saved output (E4).
///
/// A clean stop says "[Recording saved: path]". A stop whose muxer could not keep up says
/// "saved with gaps" and names the count and the resource that was too slow, instead of reporting a
/// clean stop: the file is kept (never truncated or deleted), but the user has to know its video
/// has a hole. It is an [`EngineEvent::Error`] so the shell surfaces it; the wording still says
/// "saved", never "failed", because the output itself finalised.
fn saved_event(saved: String, report: &StopReport) -> EngineEvent {
    let Some(note) = &report.gap_note else {
        return EngineEvent::Info(saved);
    };
    let line = match saved.split_once(": ") {
        Some((lead, rest)) => {
            format!("{lead} with gaps: {rest} — {note}. Nothing was truncated or deleted.")
        }
        None => format!("{saved} with gaps — {note}. Nothing was truncated or deleted."),
    };
    EngineEvent::Error(line)
}

/// Where the GPU encoder's packets go before and after the FFmpeg muxer is up.
enum SinkState {
    /// Muxer not started yet: keep packets (the first is the keyframe everything depends on).
    Waiting(Vec<ferrous_output::EncodedFrame>),
    Ready(ferrous_output::PacketSink),
    Cancelled,
}

/// The profile an output target gets, and its replay segment length in seconds (0 otherwise).
///
/// This is the only place the mapping lives: [`zero_copy_config`] applies it to the encoder
/// configuration and `start_zero_copy` logs it, so a session's identity cannot drift from its
/// target.
fn target_profile(target: &Target) -> (ferrous_render::ferrous_nvenc::TargetProfile, u32) {
    use ferrous_render::ferrous_nvenc::TargetProfile;
    match target {
        Target::File { .. } => (TargetProfile::Record, 0),
        Target::Stream { .. } => (TargetProfile::Live, 0),
        Target::Replay { segment_secs, .. } => (TargetProfile::Replay, (*segment_secs).max(1)),
    }
}

/// The zero-copy (in-process NVENC) settings for an output, if it can use that path: an NVIDIA
/// encoder, the setting on, the GPU renderer, no HDR and no custom FFmpeg encoder options.
fn zero_copy_config(
    cfg: &OutputConfig,
) -> Option<(ferrous_render::ferrous_nvenc::Config, &'static str)> {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Rate};
    let v = &cfg.video;
    let e = &cfg.encoder;
    if !v.zero_copy_encoding
        || v.renderer == ferrous_core::RendererMode::Cpu
        || !e.custom_args.trim().is_empty()
    {
        return None;
    }
    let (codec, format) = match e.encoder.as_str() {
        "h264_nvenc" => (Codec::H264, "h264"),
        "hevc_nvenc" => (Codec::Hevc, "hevc"),
        "av1_nvenc" => (Codec::Av1, "obu"),
        _ => return None,
    };
    let fps = v.fps.max(1);
    let q = e.quality.clamp(1, 51) as u8;
    let rate = match e.rate_control {
        ferrous_core::RateControl::Cbr => Rate::Cbr(e.bitrate_kbps.max(100)),
        ferrous_core::RateControl::Vbr => Rate::Vbr(e.bitrate_kbps.max(100)),
        ferrous_core::RateControl::Quality => Rate::Quality(q),
        ferrous_core::RateControl::Cqp => Rate::Cqp(q),
    };
    // A preset name that is neither the catalog's default nor `p1`..`p7` (another vendor's, or a
    // typo in a hand-edited settings file) declines the in-process path instead of silently
    // encoding at p5; the FFmpeg path passes the same string on and reports it, so the two paths
    // agree about what the user asked for.
    let preset = ferrous_encode::preset_number(&e.encoder, &e.preset)?;
    let config = Config {
        codec,
        // P0-6 for the in-process encoder: the BGRA slots and the canvas→slot copy are made at
        // this size when the encoder attaches, and the video processor scales the slot to `output`
        // when they differ. Composing at the encoded size (rather than the base canvas) makes that
        // copy 1:1 at the size the encoder wants and keeps the slots that size — measured 118 MB of
        // VRAM and 24 MB/frame of copies on a 4K canvas with a 1080p stream.
        input: ferrous_output::encoder_input_size(v),
        output: ferrous_output::encoder_input_size(v),
        fps,
        rate,
        preset,
        keyframe_interval_frames: e.keyframe_interval_secs.max(1) * fps,
        // The target profile sets look-ahead, multipass and B-frame references (and caps the replay
        // GOP); these are caller-neutral values until it does.
        lookahead: false,
        multipass: false,
        bframes: e.b_frames.min(4),
        b_ref: false,
    };
    // The one place the encoder's target identity is chosen: a stream session and a record session
    // get different settings (and therefore different sessions on one shared NV12 ring), while two
    // outputs of the same target and settings get the same hash and share one session.
    let (profile, segment_secs) = target_profile(&cfg.target);
    let mut config = config.with_profile(profile, segment_secs);
    // `effort` is the user's override of the profile's latency knobs. `Auto` keeps them; the two
    // explicit values are the measured low-GPU profile and its opposite.
    match e.effort {
        ferrous_core::EncoderEffort::Auto => {}
        ferrous_core::EncoderEffort::Quality => {
            config.lookahead = true;
            config.multipass = true;
            config.b_ref = true;
        }
        ferrous_core::EncoderEffort::Balanced => {
            config.lookahead = false;
            config.multipass = false;
            config.b_ref = false;
            // The measured low-GPU profile has no B-frames at all; forcing the count here makes
            // the setting mean what its help says even if the caller configured some.
            config.bframes = 0;
        }
    }
    Some((config, format))
}

/// Starts an output, encoding on the GPU inside Ferrous when it can (see [`zero_copy_config`]) and
/// through FFmpeg otherwise; any failure on the GPU path falls back to FFmpeg.
fn start_output(
    shared: &Shared,
    audio: &AudioEngine,
    cfg: OutputConfig,
    cancel: &StartCancel,
) -> anyhow::Result<Output> {
    start_output_on(shared, audio, cfg, false, cancel)
}

/// The preset an encoder will actually use, when the configured one does not apply to it.
///
/// The catalog is the one authority on what a preset name means (its list is what `args.rs` passes
/// to FFmpeg and what the driver parses). `None` means "pass the configured preset through": it is
/// empty (the encoder's default), it is one of this encoder's, or the encoder is unknown to the
/// catalog (then FFmpeg's own verdict is the only one that counts).
fn corrected_preset(encoder: &str, preset: &str) -> Option<(&'static str, String)> {
    let info = ferrous_encode::catalog::find(encoder)?;
    let configured = preset.trim();
    if configured.is_empty()
        || info
            .presets
            .iter()
            .any(|p| p.eq_ignore_ascii_case(configured))
    {
        return None;
    }
    Some((info.default_preset, configured.to_string()))
}

/// A settings file (or a caller that sets only `encoder`) carries one `preset` string, chosen for
/// whichever encoder was selected when it was written. Switching the encoder without rewriting it
/// leaves a name the new one cannot parse, and then **no** output of that encoder starts: NVENC
/// refuses `-preset veryfast` ("Error applying encoder options: Invalid argument"), while
/// `zero_copy_config` declines the in-process path for the same reason, so the start falls through
/// to an FFmpeg command that dies a moment later (measured 2026-12-08: a zero-copy recording
/// stopped 0.42 s after start, `encoder`, never restarted — and with it the M2 stage 3 suite).
///
/// A preset this encoder does list is passed through untouched: the rule is never to substitute one
/// the user *did* choose (see `ferrous_encode::preset_number`). A preset from another family cannot
/// apply to this encoder at all — the shell rewrites it when the encoder changes — so its only
/// possible meaning here is "the encoder's default", and using that default on **both** the
/// in-process and FFmpeg paths is what keeps the output running. The correction is never silent:
/// it is logged and reported as an engine event.
fn resolve_preset_for_encoder(shared: &Shared, cfg: &mut OutputConfig) {
    let Some((corrected, configured)) = corrected_preset(&cfg.encoder.encoder, &cfg.encoder.preset)
    else {
        return;
    };
    log::warn!(
        "{}: preset {:?} is not one of this encoder's; using {:?}",
        cfg.encoder.encoder,
        configured,
        corrected
    );
    let _ = shared.events.try_send(EngineEvent::Info(format!(
        "{}: preset \"{configured}\" does not apply to this encoder; using \"{corrected}\"",
        cfg.encoder.encoder
    )));
    cfg.encoder.preset = corrected.to_string();
}

/// Runs the process-wide FFmpeg capability probes the first output needs.
///
/// Both are cached by binary fingerprint and single-flight, so after the first call this is a
/// stat plus a mutex, not a spawn. The shell calls it after the first frame is presented; an
/// output start calls it too, so a Go Live that beats the first present still has the
/// `-thread_queue_size` answer (it runs inline once). The encoder probe stays asynchronous: the
/// start path has never waited for it (E13).
fn warm_ffmpeg_probes(ffmpeg: &std::path::Path) {
    ferrous_output::prewarm_ffmpeg(ffmpeg);
    drop(ferrous_encode::probe_async(ffmpeg));
}

/// [`start_output`] for an output of the vertical canvas (`vertical`) or of the program picture.
fn start_output_on(
    shared: &Shared,
    audio: &AudioEngine,
    mut cfg: OutputConfig,
    vertical: bool,
    cancel: &StartCancel,
) -> anyhow::Result<Output> {
    if cancel.is_cancelled() {
        anyhow::bail!("the start was cancelled");
    }
    // Before either path reads `cfg.encoder`: a preset from another encoder family is a settings
    // left-over, not a choice, and it would fail both paths (see `resolve_preset_for_encoder`).
    resolve_preset_for_encoder(shared, &mut cfg);
    // E13: the shell warms these after the first frame; Go Live can beat it, so make sure the
    // probes have run before the start path reads their caches. After the warm this is a stat and
    // a mutex; the first output of a launch that never warmed pays the probe here, exactly as it
    // did when `Engine::start` ran it inline.
    warm_ffmpeg_probes(&cfg.ffmpeg);
    // E13: when the encoder probe's verdict is already there, an encoder this FFmpeg build does
    // not even list fails the start here, with the probe's own evidence, instead of spawning a
    // muxer that cannot encode. The probe itself is never waited for: the start path has never
    // waited, which is why the first start after launch costs the same as the second. A *failed
    // test encode* is deliberately not acted on (the GPU may have been busy).
    if let Some(probe) = ferrous_encode::cached_probe(&cfg.ffmpeg) {
        if probe.is_absent(&cfg.encoder.encoder) {
            anyhow::bail!(
                "{} is not in this FFmpeg build ({}); choose another encoder in Settings",
                cfg.encoder.encoder,
                probe.ffmpeg_version
            );
        }
    }
    if let Some((config, format)) = zero_copy_config(&cfg) {
        match start_zero_copy(shared, audio, &cfg, config, format, vertical, cancel) {
            Ok(out) => return Ok(out),
            Err(e) => {
                // The session limit is not something FFmpeg can route around: its NVENC needs one
                // of the same GPU sessions, so the fallback would spawn a process that fails the
                // same way a moment later (and used to be retried five times, E6). Fail the start
                // here with the cause and the fix instead.
                if let Some(hint) = capacity_refusal(&format!("{e:#}")) {
                    return Err(anyhow::anyhow!("{e:#}; {hint}"));
                }
                log::warn!("GPU encoder not used ({e}); encoding through FFmpeg");
            }
        }
    }
    if let Some(why) = zero_copy_blocker(&cfg) {
        log::warn!("GPU encoder not used ({why}); encoding through FFmpeg");
    }
    // A stop accepted while the GPU encoder was being tried must not spawn FFmpeg behind it.
    if cancel.is_cancelled() {
        anyhow::bail!("the start was cancelled");
    }
    let out = Output::start_cancellable(cfg.clone(), subscribe_all(audio, &cfg), cancel)?;
    // The token can be set between the crate's last check and this return; finalise such an
    // output at once so no muxer, thread or file outlives a cancelled start.
    if cancel.is_cancelled() {
        let report = out.stop_report();
        // A file the cancelled start created but never wrote to is removed; a call that passed an
        // existing path is not the engine's case, so frames written is the ownership guard.
        if report.frames_written == 0 {
            if let Target::File { path, .. } = &cfg.target {
                let _ = std::fs::remove_file(path);
            }
        }
        anyhow::bail!("the start was cancelled");
    }
    Ok(out)
}

/// Publishes one zero-copy consumer's dropped-packet count into its output's stats (E4).
///
/// The drain thread samples `Consumer::dropped()` before every packet it hands to the muxer and once
/// more when the stop protocol ends; the sink binds the output's stats when the muxer exists. The
/// stats slot is needed because the drain starts before the output (and its `OutputStats`) does.
/// The final sample is published before the drain sets its `done` flag, and the stop paths wait for
/// that flag (bounded, like the E3 flush) before calling `stop_report`, so the report carries the
/// whole count on a normal stop and the last delivered packet's count if the flush bound expired.
#[derive(Clone, Default)]
struct DropWatch {
    /// The newest count the drain observed, so a stats handle attached late starts from it.
    count: Arc<AtomicU64>,
    stats: Arc<Mutex<Option<Arc<ferrous_output::OutputStats>>>>,
}

impl DropWatch {
    /// One sample from the consumer: publish it live (if the output exists yet) and remember it.
    fn sample(&self, dropped: u64) {
        self.count.store(dropped, Ordering::Relaxed);
        if let Some(stats) = self.stats.lock().as_ref() {
            stats.set_packets_dropped(dropped);
        }
    }

    /// Binds the output's stats once the output exists, seeded with what the drain already saw.
    fn attach(&self, stats: &Arc<ferrous_output::OutputStats>) {
        stats.set_packets_dropped(self.count.load(Ordering::Relaxed));
        *self.stats.lock() = Some(stats.clone());
    }
}

/// Spawns the thread that drains one output's packet queue into its sink.
///
/// The encoder thread only ever appends to the bounded queue; this thread does the (possibly
/// blocking) muxer send, so a slow output never back-pressures the encoder or the render thread
/// (D5 invariant).
///
/// Returns `(stop, done)`: dropping the lease sets `stop`; the thread then runs the stop protocol in
/// [`Consumer::drain_until_end`] (flush the session, take everything it still held, detach), and
/// sets `done` last, so a caller that must close its muxer afterwards can wait for the tail.
/// The per-output sink the packet drain feeds (O2). It takes the hub's shared packet rather than a
/// borrowed slice, so an output keeps the bytes with a refcount instead of copying them.
type DrainSink = Box<dyn FnMut(&ferrous_render::ferrous_nvenc::share::OwnedPacket) -> bool + Send>;

fn spawn_packet_drain(
    attachment: ferrous_render::EncoderAttachment,
    mut sink: DrainSink,
    label: String,
    drops: DropWatch,
) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let (lease, finished) = (stop.clone(), done.clone());
    let spawned = thread::Builder::new()
        .name(format!("gpu-encoder-drain-{label}"))
        .spawn(move || {
            use ferrous_render::ferrous_nvenc::share::{DrainOutcome, FLUSH_BOUND};
            let consumer = attachment.consumer;
            // E4: every delivered packet is a chance to publish a drop that happened while the muxer
            // was behind; the final sample after the drain covers what the last packet missed.
            let mut deliver = |packet: &ferrous_render::ferrous_nvenc::share::OwnedPacket| {
                drops.sample(consumer.dropped());
                sink(packet)
            };
            let outcome = consumer.drain_until_end(&lease, FLUSH_BOUND, &mut deliver);
            drops.sample(consumer.dropped());
            match outcome {
                DrainOutcome::TimedOut => log::warn!(
                    "GPU encoder drain ({label}): the session did not finish its flush within {} ms; \
                     the last pictures it held are not in this output",
                    FLUSH_BOUND.as_millis()
                ),
                DrainOutcome::SinkRefused | DrainOutcome::Closed => {}
                DrainOutcome::Finished | DrainOutcome::Detached => {}
            }
            // Leaves the shared session; the last consumer to detach stops/closes it.
            consumer.detach();
            // Release, so a stop path that waits for this flag (Acquire) also sees the final drop
            // count the sample above published.
            finished.store(true, Ordering::Release);
        });
    if let Err(e) = spawned {
        log::warn!("GPU encoder: could not start the packet drain thread: {e}");
        // Nothing will ever flush or detach: release anyone waiting on the tail at once.
        done.store(true, Ordering::Release);
    }
    (stop, done)
}

/// How long an output's start waits for a zero-copy session to open (E5). The open itself runs on
/// the encoder thread and typically takes tens to a few hundred milliseconds; this is the ceiling
/// for "the driver never came back", after which the start fails with the reason instead of leaving
/// a muxer waiting.
const SESSION_OPEN_BOUND: Duration = Duration::from_secs(5);

fn start_zero_copy(
    shared: &Shared,
    audio: &AudioEngine,
    cfg: &OutputConfig,
    config: ferrous_render::ferrous_nvenc::Config,
    format: &str,
    vertical: bool,
    cancel: &StartCancel,
) -> anyhow::Result<Output> {
    use ferrous_render::ferrous_nvenc::share::OverflowPolicy;

    let state = Arc::new(Mutex::new(SinkState::Waiting(Vec::new())));
    // D5: a live stream keeps the newest pictures and drops the oldest unsent one; a file must not
    // skip ahead in the frame order, so it keeps the oldest and drops the newest. Both are bounded,
    // so a stalled muxer can never grow the queue.
    let live = matches!(cfg.target, Target::Stream { .. });
    let options = ferrous_render::EncoderGroupOptions::new(false)
        .with_queue_capacity(if live { 8 } else { 32 })
        .with_overflow(if live {
            OverflowPolicy::DropOldest
        } else {
            OverflowPolicy::DropNewest
        })
        // No output can change its bitrate while running yet (no such setting); when one can, it
        // must pass `true` here so it never shares a rate-controlled session.
        .with_dynamic_bitrate(false);
    let kind = match cfg.target {
        Target::File { .. } => EncoderKind::Record,
        Target::Stream { .. } => EncoderKind::Stream,
        Target::Replay { .. } => EncoderKind::Replay,
    };
    // Reported in the line below once the output is live: the profile is what the session encodes
    // with, and the GOP is where a replay buffer's short cadence shows up.
    let profile = target_profile(&cfg.target).0;
    let gop = config.keyframe_interval_frames;
    let (reply, rx) = crossbeam_channel::bounded(1);
    shared.encoder_requests.lock().push(EncoderRequest {
        vertical,
        config,
        options,
        cancel: cancel.clone(),
        reply,
    });
    // The attach can take up to three seconds (the render thread owns the compositor). Poll in short
    // slices so a stop accepted meanwhile aborts the wait instead of waiting it out.
    let deadline = Instant::now() + Duration::from_secs(3);
    let (attachment, attach_epoch) = loop {
        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(Ok(attached)) => break attached,
            Ok(Err(error)) => {
                *state.lock() = SinkState::Cancelled;
                anyhow::bail!(error);
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                *state.lock() = SinkState::Cancelled;
                anyhow::bail!("the render thread dropped the encoder request");
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    *state.lock() = SinkState::Cancelled;
                    anyhow::bail!("the start was cancelled before the render thread attached it");
                }
                if Instant::now() >= deadline {
                    *state.lock() = SinkState::Cancelled;
                    anyhow::bail!("the render thread didn't attach it in time");
                }
            }
        }
    };
    // E5: the session opened on the encoder thread, so the render thread is already composing. The
    // start waits here, on its own thread, for the gate: a session that cannot open is this start's
    // error (the message the driver gave, including the NVENC session limit), not a preview that
    // never sees a picture and a muxer left waiting for packets that cannot come.
    let open_deadline = Instant::now() + SESSION_OPEN_BOUND;
    while !attachment.stats.is_open() {
        if let Some(why) = attachment.stats.open_failure() {
            *state.lock() = SinkState::Cancelled;
            // Dropping the attachment detaches the consumer; the group closes on its next tick.
            anyhow::bail!(why);
        }
        if cancel.is_cancelled() {
            *state.lock() = SinkState::Cancelled;
            anyhow::bail!("the start was cancelled before the GPU encoder opened");
        }
        if Instant::now() >= open_deadline {
            *state.lock() = SinkState::Cancelled;
            anyhow::bail!(
                "the GPU encoder did not open within {} s",
                SESSION_OPEN_BOUND.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
    // The drain starts before the muxer: its packets are held in `SinkState::Waiting` (the first is
    // the keyframe everything depends on) until FFmpeg is up.
    // A restarted output needs an IDR at its first packet rather than waiting for the session's
    // natural keyframe: this handle reaches the in-process NVENC session (M3).
    let keyframes: Arc<dyn ferrous_output::KeyframeControl> = {
        let handle = attachment.consumer.keyframe_handle();
        Arc::new(move || handle.request_keyframe())
    };
    // The compressed packets this sink receives come from the session above, so its own
    // encode-submission average is the honest ENCODE number for this output: copy it into the
    // output's stats per packet (no second smoothing, one relaxed store each). See
    // `ferrous_output::OutputStats::set_encode_ms`.
    // E4: the shared session's consumer drops packets when the muxer falls behind (a file keeps the
    // oldest and drops the newest, so the loss punches a hole in a GOP); publish that count into the
    // output's stats so a stop reports the file's gaps instead of a clean stop. The drain samples it
    // per packet and once at the end; the stats handle is attached when the output exists.
    let drops = DropWatch::default();
    let encode_stats = attachment.stats.clone();
    // O2: the drain hands over the hub's `Arc<OwnedPacket>`, not a borrowed slice, so the output
    // shares the packet's bytes (a refcount) instead of copying them once per attached output. The
    // hub still makes the one copy that must exist (bitstream -> owned bytes, before the driver
    // buffer is released); from there the bytes are read-only and immutable, which is what lets any
    // number of outputs - and a queue that holds them past this call - share them safely.
    let sink: DrainSink = {
        let state = state.clone();
        Box::new(move |p| {
            let owned = || ferrous_output::EncodedFrame {
                data: p.data_arc(),
                pts: p.pts,
                dts: p.dts,
                keyframe: p.keyframe,
            };
            let mut st = state.lock();
            match &mut *st {
                SinkState::Waiting(early) => {
                    early.push(owned());
                    // A muxer that never comes: give up after ~10 s of video.
                    early.len() < 600
                }
                SinkState::Ready(out) => {
                    if let Some(ms) = encode_stats.encode_ms() {
                        out.set_encode_ms(ms);
                    }
                    out.send(owned())
                }
                SinkState::Cancelled => false,
            }
        })
    };
    let (stop, done) = spawn_packet_drain(
        attachment,
        sink,
        match cfg.target {
            Target::File { .. } => "record",
            Target::Stream { .. } => "stream",
            Target::Replay { .. } => "replay",
        }
        .to_string(),
        drops.clone(),
    );
    let lease = EncoderLease { kind, stop, done };
    if cancel.is_cancelled() {
        *state.lock() = SinkState::Cancelled;
        // Dropping the lease detaches the consumer and closes the session if it was the last.
        drop(lease);
        anyhow::bail!("the start was cancelled");
    }
    match Output::start_encoded_with_keyframe_cancellable(
        cfg.clone(),
        subscribe_all(audio, cfg),
        format,
        Some(keyframes),
        Some(cancel),
    ) {
        Ok((out, packets)) => {
            if cancel.is_cancelled() {
                // The token was set between the crate's last check and this return: detach the
                // session and finalise the muxer now, so a cancelled start leaves nothing behind.
                *state.lock() = SinkState::Cancelled;
                drop(packets);
                drop(lease);
                let report = out.stop_report();
                if report.frames_written == 0 {
                    if let Target::File { path, .. } = &cfg.target {
                        let _ = std::fs::remove_file(path);
                    }
                }
                anyhow::bail!("the start was cancelled");
            }
            let mut st = state.lock();
            if let SinkState::Waiting(early) = std::mem::replace(&mut *st, SinkState::Cancelled) {
                for p in early {
                    if !packets.send(p) {
                        break;
                    }
                }
            }
            *st = SinkState::Ready(packets);
            drop(st);
            // The output (and its stats) exists: bind the drain's drop counter to it, so the report
            // and the live status carry what the consumer lost while the muxer was behind (E4).
            drops.attach(&out.stats);
            // A start whose session was opened before a rebuild is on the old device: its drain has
            // already ended. Fail it the way the rebuild fails the outputs it can see, so M3 restarts it
            // on the new compositor instead of leaving a muxer waiting for packets that cannot come.
            if shared.status.lock().gpu_epoch != attach_epoch {
                out.stats.fail_classified(
                    ferrous_output::FailureClass::Device,
                    &format!("{REBUILD_FAILURE} while this output was starting"),
                );
            }
            // The lease lives with the running output; releasing it (stop) detaches the consumer.
            shared.encoder_leases.lock().push(lease);
            log::info!(
                "{}: encoding on the GPU inside Ferrous Studio (zero copy), {} profile, gop {} frame(s)",
                cfg.encoder.encoder,
                profile.name(),
                gop
            );
            Ok(out)
        }
        Err(e) => {
            *state.lock() = SinkState::Cancelled;
            // `lease` drops here, which detaches the consumer and closes the session if it was last.
            drop(lease);
            Err(e)
        }
    }
}

/// One [`ferrous_output::AudioFeed`] per mixer track, carrying the mixer's per-subscriber loss
/// counter so the output's stop report can say the output fell behind (see `AudioFeed`).
fn subscribe_all(audio: &AudioEngine, cfg: &OutputConfig) -> Vec<ferrous_output::AudioFeed> {
    cfg.tracks()
        .into_iter()
        .map(|t| {
            let (rx, dropped) = audio.subscribe_track_counted(t);
            ferrous_output::AudioFeed::new(rx, dropped)
        })
        .collect()
}

const RECONNECT_DELAY: Duration = Duration::from_secs(5);

impl Engine {
    pub fn start(settings: Settings, scenes: SceneCollection) -> Self {
        log::info!(
            "engine starting: {}x{} @ {} fps, encoder {}",
            settings.video.base_width,
            settings.video.base_height,
            settings.video.fps,
            settings.record.encoder.encoder
        );
        // E13: the FFmpeg probes (encoder capability and `-thread_queue_size`) are not needed to
        // draw the first frame and cost ~5 ms warm / ~120 ms on a cold disk (the 165 MiB sidecar
        // must be read). The shell warms them after the first frame is presented
        // (`FerrousApp::logic`); an output start also runs them inline, so Go Live in the first
        // 100 ms still gets the cached answers (`start_output_on`). Both are process-wide,
        // single-flight caches, so either path is safe.
        // Free text can hold a pasted secret, so it goes through `scrub`. That is best-effort:
        // only the fields above and this summary may be logged, never a whole settings document.
        log::debug!(
            "engine settings: {}",
            logging::scrub(&format!(
                "stream service {}, record folder {}, {} destination(s), {} link(s)",
                settings.stream.service,
                settings.record.folder.display(),
                settings.destinations.len(),
                settings.links.len()
            ))
        );
        // Bounded: events are tiny and drained every UI frame; if nobody reads them, the newest are dropped.
        let (tx, rx) = crossbeam_channel::bounded(1024); // S6: the plugin folders are scanned by one worker *while* the engine starts, never before
                                                         // it. The registry starts empty and gains entries as the scan publishes them (from the
                                                         // cache on a warm start, without loading any DLL). A source that needs a plugin waits at
                                                         // most `ferrous_plugins::PLUGIN_WAIT_BOUND` for it inside `Instance::new`; `sync_sources`
                                                         // keeps such a source pending for a frame rather than failing while the scan is running.
        let plugin_events = tx.clone();
        ferrous_plugins::start_discovery(
            ferrous_plugins::default_dirs(),
            Arc::new(move |problem| {
                let _ = plugin_events
                    .try_send(EngineEvent::Error(format!("Plugin not loaded: {problem}")));
            }),
        );
        let shared = Arc::new(Shared {
            scenes: Mutex::new(Arc::new(scenes)),
            overrides: Mutex::new(Arc::new(ferrous_render::TransformOverrides::new())),
            preview: Mutex::new(None),
            window_preview: Mutex::new(None),
            window_vertical_preview: Mutex::new(None),
            window_studio_preview: Mutex::new(None),
            source_info: Mutex::new(HashMap::new()),
            outputs: Mutex::new(Outputs::default()),
            status: Mutex::new(EngineStatus::default()),
            stream_config: Mutex::new(None),
            links: Mutex::new(Vec::new()),
            links_busy: AtomicBool::new(false),
            links_again: AtomicBool::new(false),
            link_encoder_failures: Mutex::default(),
            link_keyframe_due: AtomicBool::new(false),
            perf: Mutex::new(HashMap::new()),
            // Active by default for engine consumers; the app pauses it while no stats dock is shown
            // (`set_system_monitor_active`).
            sysmon: ferrous_sysmon::SystemMonitor::start(),
            render_handoff: Mutex::new(None),
            video: Mutex::new(Arc::new(settings.video.clone())),
            video_generation: AtomicU64::new(0),
            studio_scene: Mutex::new(None),
            filter_preview: Mutex::new(None),
            filter_preview_status: Mutex::new(FilterPreviewStatus::default()),
            transition: Mutex::new(TransitionStatus::default()),
            transition_abort: AtomicBool::new(false),
            transition_aborted: AtomicBool::new(false),
            studio: Mutex::new(StudioState::default()),
            studio_preview: Mutex::new(None),
            preview_cfg: Mutex::new(PreviewConfig::default()),
            shared_preview_cfg: Mutex::new([None, None, None]),
            shared_preview: Mutex::new([None, None, None]),
            shared_preview_support: Mutex::new(SharedPreviewSupport::default()),
            studio_preview_ring: AtomicBool::new(false),
            source_retry: Arc::new(Mutex::new(HashSet::new())),
            link_receivers: Arc::new(Mutex::new(HashMap::new())),
            shared_preview_leases: Mutex::new(HashMap::new()),
            frame_times: Mutex::new(std::collections::VecDeque::with_capacity(FRAME_HISTORY)),
            frame_notify: Mutex::new(None),
            vertical_preview: Mutex::new(None),
            multiview: AtomicBool::new(false),
            gpu_timestamps: AtomicBool::new(false),
            gpu_timestamps_forced: gpu_timestamps_from_env(),
            ui_gpu_us: AtomicU64::new(0),
            ui_gpu_samples: AtomicU64::new(0),
            multiview_thumbs: Mutex::new(Vec::new()),
            multiview_grid: Mutex::new(None),
            multiview_sheet: Mutex::new(None),
            multiview_status: Mutex::new(MultiviewStatus::default()),
            window_multiview_sheet: Mutex::new(None),
            window_multiview_ready: AtomicBool::new(false),
            multiview_displayed: AtomicBool::new(false),
            source_watch: Mutex::new(None),
            source_view: Mutex::new(None),
            stop: AtomicBool::new(false),
            encoder_requests: Mutex::new(Vec::new()),
            encoder_leases: Mutex::new(Vec::new()),
            events: tx,
        });
        let audio = Arc::new(AudioEngine::start(&settings.audio));
        // It makes its mixer channel, which has to be there for the saved settings to land on.
        let soundboard = Arc::new(SoundboardEngine::start(audio.mixer.clone()));
        apply_device_audio(&audio, &settings);
        soundboard.set_ducking(
            settings.soundboard.duck_db,
            settings.soundboard.duck_channels.clone(),
        );
        shared.sysmon.set_disk_path(&settings.record.folder);
        // Before any worker threads are spawned: the process-wide CPU mask (Ryzen X3D).
        ferrous_core::cpu::configure(settings.cpu_mode);
        // The gate's starting state, so a log says whether a run measured GPU timings at all.
        log::info!(
            "gpu pass timings: {} until a Stats/Performance dock asks (FERROUS_GPU_STATS/FERROUS_PERF_LOG {})",
            if shared.gpu_timestamps_forced { "on" } else { "off" },
            shared.gpu_timestamps_forced
        );
        let render = Some(spawn_render(shared.clone(), audio.clone(), &settings));
        // After the render thread is up: a Hardware Link asks it for a GPU encoder (before, it waited
        // 3 s for an answer that couldn't come and fell back to FFmpeg).
        sync_links(&shared, &audio, &settings, false);
        Self {
            shared,
            audio,
            soundboard,
            render,
            events: rx,
            settings,
        }
    }

    /// The Soundboard: play/release/stop pads, and which are audible right now.
    pub fn soundboard(&self) -> Arc<SoundboardEngine> {
        self.soundboard.clone()
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Warms the process-wide FFmpeg probes (encoder capability and `-thread_queue_size`) once.
    ///
    /// The shell calls this after the first frame is presented: neither answer is needed to draw
    /// it, and the `-thread_queue_size` probe is one FFmpeg process (~5 ms warm, ~120 ms on a cold
    /// disk). An output start runs the same probes inline, so this is a launch-latency
    /// optimisation, never a correctness gate.
    pub fn warm_ffmpeg(&self) {
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        warm_ffmpeg_probes(&ffmpeg);
    }

    /// Output sessions a start opens with the current profile: `1 / 1 / 2` for landscape,
    /// vertical and both ([`OutputMode::sessions`]). The UI can show this before starting so the
    /// NVENC session budget is not a surprise.
    pub fn expected_sessions(&self) -> usize {
        self.control().expected_sessions()
    }

    /// Applies new settings.
    ///
    /// # Output lifetime
    ///
    /// An **audio-device** change restarts the render thread and the audio engine, and a change to
    /// a field that picks the GPU device (`renderer`, `gpu_preview`) re-spawns the render thread on
    /// that new device. Both are refused while **any** output is live: recording, streaming
    /// (including reconnecting destinations), the replay buffer, or the virtual camera. Those
    /// outputs hold an encoder attached to the running compositor (or, for the camera, are fed by
    /// the render loop), and the pipeline must not be taken away under them. This is the invariant
    /// that lets [`Control`] stay a plain handle instead of having to survive a restart: with
    /// applies and output commands serialised (as the FFI runs them on one worker), no `Control` or
    /// output ever spans a pipeline transition.
    ///
    /// The **in-place** fields (R7 follow-up: `fps`, the base canvas size, the vertical canvas and
    /// the flags in [`VideoActions`]) are *not* refused while an output is live and never restart
    /// anything: this method publishes them into [`Shared::video`] and the render loop applies the
    /// diff at its next frame boundary. A resize the compositor cannot take under a live encoder or
    /// shared ring defers there (the loop retries) rather than moving a surface out from under it.
    /// The engine does not serialise a start running on another thread against an apply beyond the
    /// refusal check, so a caller that drives outputs from its own thread must not issue a pipeline
    /// apply concurrently.
    ///
    /// Applies that leave the pipeline alone (encoder choice, folders, volumes, stream targets,
    /// scenes, links, …) keep the same audio engine and renderer. They do change the settings a new
    /// [`Control`] would use, so a caller that keeps a `Control` should re-acquire it after an apply
    /// rather than reuse its settings snapshot.
    pub fn apply_settings(&mut self, settings: Settings) -> anyhow::Result<()> {
        // R7: most video changes only need new textures, not a new GPU device. The R7 follow-up
        // goes one step further: `fps`, the canvas and the vertical canvas are applied *in the
        // running loop*, so nothing is rebuilt. Only a `Rebuild` change (backend, device owner) or
        // an audio-device change restarts the thread.
        let video_change = video_change_path(&self.settings.video, &settings.video);
        let audio_changed = audio_devices_changed(&settings, &self.settings);
        let apply = video_apply(video_change, audio_changed, in_place_video_changes());
        let pipeline_changed = video_change != VideoChange::Same || audio_changed;
        if apply == VideoApply::Restart {
            if let Some(refusal) = self.shared.outputs.lock().live().restart_refusal() {
                anyhow::bail!(refusal);
            }
            self.shared.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.render.take() {
                let _ = h.join();
            }
            self.shared.stop.store(false, Ordering::Relaxed);
            // The loop published its device when it exited. A change that wants another one must not
            // pick it up again.
            if video_change == VideoChange::Rebuild {
                *self.shared.render_handoff.lock() = None;
            }
            if audio_changed {
                self.audio = Arc::new(AudioEngine::start(&settings.audio));
                // The old Soundboard pushed into the mixer that just went away with it.
                self.soundboard = Arc::new(SoundboardEngine::start(self.audio.mixer.clone()));
                self.soundboard.set_ducking(
                    settings.soundboard.duck_db,
                    settings.soundboard.duck_channels.clone(),
                );
            }
            log::info!("render thread re-spawned: video change {video_change:?}");
            self.render = Some(spawn_render(
                self.shared.clone(),
                self.audio.clone(),
                &settings,
            ));
        } else if apply == VideoApply::InPlace {
            // The running loop owns the compositor, the sources and the encoder sessions: hand it
            // the new snapshot and let it diff at the next frame boundary. `spawn_render` publishes
            // the same way, so the generation always names exactly one picture.
            publish_video(
                &self.shared.video,
                &self.shared.video_generation,
                settings.video.clone(),
            );
            log::info!(
                "video settings handed to the running render loop: {}x{} @ {} fps, vertical {:?} \
                 (no thread restart)",
                settings.video.base_width,
                settings.video.base_height,
                settings.video.fps,
                settings.video.vertical
            );
        }
        // The monitoring device is live-switchable (§14.15): it never needs a pipeline restart, so
        // unlike the capture devices it can change while anything is recording or streaming. The
        // switch happens on the audio device thread (the caller waits, bounded at 5 s); a failure
        // leaves the previous device playing, and the reason is a device notice the shell shows.
        if !audio_changed && settings.audio.monitor_device != self.settings.audio.monitor_device {
            let target = settings.audio.monitor_device.as_deref();
            if let Err(e) = self
                .audio
                .mixer
                .set_device(ferrous_audio::DeviceKind::Monitor, target)
            {
                log::warn!("monitoring device not switched: {e}");
            }
        }
        apply_device_audio(&self.audio, &settings);
        if settings.soundboard.duck_db != self.settings.soundboard.duck_db
            || settings.soundboard.duck_channels != self.settings.soundboard.duck_channels
        {
            self.soundboard.set_ducking(
                settings.soundboard.duck_db,
                settings.soundboard.duck_channels.clone(),
            );
        }
        if settings.cpu_mode != self.settings.cpu_mode {
            // The process mask applies to threads started from here on; existing Link threads keep
            // their affinity, so a Link restart is not needed.
            ferrous_core::cpu::configure(settings.cpu_mode);
        }
        // Link senders are restarted when their own settings moved, and when the render pipeline
        // they were started on was replaced (a device/audio restart). A change only quality/audio
        // touches is applied to the running sender, so no receiver reconnects (AUDIT-LINK-FULL L14).
        // An in-place video change must **not** restart them: `sync_links` hot-applies what it can
        // and would otherwise throw away a live in-process encoder session for an fps tweak.
        if settings.links != self.settings.links
            || (apply == VideoApply::Restart && pipeline_changed)
        {
            sync_links(
                &self.shared,
                &self.audio,
                &settings,
                apply == VideoApply::Restart && pipeline_changed,
            );
        }
        self.settings = settings;
        log::info!(
            "engine settings applied: {}x{} @ {} fps, encoder {}",
            self.settings.video.base_width,
            self.settings.video.base_height,
            self.settings.video.fps,
            self.settings.record.encoder.encoder
        );
        Ok(())
    }

    /// Publishes (or, with `None`, removes) the transient placement the compositor draws for `id`
    /// on `target` while a canvas gesture is in progress.
    ///
    /// Preview-only state: it never reaches the scene collection, the history or the autosave, and
    /// removing it restores exactly what the scene says. The shell republishes it every UI frame
    /// during a drag, which is also what keeps it alive — an entry nothing refreshed for
    /// [`ferrous_render::overrides::OVERRIDE_TTL`] is dropped — removes it on release and on Escape,
    /// and the engine clears the map whenever the scene collection really changes (`set_scenes`) or
    /// a compositor is rebuilt (`rebuild_compositors`).
    pub fn set_transform_override(
        &self,
        target: ferrous_render::CanvasTarget,
        id: u64,
        transform: Option<ferrous_core::Transform>,
    ) {
        let mut slot = self.shared.overrides.lock();
        match transform {
            Some(t) => Arc::make_mut(&mut *slot).set(target, id, t, Instant::now()),
            None => Arc::make_mut(&mut *slot).remove(target, id),
        }
    }

    pub fn set_scenes(&self, scenes: &SceneCollection) {
        // R12: the deep compare and the deep clone of the whole collection happen outside the
        // `scenes` lock (the render loop reads it once a frame); the lock covers only the pointer
        // swap and the `scenes -> studio -> studio_scene` section that publishes the studio index,
        // so the index can never name a collection the render loop cannot see yet.
        let mut changes: Option<Vec<StudioChange>> = None;
        let swapped = install_scenes(&self.shared.scenes, scenes, |old, new| {
            let mut studio = self.shared.studio.lock();
            changes = Some(studio.reconcile(old, new));
            *self.shared.studio_scene.lock() = studio.index_in(new);
        });
        if swapped {
            // A drag override belongs to the collection it was started on: a scene switch, an item
            // removal, an undo or a loaded project must not leave a placement pointing at an item
            // that has moved or gone. The shell republishes next frame if the gesture is still live
            // (it drops the gesture itself when the scene it started on is no longer the edit scene).
            clear_drag_overrides(&self.shared.overrides);
            if let Some(changes) = changes {
                self.emit_studio(changes);
            }
        }
    }

    fn emit_studio(&self, changes: Vec<StudioChange>) {
        for change in changes {
            let _ = self.shared.events.try_send(change.into());
        }
    }

    /// Runs one studio state change under the lock order `scenes` -> `studio` -> `studio_scene`,
    /// publishes the index the render loop reads, then reports the changes as events.
    fn studio_update(
        &self,
        change: impl FnOnce(
            &mut StudioState,
            &SceneCollection,
        ) -> Result<Vec<StudioChange>, StudioError>,
    ) -> Result<(), StudioError> {
        let changes = {
            let scenes = self.shared.scenes.lock();
            let mut studio = self.shared.studio.lock();
            let changes = change(&mut studio, &scenes)?;
            *self.shared.studio_scene.lock() = studio.index_in(&scenes);
            changes
        };
        self.emit_studio(changes);
        Ok(())
    }

    /// Whether the engine can publish a studio preview target the shell can display: this build has
    /// the render half and the active renderer can host a shared ring.
    pub fn studio_available(&self) -> bool {
        studio::STUDIO_PREVIEW_PUBLISHED
            && (self.shared.studio_preview_ring.load(Ordering::Relaxed)
                || studio::forced_available())
    }

    /// Studio mode, read in one go (flag, preview, program, recovery).
    pub fn studio_snapshot(&self) -> StudioSnapshot {
        let (enabled, preview, program) = {
            let scenes = self.shared.scenes.lock();
            let studio = self.shared.studio.lock();
            let name_at = |i: usize| (i, scenes.scenes[i].name.clone());
            (
                studio.enabled(),
                studio.index_in(&scenes).map(name_at),
                studio::program_index(&scenes).map(name_at),
            )
        };
        StudioSnapshot {
            available: self.studio_available(),
            enabled,
            preview,
            program,
            recovering: self.shared.status.lock().gpu_recovering,
        }
    }

    /// Switches studio mode on (preview = program) or off (preview cleared, program untouched).
    /// Turning it **on** is refused with [`StudioError::Unavailable`] while the build publishes no
    /// preview target: enabling would start the CPU studio compose and its per-frame read-back for
    /// a pane nobody can see.
    pub fn set_studio_enabled(&self, enabled: bool) -> Result<(), StudioError> {
        if enabled && !self.studio_available() {
            return Err(StudioError::Unavailable);
        }
        self.studio_update(|studio, scenes| {
            if enabled {
                studio.enable(scenes)
            } else {
                Ok(studio.disable())
            }
        })
    }

    /// Called from the render thread whenever a new preview frame is ready.
    pub fn set_frame_notify(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.frame_notify.lock() = Some(f);
    }

    /// Timings of the most recent frames, oldest first.
    pub fn frame_times(&self) -> Vec<FrameSample> {
        self.shared.frame_times.lock().iter().copied().collect()
    }

    /// Turns the UI previews on or off and sets their rate and size.
    pub fn set_preview_config(&self, cfg: PreviewConfig) {
        *self.shared.preview_cfg.lock() = cfg;
    }

    /// Requests the shareable ring for one target (`Some`) or turns it off (`None`). `"vertical"`
    /// is the vertical renderer's program target: its ring is allocated at the vertical canvas
    /// size, on its own compositor.
    ///
    /// Cheap and asynchronous, like [`Self::set_shared_preview`]: the render thread creates or
    /// retires the ring on its next frame, at the canvas size of the frame. Turning a target off
    /// ends the engine's publication hold; a ring a consumer still holds lives until it releases.
    pub fn set_shared_target(&self, target: CanvasTarget, cfg: Option<SharedPreviewConfig>) {
        let mut current = self.shared.shared_preview_cfg.lock();
        let slot = &mut current[target.index()];
        if *slot == cfg {
            return;
        }
        *slot = cfg;
        if cfg.is_none() {
            self.shared.shared_preview.lock()[target.index()] = None;
        }
    }

    /// The shareable preview settings currently requested for `target`, if any.
    pub fn shared_preview_config_for(&self, target: CanvasTarget) -> Option<SharedPreviewConfig> {
        self.shared.shared_preview_cfg.lock()[target.index()]
    }

    /// The most recently submitted program slot, without acquiring a generation lease.
    pub fn shared_preview(&self) -> Option<SharedPreview> {
        self.shared_target(CanvasTarget::Program)
    }

    /// The most recently submitted slot of `target`, without acquiring a generation lease.
    pub fn shared_target(&self, target: CanvasTarget) -> Option<SharedPreview> {
        self.shared.shared_preview.lock()[target.index()]
            .as_ref()
            .map(|published| published.preview.clone())
    }

    /// Acquires the latest generation of `target` for one consumer. Every successful call must be
    /// paired with [`Engine::release_shared_preview`] for the returned `generation`; generations are
    /// unique across targets, so a release needs no target.
    ///
    /// The consumer index is the number of leases already held on that generation, so a ring
    /// configured for N consumers hands out N distinct fences (consumer 0 first). A generation whose
    /// N consumers are all leased refuses an N+1th acquire.
    pub fn acquire_shared_target(&self, target: CanvasTarget) -> Option<SharedPreview> {
        // Increment while holding the publish lock: the render thread cannot replace (and then
        // let the compositor drop) this generation before our lease exists.
        let published = self.shared.shared_preview.lock();
        let current = published[target.index()].as_ref()?.preview.clone();
        let mut leases = self.shared.shared_preview_leases.lock();
        let preview = self.lease_generation_locked(&current, &mut leases)?;
        drop(leases);
        drop(published);
        Some(preview)
    }

    /// [`Self::acquire_shared_target`]'s bookkeeping, shared with the multiview sheet: take the
    /// next free consumer index of `current`'s generation and record the lease. The caller holds
    /// the publication lock (so the generation cannot be replaced under it) and the lease map.
    fn lease_generation_locked(
        &self,
        current: &SharedPreview,
        leases: &mut HashMap<u64, SharedPreviewLease>,
    ) -> Option<SharedPreview> {
        let generation = current.generation;
        let taken = leases.get(&generation).map_or(0, |lease| lease.count);
        let preview = current.for_consumer(taken as u32)?;
        preview.lifetime.consumer_acquire();
        preview
            .slot_acquired
            .fetch_max(preview.signal_value, Ordering::AcqRel);
        leases
            .entry(preview.generation)
            .and_modify(|lease| lease.count = lease.count.saturating_add(1))
            .or_insert(SharedPreviewLease {
                lifetime: preview.lifetime.clone(),
                count: 1,
            });
        Some(preview)
    }

    /// Drops one acquire for `generation`. Returns false when that generation was never acquired
    /// (or has already been fully released).
    pub fn release_shared_preview(&self, generation: u64) -> bool {
        let mut leases = self.shared.shared_preview_leases.lock();
        let (lifetime, empty) = {
            let Some(lease) = leases.get_mut(&generation) else {
                return false;
            };
            lease.count = lease.count.saturating_sub(1);
            (lease.lifetime.clone(), lease.count == 0)
        };
        if empty {
            leases.remove(&generation);
        }
        drop(leases);
        lifetime.consumer_release();
        // The last consumer of a retired generation lets go: free its ring now, not at the next
        // rebuild.
        let _ = ferrous_render::prune_retired_shared_rings();
        true
    }
    /// Whether the active renderer can host the shared preview (and why not when it cannot).
    pub fn shared_preview_support(&self) -> SharedPreviewSupport {
        self.shared.shared_preview_support.lock().clone()
    }

    /// Studio mode: `Some(scene)` renders that scene as the editable preview.
    ///
    /// Kept for the egui shell, which calls it every frame. It goes through the same state as
    /// [`Self::set_studio_enabled`] (so the events are sent, once per change) but is **not** gated
    /// on [`Self::studio_available`]: egui draws the CPU preview frame itself.
    pub fn set_studio_scene(&self, scene: Option<usize>) {
        let _ = self.studio_update(|studio, scenes| Ok(studio.legacy_set(scenes, scene)));
    }

    /// Turns the multiview renderer on or off (every scene, small, a few
    /// times a second; it starts the sources of scenes that aren't live).
    pub fn set_multiview(&self, on: bool) {
        self.shared.multiview.store(on, Ordering::Relaxed);
    }

    /// The newest small picture of each scene, by scene index.
    pub fn multiview_thumbs(&self) -> Vec<Option<Arc<PreviewFrame>>> {
        self.shared.multiview_thumbs.lock().clone()
    }

    /// Multiview tier (b): asks for one picture per tile at tile size, composed into one sheet ring
    /// (`Some`), or withdraws the grid (`None`).
    ///
    /// Cheap and asynchronous, like the shared-target calls: the render thread creates or retires
    /// the sheet ring on its next frame. Nothing is composed until a consumer holds the ring (the
    /// first frame of a generation is the exception, so a window can acquire it), so a closed or
    /// hidden dock costs nothing — the shell must withdraw the request when the dock is not on
    /// screen, exactly as it does for the preview pane.
    ///
    /// This is **not** a canvas target. It is allocated at `columns * tile_width` by
    /// `rows * tile_height`, it never joins `force_base`, and it never publishes into the
    /// programme's or the preview's ring: the programme compose width does not move because the
    /// grid opened.
    pub fn set_multiview_grid(&self, request: Option<MultiviewGrid>) {
        let request = request.filter(|g| !g.tiles.is_empty());
        let mut slot = self.shared.multiview_grid.lock();
        if *slot == request {
            return;
        }
        if request.is_none() {
            // Withdrawing drops what the grid reported, so a stale status is never read as the new
            // request's picture (the same rule as the filter preview).
            *self.shared.multiview_status.lock() = MultiviewStatus::default();
        }
        *slot = request;
    }

    /// The grid request the render thread is applying, if any.
    pub fn multiview_grid(&self) -> Option<MultiviewGrid> {
        self.shared.multiview_grid.lock().clone()
    }

    /// What the render loop last did with the grid request.
    pub fn multiview_status(&self) -> MultiviewStatus {
        self.shared.multiview_status.lock().clone()
    }

    /// The most recently published sheet slot, without acquiring a lease.
    pub fn shared_multiview_sheet(&self) -> Option<SharedPreview> {
        self.shared
            .multiview_sheet
            .lock()
            .as_ref()
            .map(|published| published.preview.clone())
    }

    /// Acquires the latest sheet generation for one consumer. Pair it with
    /// [`Engine::release_shared_preview`] for the returned `generation` (generations are unique
    /// across every ring, so a release needs no target).
    pub fn acquire_multiview_sheet(&self) -> Option<SharedPreview> {
        let published = self.shared.multiview_sheet.lock();
        let current = published.as_ref()?.preview.clone();
        let mut leases = self.shared.shared_preview_leases.lock();
        let preview = self.lease_generation_locked(&current, &mut leases)?;
        drop(leases);
        drop(published);
        Some(preview)
    }

    /// Whether this shell can present the grid's sheet at all: the renderer draws on the window's
    /// device (see `ferrous_render::share_window_device`, i.e. *GPU preview*) and can host the
    /// sheet ring. It is published by the render thread (an atomic, like [`Self::studio_available`]'s
    /// ring bit), so it is answerable before the first sheet frame exists — the shell asks it to
    /// decide whether to request the grid, and a `false` means the dock keeps its programme
    /// picture (the honest fallback) instead of requesting a sheet nobody can draw.
    pub fn window_multiview_sheet_supported(&self) -> bool {
        self.shared.window_multiview_ready.load(Ordering::Relaxed)
    }

    /// The sheet as a texture the **window** can draw directly, with the identity of the picture in
    /// it (see [`WindowPreview`]). Filled from the slot the sheet last published, so it moves with
    /// the grid (tile changes, grid shape, a device rebuild) and is `None` without a sheet — on a
    /// compositor that does not draw on the window's device (no GPU preview), before the first
    /// publication, and once the grid is withdrawn.
    ///
    /// No read-back and no copy: [`WindowPreview::generation`] changes when the ring's slot does, so
    /// the window re-points its egui texture (`register_window_preview`) rather than uploading
    /// pixels. One texture serves every cell: the dock samples cell `i` with its own uv
    /// (`docks::multiview::sheet_cells`).
    ///
    /// A shell that displays it must say so: [`Self::set_multiview_sheet_displayed`], because it
    /// holds no lease on the ring.
    pub fn window_multiview_sheet(&self) -> Option<WindowPreview> {
        self.shared.window_multiview_sheet.lock().clone()
    }

    /// Says whether the shell is drawing the sheet right now (`true` while the dock is open and
    /// visible) without holding a lease on its ring.
    ///
    /// The preview target composes while a consumer holds its ring; the egui window samples the
    /// sheet's texture on its own device and never leases it, so this is that target's "a window
    /// holds it" for the sheet (the preview's `shared_preview_live` pattern). It is only consulted
    /// while a grid request exists ([`Self::set_multiview_grid`]): a closed dock has no request, so
    /// nothing composes however this flag is left. Set it every frame the dock is drawn, and `false`
    /// when it closes or is hidden.
    pub fn set_multiview_sheet_displayed(&self, on: bool) {
        self.shared.multiview_displayed.store(on, Ordering::Relaxed);
    }

    /// What this machine can do, for the first-run sheet and for a new profile's defaults
    /// ([`ferrous_core::Settings::recommended`]): the adapter the compositor draws on (its name and
    /// vendor, from the renderer's own description) and whether NVIDIA's encoder API is present.
    ///
    /// Cheap and safe to call once at startup: the adapter is one locked clone of a string the
    /// render thread already publishes, and the NVENC answer is `ferrous-nvenc`'s `Api::load` —
    /// loads the driver's DLL and queries its API version, **no device and no encode session** —
    /// cached for the process, so a device rebuild or a profile switch never re-probes. It says the
    /// encoder *driver* is there; whether a session opens on this GPU is the compositor's own
    /// probe, which is why the sheet still asks the person.
    pub fn hardware_facts(&self) -> HardwareFacts {
        static NVENC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let nvenc = *NVENC.get_or_init(|| {
            #[cfg(windows)]
            {
                ferrous_render::ferrous_nvenc::Api::load().is_ok()
            }
            #[cfg(not(windows))]
            {
                false
            }
        });
        let adapter = self.status().renderer;
        HardwareFacts {
            nvenc,
            vendor: HardwareFacts::vendor_of(&adapter),
            adapter,
        }
    }

    /// Renders one scene item on its own (for a source projector or screenshot), about 30 times a
    /// second, until set to `None`. It shares the running source: nothing is captured twice.
    pub fn watch_source(&self, id: Option<u64>) {
        let mut w = self.shared.source_watch.lock();
        if *w != id {
            *w = id;
            *self.shared.source_view.lock() = None;
        }
    }

    /// FILTERS-AB: shows one item alone in the **preview** target instead of studio mode's staging
    /// scene, through the request's (staged) chain or without one, until set to `None`.
    ///
    /// Route A of `docs/archive/wip/ui-parity/FILTERS-AB.md`: the same `preview` shared ring studio mode
    /// uses, composed by the same side render (no read-back, no fourth target). The requested item is
    /// held on screen (its source keeps running) while the request is live. Studio mode's pane wins
    /// when both ask for the target: [`Self::filter_preview_status`] then reports why the picture is
    /// not being composed.
    ///
    /// Cheap and asynchronous: the request is stored and the render thread picks it up on its next
    /// published frame. **The caller coalesces**: accepted edits are sent at most once per 100 ms,
    /// and only the last one is kept here (the render loop additionally applies at most one
    /// same-item chain update per 100 ms, so a burst is one compose, not one per edit).
    pub fn set_filter_preview(&self, request: Option<FilterPreview>) {
        // Item id 0 is the ABI's "clear": one spelling of "no request" on every path.
        let request = request.filter(|r| r.item_id != 0);
        let mut slot = self.shared.filter_preview.lock();
        if *slot == request {
            return;
        }
        if request.is_none() {
            // A withdrawn request drops what it reported: the next request composes a new frame
            // instead of the pane reading a status that describes a picture it cannot show.
            *self.shared.filter_preview_status.lock() = FilterPreviewStatus::default();
        }
        *slot = request;
    }

    /// The A/B request the preview target is showing, if any.
    pub fn filter_preview(&self) -> Option<FilterPreview> {
        self.shared.filter_preview.lock().clone()
    }

    /// What the render loop last did with the A/B request: the serial the picture was drawn for and
    /// whether it is the requested chain's result (the pane's stale badge).
    pub fn filter_preview_status(&self) -> FilterPreviewStatus {
        self.shared.filter_preview_status.lock().clone()
    }

    /// The watched item's newest picture (RGBA), once one has been rendered.
    pub fn source_view(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.source_view.lock().clone()
    }

    pub fn studio_preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.studio_preview.lock().clone()
    }

    pub fn preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.preview.lock().clone()
    }

    /// The program preview as a texture the window can draw directly (only when the compositor runs
    /// on the window's device; see `ferrous_render::share_window_device`).
    pub fn window_preview(&self) -> Option<WindowPreview> {
        self.shared.window_preview.lock().clone()
    }

    /// [`Engine::window_preview`] for the vertical canvas.
    pub fn window_vertical_preview(&self) -> Option<WindowPreview> {
        self.shared.window_vertical_preview.lock().clone()
    }

    /// [`Engine::window_preview`] for Studio Mode's pane.
    pub fn window_studio_preview(&self) -> Option<WindowPreview> {
        self.shared.window_studio_preview.lock().clone()
    }

    /// The newest preview publication across every slot the window can draw, as one number.
    ///
    /// The shell stores the value it last drew and compares it in the frame-notify callback, so a
    /// still scene stops waking the window while a moving one keeps painting at the preview's rate.
    pub fn preview_serial(&self) -> u64 {
        combined_preview_serial(&self.shared)
    }

    /// A cloneable handle to [`Self::preview_serial`] for the frame-notify callback (the callback
    /// outlives the borrow of this `Engine`).
    pub fn preview_serial_handle(&self) -> PreviewSerial {
        PreviewSerial(Arc::clone(&self.shared))
    }

    /// Native size and last error of each source, by scene item id.
    pub fn source_info(&self, id: u64) -> Option<((u32, u32), Option<String>)> {
        self.shared.source_info.lock().get(&id).cloned()
    }

    /// Asks a source that gave up on its own (an OBS plugin host that failed five restarts) to try
    /// again. The render thread picks the request up on its next source sync, so this never blocks.
    /// Returns false when no such item is on any scene.
    pub fn retry_source(&self, id: u64) -> bool {
        let known = self
            .shared
            .scenes
            .lock()
            .scenes
            .iter()
            .any(|s| s.items.iter().any(|i| i.id == id));
        if known {
            self.shared.source_retry.lock().insert(id);
        }
        known
    }

    /// Running Ferrous Link outputs: name, port, live stats.
    ///
    /// The sender half of the Link telemetry. [`SenderStats`] now also carries the ordered-queue
    /// budget (`queue_budget_bytes`) and the codec facts (`SenderStats::codec`: kind, full chroma,
    /// wire size, advertised fps). The receiver half is [`Engine::link_receivers`]; use
    /// [`Engine::link_telemetry`] to read both lists in one call.
    pub fn link_stats(&self) -> Vec<LinkSenderStats> {
        self.shared
            .links
            .lock()
            .iter()
            .map(|l| (l.cfg.name.clone(), l.sender.port, l.sender.stats.clone()))
            .collect()
    }

    /// Every running Link receiver and its quality window, ordered by scene item id (the shape
    /// `ferrous_outputs_get_json`'s `link` array adds as `receiver_quality` entries).
    pub fn link_receivers(&self) -> Vec<LinkReceiverQuality> {
        let scenes = self.shared.scenes.lock().clone();
        let receivers = self.shared.link_receivers.lock().clone();
        let mut out: Vec<LinkReceiverQuality> = scenes
            .scenes
            .iter()
            .flat_map(|scene| &scene.items)
            .filter(|item| matches!(item.source, SourceConfig::LinkReceiver { .. }))
            .filter_map(|item| {
                receivers
                    .get(&item.id)
                    .map(|stats| link_receiver_quality_of(item, &**stats))
            })
            .collect();
        out.sort_by_key(|r| r.id);
        out
    }

    /// Smoothed per-source cost by scene item id.
    pub fn perf(&self) -> HashMap<u64, SourcePerf> {
        self.shared.perf.lock().clone()
    }

    /// System, Ferrous and helper-process resource usage (1 Hz).
    pub fn system(&self) -> ferrous_sysmon::Snapshot {
        self.shared.sysmon.snapshot()
    }

    /// Turns the 1 Hz system/GPU/process sampling on or off. It starts active for engine consumers;
    /// the app calls this with the current Stats/Performance dock state on startup and whenever that
    /// changes, so nothing is sampled while no dock needs it. Cheap and safe to call every UI frame.
    pub fn set_system_monitor_active(&self, active: bool) {
        self.shared.sysmon.set_active(active);
    }

    /// Turns GPU pass timestamp collection on or off. It is off by default, so a composition does
    /// no timestamp query work (record/resolve/copy/map/read) unless something reads `gpu_ms`: call
    /// this with `true` while a dock showing GPU time (Stats/Performance) is open and `false` when
    /// it closes. Cheap and safe to call every UI frame.
    ///
    /// `FERROUS_GPU_STATS=1` (or `FERROUS_PERF_LOG=1`) forces them on for the whole process: this
    /// call then cannot turn them off (see [`timings_wanted`]), so the evidence tooling keeps its
    /// numbers however the shell's docks happen to be arranged. While they are off
    /// [`EngineStatus::gpu_ms`] is `None` and no number is fabricated.
    pub fn set_gpu_timestamps(&self, active: bool) {
        let before = self.shared.gpu_timestamps.swap(active, Ordering::Relaxed);
        if before != active {
            // One line per change, so an evidence run says which mode it ran in (the numbers below
            // are only comparable between runs that agree here).
            log::info!(
                "gpu pass timings: {} (a stats dock asked {active}; FERROUS_GPU_STATS/FERROUS_PERF_LOG {})",
                if self.is_gpu_timestamps() { "on" } else { "off" },
                self.shared.gpu_timestamps_forced
            );
        }
    }

    /// Adds one UI-pass GPU sample (milliseconds) to the perf log's `gpu busy` line.
    ///
    /// The eframe shell's timestamp probe (a paint callback that brackets the egui render pass)
    /// calls this once per UI frame it measures; it is a no-op while no stats consumer is watching.
    /// The Qt shell renders its preview itself and does not report, so its `ui` figure stays 0.
    pub fn report_ui_gpu(&self, ms: f32) {
        if !self.is_gpu_timestamps() {
            return;
        }
        self.shared
            .ui_gpu_us
            .fetch_add((ms.max(0.0) * 1000.0) as u64, Ordering::Relaxed);
        self.shared.ui_gpu_samples.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether GPU pass timestamps are being collected.
    pub fn is_gpu_timestamps(&self) -> bool {
        timings_wanted(
            self.shared.gpu_timestamps.load(Ordering::Relaxed),
            self.shared.gpu_timestamps_forced,
        )
    }

    /// Helper process ids of running outputs: (label, pid).
    pub fn output_pids(&self) -> Vec<(String, u32)> {
        let o = self.shared.outputs.lock();
        let mut v = Vec::new();
        if let Some(s) = &o.stream {
            v.push(("Stream encoder".to_string(), s.pid()));
        }
        if let Some(r) = &o.record {
            v.push(("Recording encoder".to_string(), r.pid()));
        }
        if let Some(r) = &o.record_vertical {
            v.push(("Vertical recording encoder".to_string(), r.pid()));
        }
        if let Some((r, _)) = &o.replay {
            v.push(("Replay buffer encoder".to_string(), r.pid()));
        }
        if let Some((r, _)) = &o.replay_vertical {
            v.push(("Vertical replay encoder".to_string(), r.pid()));
        }
        for e in &o.extras {
            if let Some(out) = &e.output {
                v.push((format!("{} encoder", e.name), out.pid()));
            }
        }
        v
    }

    pub fn mixer(&self) -> Arc<Mixer> {
        self.audio.mixer.clone()
    }

    /// Audio device notices since the last call (§14.15): a selected device that was lost and fell
    /// back, a device that came back, a followed default, a stream reopened after a driver/format
    /// error, or a switch that was refused. Each carries the slot, the message and a serial, so a
    /// notification that was already shown is not shown twice.
    ///
    /// These do not travel as [`EngineEvent`]s because the audio device thread has no `Shared`
    /// handle; a shell polls this next to [`Self::status`] (documented as the UI hook in the audit).
    pub fn take_audio_device_notices(&self) -> Vec<ferrous_audio::DeviceNotice> {
        self.audio.mixer.take_device_notices()
    }

    pub fn status(&self) -> EngineStatus {
        let mut st = self.shared.status.lock().clone();
        let outs = self.shared.outputs.lock();
        st.recording = output_status(
            outs.record.as_ref(),
            outs.record.is_none() && outs.record_retry.is_some(),
            outs.record_retry.as_ref().is_some_and(|r| r.starting),
            outs.record_last_stop.as_ref(),
        );
        st.recording_path = outs.record_path.clone();
        // No retry/reconnecting state: a vertical-file failure drops it rather than restarting it.
        st.recording_vertical = output_status(
            outs.record_vertical.as_ref(),
            false,
            false,
            outs.record_vertical_last_stop.as_ref(),
        );
        st.recording_vertical_path = outs.record_vertical_path.clone();
        st.streaming = output_status(
            outs.stream.as_ref(),
            outs.stream_retry.is_some(),
            outs.stream_retry.as_ref().is_some_and(|r| r.starting),
            outs.stream_last_stop.as_ref(),
        );
        st.replay = output_status(
            outs.replay.as_ref().map(|(out, _)| out),
            outs.replay.is_none() && outs.replay_retry.is_some(),
            outs.replay_retry.as_ref().is_some_and(|r| r.starting),
            outs.replay_last_stop.as_ref(),
        );
        st.vcam = vcam_output_status(outs.vcam.as_ref(), outs.vcam_last_stop.as_ref());
        // Encode submission: the slowest running encoder, so the readout names the one that would
        // drop a frame first. `None` while nothing runs: the shell shows its dash, never a stale
        // number from a stopped output.
        let mut encode_ms: Option<f32> = None;
        let mut consider = |out: &Output| {
            if let Some(ms) = out.stats.encode_ms().filter(|_| out.is_running()) {
                encode_ms = Some(encode_ms.map_or(ms, |worst: f32| worst.max(ms)));
            }
        };
        for out in [
            outs.record.as_ref(),
            outs.record_vertical.as_ref(),
            outs.stream.as_ref(),
            outs.replay.as_ref().map(|(out, _)| out),
            outs.replay_vertical.as_ref().map(|(out, _)| out),
        ]
        .into_iter()
        .flatten()
        {
            consider(out);
        }
        for extra in &outs.extras {
            if let Some(out) = extra.output.as_ref() {
                consider(out);
            }
        }
        st.encode_ms = encode_ms;
        // Audio device state is read only when a caller asks for status (not per frame): which
        // label each slot has open, its generation, and the follow/lost/returned counters.
        st.audio_devices = self.audio.mixer.device_states();
        st
    }

    /// Pipeline work counters accumulated since startup and the frames they cover, for benches
    /// (`status().pipeline` carries the same snapshot). Subtract two calls and divide by the frame
    /// difference for a per-frame figure; the VRAM/session fields are the latest gauges.
    pub fn pipeline_counters(&self) -> (PipelineCounters, u64) {
        let st = self.shared.status.lock();
        (st.pipeline, st.pipeline_frames)
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        self.events.try_iter().collect()
    }

    pub fn is_recording(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.record.is_some() || o.record_retry.is_some()
    }

    pub fn is_streaming(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.stream.is_some() || o.stream_retry.is_some() || !o.extras.is_empty()
    }

    /// Extra destinations: (name, live, reconnecting, kbps, skipped).
    pub fn destination_status(&self) -> Vec<(String, bool, bool, f32, u64)> {
        self.shared
            .outputs
            .lock()
            .extras
            .iter()
            .map(|e| {
                let live = e.output.as_ref().is_some_and(|o| o.is_running());
                let (kbps, skipped) = e
                    .output
                    .as_ref()
                    .map(|o| {
                        (
                            o.stats.bitrate_kbps(),
                            o.stats.frames_skipped.load(Ordering::Relaxed),
                        )
                    })
                    .unwrap_or((0.0, 0));
                (e.name.clone(), live, e.retry_at.is_some(), kbps, skipped)
            })
            .collect()
    }

    pub fn vertical_preview(&self) -> Option<Arc<PreviewFrame>> {
        self.shared.vertical_preview.lock().clone()
    }

    /// A handle for starting and stopping outputs from another thread, so the window never waits for
    /// FFmpeg or the GPU encoder to come up. It uses the settings as they are now.
    ///
    /// # Lifetime relative to [`Self::apply_settings`]
    ///
    /// A `Control` is cheap to clone and keeps the engine's shared state alive, but its `Settings`
    /// and audio engine are a snapshot of this moment. It is valid while the engine is running and
    /// must be re-acquired after an apply: applies that keep the pipeline (and its outputs) alive
    /// change the snapshot a new `Control` would carry, and applies that would restart the
    /// renderer/audio are refused while any output is live (see [`Engine::apply_settings`]). The
    /// FFI shells call this per command and serialise commands with applies on one worker, so no
    /// live output's controller spans a pipeline transition.
    pub fn control(&self) -> Control {
        Control {
            shared: self.shared.clone(),
            audio: self.audio.clone(),
            settings: self.settings.clone(),
        }
    }

    pub fn start_recording(&self) -> anyhow::Result<PathBuf> {
        self.control().start_recording()
    }
    pub fn stop_recording(&self) -> StopCompletion {
        self.control().stop_recording()
    }
    pub fn start_streaming(&self) -> anyhow::Result<()> {
        self.control().start_streaming()
    }
    pub fn start_streaming_with(
        &self,
        session_keys: &HashMap<String, (String, String)>,
    ) -> anyhow::Result<()> {
        self.control().start_streaming_with(session_keys)
    }
    /// Like [`Self::start_streaming_with`], with this session's server and key for the main stream
    /// instead of the saved ones (a TikTok LIVE room).
    pub fn start_streaming_as(
        &self,
        session_keys: &HashMap<String, (String, String)>,
        main: Option<(String, String)>,
    ) -> anyhow::Result<()> {
        self.control().start_streaming_as(session_keys, main)
    }
    pub fn start_virtual_camera(&self) -> anyhow::Result<()> {
        self.control().start_virtual_camera()
    }
    pub fn stop_virtual_camera(&self) -> StopCompletion {
        self.control().stop_virtual_camera()
    }
    pub fn is_virtual_camera_active(&self) -> bool {
        self.shared.outputs.lock().vcam.is_some()
    }
    pub fn virtual_camera_status(&self) -> Option<(bool, u64)> {
        self.shared.outputs.lock().vcam.as_ref().map(|v| {
            (
                v.status.connected.load(Ordering::Relaxed),
                v.status.frames.load(Ordering::Relaxed),
            )
        })
    }
    pub fn is_replay_active(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.replay.is_some() || o.replay_retry.is_some()
    }
    pub fn start_replay(&self) -> anyhow::Result<()> {
        self.control().start_replay()
    }
    pub fn stop_replay(&self) -> StopCompletion {
        self.control().stop_replay()
    }
    pub fn save_replay(&self) -> anyhow::Result<PathBuf> {
        self.control().save_replay()
    }
    pub fn save_replay_with_completion(&self) -> anyhow::Result<(PathBuf, StopCompletion)> {
        self.control().save_replay_with_completion()
    }
    pub fn stop_streaming(&self) -> StopCompletion {
        self.control().stop_streaming()
    }
}

/// See [`Engine::control`].
///
/// Cloneable and cheap. It does not borrow the [`Engine`] (only its shared state), so a caller can
/// hold it while the engine is moved or the slot is busy; re-acquire it after an apply to pick up
/// the new settings.
#[derive(Clone)]
pub struct Control {
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    settings: Settings,
}

/// A stop that had nothing left to finalise.
fn finished(result: anyhow::Result<()>) -> StopCompletion {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let _ = tx.send(result);
    rx
}

/// Sends one combined result once the last of `pending` finaliser threads has finished.
///
/// A stop can close several outputs (the main stream and its destinations, the replay buffer and its
/// vertical twin); the caller gets one message, after all of them, carrying the first failure.
struct Finaliser {
    pending: std::sync::atomic::AtomicUsize,
    first_error: Mutex<Option<String>>,
    result: Sender<anyhow::Result<()>>,
}

impl Finaliser {
    fn new(result: Sender<anyhow::Result<()>>, pending: usize) -> Self {
        Self {
            pending: std::sync::atomic::AtomicUsize::new(pending.max(1)),
            first_error: Mutex::new(None),
            result,
        }
    }

    fn finish(&self, outcome: anyhow::Result<()>) {
        if let Err(error) = outcome {
            let mut first = self.first_error.lock();
            if first.is_none() {
                *first = Some(format!("{error:#}"));
            }
        }
        if self.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
            let message = self.first_error.lock().take();
            let _ = self.result.send(match message {
                Some(message) => Err(anyhow::anyhow!(message)),
                None => Ok(()),
            });
        }
    }
}

impl Control {
    pub fn is_streaming(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.stream.is_some() || o.stream_retry.is_some() || !o.extras.is_empty()
    }

    /// [`Engine::expected_sessions`] for a caller holding a `Control` snapshot.
    pub fn expected_sessions(&self) -> usize {
        self.settings.output_sessions()
    }

    fn ffmpeg(&self) -> PathBuf {
        ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path)
    }

    pub fn start_recording(&self) -> anyhow::Result<PathBuf> {
        self.start_recording_cancellable(&StartCancel::new())
    }

    /// [`Self::start_recording`] with a token a stop can cancel while the GPU encoder is being
    /// attached (up to three seconds); the recording is not created when it is cancelled.
    pub fn start_recording_cancellable(&self, cancel: &StartCancel) -> anyhow::Result<PathBuf> {
        if cancel.is_cancelled() {
            anyhow::bail!("the start was cancelled");
        }
        let s = &self.settings;
        // The mode decides both the primary canvas and whether a companion is written. Also the
        // start-time refusal for `Vertical` without a vertical canvas.
        let plan = primary_plan(s, s.record.output_size)?;
        let (format, audio_codec) = s.recording_container();
        if (format, audio_codec) != (s.record.format, s.record.audio_codec) {
            log::warn!(
                "recording as {} with {}: {} with {} can't hold it",
                format.label(),
                audio_codec.label(),
                s.record.format.label(),
                s.record.audio_codec.label()
            );
        }
        self.shared.sysmon.set_disk_path(&s.record.folder);
        std::fs::create_dir_all(&s.record.folder)?;
        if !self.is_streaming() {
            self.audio.mixer.reset_loudness();
        }
        let path =
            ferrous_output::recording_path(&s.record.folder, &s.record.filename_format, format);
        let ffmpeg = self.ffmpeg();
        let cfg = OutputConfig {
            ffmpeg: ffmpeg.clone(),
            target: Target::File {
                path: path.clone(),
                format,
            },
            video: ferrous_core::VideoSettings {
                base_width: plan.base.0,
                base_height: plan.base.1,
                output_width: plan.output.0,
                output_height: plan.output.1,
                ..s.video.clone()
            },
            encoder: s.effective_record_encoder().clone(),
            audio_codec,
            audio_bitrate_kbps: s.record.audio_bitrate_kbps,
            audio_tracks: ferrous_output::tracks_from_mask(s.record.audio_tracks),
        };
        // A vertical primary attaches its GPU encoder to the vertical renderer, exactly as a
        // vertical destination does; a landscape one (Landscape/Both) stays on the main compositor.
        let out = start_output_on(
            &self.shared,
            &self.audio,
            cfg.clone(),
            plan.vertical,
            cancel,
        )?;
        {
            let mut o = self.shared.outputs.lock();
            // A start replaces any recovery a previous failure left behind (the caller saw
            // `is_recording()` false only after the engine had given up).
            o.record_retry = None;
            o.record_cfg = Some(cfg.clone());
            o.record_primary_vertical = plan.vertical;
            // Cleared here and set again below only if this session actually has a companion, so a
            // config from an older session can never resurrect one.
            o.record_vertical_cfg = None;
            o.record = Some(out);
            o.record_path = Some(path.clone());
            o.record_last_stop = None;
            o.record_vertical_last_stop = None;
            o.record_base = Some(RecordJoinTarget {
                base: path.clone(),
                // Named before the companion starts: if it never does, the join finds no vertical
                // segments and does nothing.
                vertical_base: plan
                    .companion
                    .is_some()
                    .then(|| ferrous_output::vertical_recording_path(&path)),
                ffmpeg,
                enabled: s.record.join_recovered_segments,
            });
        }
        // The vertical companion file (`OutputMode::Both` only). Best-effort: it must not undo the
        // main recording already started above, so its own start failure is only an event, never a
        // propagated `Err` — the caller's `path` is the main file either way.
        if let Some((vw, vh)) = plan.companion {
            if cancel.is_cancelled() {
                // The main file is live; the caller's stop path tears it down like any other
                // cancelled-after-partial-start case.
                anyhow::bail!("the start was cancelled");
            }
            let vpath = ferrous_output::vertical_recording_path(&path);
            let vcfg = OutputConfig {
                target: Target::File {
                    path: vpath.clone(),
                    format,
                },
                video: ferrous_core::VideoSettings {
                    base_width: vw,
                    base_height: vh,
                    output_width: vw,
                    output_height: vh,
                    ..cfg.video.clone()
                },
                ..cfg
            };
            match start_output_on(&self.shared, &self.audio, vcfg.clone(), true, cancel) {
                Ok(vout) => {
                    let mut o = self.shared.outputs.lock();
                    o.record_vertical = Some(vout);
                    o.record_vertical_path = Some(vpath);
                    // Kept for a record recovery: the companion is restarted beside the main
                    // `(recovered)` segment rather than left dead (see `Restart::Record`).
                    o.record_vertical_cfg = Some(vcfg);
                }
                Err(e) => {
                    let _ = self.shared.events.try_send(EngineEvent::Error(format!(
                        "Vertical recording did not start: {e:#}"
                    )));
                }
            }
        }
        Ok(path)
    }

    /// Stops recording and returns its completion.
    ///
    /// The file is finalised on a helper thread (FFmpeg gets 15 s to flush); the receiver carries
    /// `Ok` once the file is closed and the size on disk is final, or the finalise error. Never
    /// blocks the caller. If the recording was interrupted, the recovered segments are then joined
    /// into `… (joined).mkv` on the same helper thread; progress and the result are events, and a
    /// failed join never changes the segments.
    pub fn stop_recording(&self) -> StopCompletion {
        // Stop feeding the GPU encoders first, then let their flush finish before the muxers close:
        // the drain thread flushes the session and takes everything NVENC still held, and the
        // `stop_report` below must not close the sink before that has arrived (E3, so the last
        // pictures are in the file instead of being refused).
        let flush = self.shared.release_encoder_leases(EncoderKind::Record);
        let (out, path, join, v_out, v_path) = {
            let mut o = self.shared.outputs.lock();
            // A stop during a recovery gap cancels the pending restart.
            o.record_retry = None;
            o.record_cfg = None;
            o.record_vertical_cfg = None;
            o.record_primary_vertical = false;
            (
                o.record.take(),
                o.record_path.take(),
                o.record_base.take(),
                o.record_vertical.take(),
                o.record_vertical_path.take(),
            )
        };
        // The vertical companion finalises on its own thread and never gates the main file's
        // completion below (same "its failure must not kill the main recording" rule as a mid-
        // recording failure, req #3).
        if let Some(v_out) = v_out {
            let events = self.shared.events.clone();
            let shared = self.shared.clone();
            let flush = flush.clone();
            thread::spawn(move || {
                wait_for_encoder_flush(&flush, "vertical recording");
                let report = v_out.stop_report();
                shared.outputs.lock().record_vertical_last_stop = Some(report.clone());
                let result = report.result();
                match &result {
                    Ok(()) => {
                        let p = v_path.map(|p| p.display().to_string()).unwrap_or_default();
                        let _ = events.try_send(saved_event(
                            format!("Vertical recording saved: {p}"),
                            &report,
                        ));
                    }
                    Err(e) => {
                        let _ = events.try_send(EngineEvent::Error(format!(
                            "Vertical recording failed to finalise: {e}"
                        )));
                    }
                }
            });
        }
        let Some(out) = out else {
            // A recording that already stopped for good (a permanent failure or the last recovery)
            // left its segments on disk: join them, still off the caller's thread.
            if let Some(join) = join {
                let shared = self.shared.clone();
                let _ = thread::Builder::new()
                    .name("recording-join".into())
                    .spawn(move || join_finished_recording(&shared, join));
            }
            return finished(Ok(()));
        };
        let (tx, rx) = crossbeam_channel::bounded(1);
        let events = self.shared.events.clone();
        let shared = self.shared.clone();
        // Finalising can take a few seconds; never block the UI on it. The encoder's flush is
        // awaited first, and it is bounded (`wait_for_encoder_flush`), so a wedged encoder costs
        // that bound and then this proceeds exactly as before.
        thread::spawn(move || {
            wait_for_encoder_flush(&flush, "recording");
            let report = out.stop_report();
            shared.outputs.lock().record_last_stop = Some(report.clone());
            let result = report.result();
            match &result {
                Ok(()) => {
                    let p = path.map(|p| p.display().to_string()).unwrap_or_default();
                    let _ = events.try_send(saved_event(format!("Recording saved: {p}"), &report));
                }
                Err(e) => {
                    let _ = events.try_send(EngineEvent::Error(format!("Recording failed: {e}")));
                }
            }
            // The receiver may be gone (nobody is waiting); the stop already happened either way.
            let _ = tx.send(result);
            // Post-processing continues after the stop is reported: joining reads and copies whole
            // files, which must never run on the render thread.
            if let Some(join) = join {
                join_finished_recording(&shared, join);
            }
        });
        rx
    }

    pub fn start_streaming(&self) -> anyhow::Result<()> {
        self.start_streaming_with(&HashMap::new())
    }

    /// Starts the main stream (if a server is set) and every enabled extra
    /// destination. `session_keys` supplies server/key, by destination name,
    /// for destinations that ask each time.
    pub fn start_streaming_with(
        &self,
        session_keys: &HashMap<String, (String, String)>,
    ) -> anyhow::Result<()> {
        self.start_streaming_as(session_keys, None)
    }

    /// Starts streaming; `main` replaces the saved server and key of the main stream for this session.
    ///
    /// One `Result` for all of it: `Err` when the main stream failed (even if extra destinations are
    /// live) or when nothing started. Use [`Self::start_streaming_report`] to tell the two apart.
    pub fn start_streaming_as(
        &self,
        session_keys: &HashMap<String, (String, String)>,
        main: Option<(String, String)>,
    ) -> anyhow::Result<()> {
        let report = self.start_streaming_report(session_keys, main, &StartCancel::new())?;
        if report.main.as_ref().is_some_and(Result::is_err) || !report.any_live() {
            anyhow::bail!(report.failures().join("; "));
        }
        Ok(())
    }

    /// Starts streaming and reports the main stream and every destination separately.
    ///
    /// `Err` is reserved for "there is nothing to start" (no server and no enabled destination); a
    /// destination that cannot start is a per-destination `Err` in the report, and the session keeps
    /// running with the ones that did. `cancel` is checked between destinations and inside the GPU
    /// encoder wait.
    pub fn start_streaming_report(
        &self,
        session_keys: &HashMap<String, (String, String)>,
        main: Option<(String, String)>,
        cancel: &StartCancel,
    ) -> anyhow::Result<StreamStartReport> {
        let owned = main.map(|(server, key)| {
            let mut s = self.settings.clone();
            s.stream.server = server;
            s.stream.key = key;
            s
        });
        let s = owned.as_ref().unwrap_or(&self.settings);
        let enabled: Vec<&ferrous_core::StreamDestination> =
            s.destinations.iter().filter(|d| d.enabled).collect();
        if s.stream.server.trim().is_empty() && enabled.is_empty() {
            anyhow::bail!("set a stream server in Settings > Stream first");
        }
        // The primary's plan is resolved before any destination starts, so `Vertical` without a
        // vertical canvas fails cleanly instead of leaving destinations live and the main stream
        // refused. No server means there is no primary to plan.
        let primary = if s.stream.server.trim().is_empty() {
            None
        } else {
            Some(primary_plan(s, None)?)
        };
        if !self.is_streaming() {
            self.audio.mixer.reset_loudness();
        }
        let mut report = StreamStartReport::default();
        let mut extras = Vec::new();
        for d in enabled {
            if cancel.is_cancelled() {
                report.destinations.push(DestinationReport {
                    name: d.name.clone(),
                    result: Err("the start was cancelled".to_string()),
                });
                continue;
            }
            // Everything a destination needs to be built; a failure here never touches the network.
            let prepared = (|| {
                let (server, key) = match session_keys.get(&d.name) {
                    Some((server, key)) => (server.clone(), key.clone()),
                    None if d.ask_each_time => {
                        return Err("needs this session's server URL and stream key".to_string());
                    }
                    None => (d.server.clone(), d.key.clone()),
                };
                if server.trim().is_empty() {
                    return Err("no server URL".to_string());
                }
                // The mode decides in `Vertical` (there is no landscape primary); otherwise the
                // destination's own canvas is honoured.
                let vertical =
                    s.output.destination_canvas(d.canvas) == ferrous_core::Canvas::Vertical;
                let (bw, bh) = match (vertical, s.video.vertical) {
                    (true, Some(v)) => v,
                    (true, None) => {
                        return Err(VERTICAL_OFF.to_string());
                    }
                    (false, _) => (s.video.base_width, s.video.base_height),
                };
                let (ow, oh) = if d.output_width == 0 || d.output_height == 0 {
                    (bw, bh)
                } else {
                    (d.output_width & !1, d.output_height & !1)
                };
                let cfg = OutputConfig {
                    ffmpeg: self.ffmpeg(),
                    target: Target::Stream {
                        url: ferrous_output::stream_url(&server, &key),
                    },
                    video: ferrous_core::VideoSettings {
                        base_width: bw,
                        base_height: bh,
                        output_width: ow,
                        output_height: oh,
                        ..s.video.clone()
                    },
                    encoder: d.encoder.clone(),
                    audio_codec: ferrous_core::AudioCodec::Aac,
                    audio_bitrate_kbps: d.audio_bitrate_kbps,
                    audio_tracks: vec![d.audio_track],
                };
                let out = start_output_on(&self.shared, &self.audio, cfg.clone(), vertical, cancel)
                    .map_err(|e| format!("{e:#}"))?;
                Ok((cfg, out, vertical))
            })();
            match prepared {
                Ok((cfg, out, vertical)) => {
                    extras.push(ExtraStream {
                        name: d.name.clone(),
                        vertical,
                        cfg,
                        output: Some(out),
                        attempts: 0,
                        retry_at: None,
                        starting: false,
                    });
                    report.destinations.push(DestinationReport {
                        name: d.name.clone(),
                        result: Ok(()),
                    });
                }
                Err(reason) => {
                    let _ = self.shared.events.try_send(EngineEvent::Error(format!(
                        "Destination not started: {}: {reason}",
                        d.name
                    )));
                    report.destinations.push(DestinationReport {
                        name: d.name.clone(),
                        result: Err(reason),
                    });
                }
            }
        }
        if !extras.is_empty() {
            self.shared.outputs.lock().extras = extras;
        }
        if s.stream.server.trim().is_empty() {
            report.main = None;
            return Ok(report);
        }
        let plan = primary.expect("a server means a primary was planned above");
        let cfg = OutputConfig {
            ffmpeg: self.ffmpeg(),
            target: Target::Stream {
                url: ferrous_output::stream_url(&s.stream.server, &s.stream.key),
            },
            video: ferrous_core::VideoSettings {
                base_width: plan.base.0,
                base_height: plan.base.1,
                output_width: plan.output.0,
                output_height: plan.output.1,
                ..s.video.clone()
            },
            encoder: s.stream.encoder.clone(),
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: s.stream.audio_bitrate_kbps,
            audio_tracks: vec![s.stream.audio_track],
        };
        report.main = Some(
            match start_output_on(
                &self.shared,
                &self.audio,
                cfg.clone(),
                plan.vertical,
                cancel,
            ) {
                Ok(out) => {
                    let mut o = self.shared.outputs.lock();
                    o.stream = Some(out);
                    o.stream_primary_vertical = plan.vertical;
                    o.stream_retry = None;
                    o.stream_last_stop = None;
                    drop(o);
                    *self.shared.stream_config.lock() = Some(cfg);
                    Ok(())
                }
                Err(e) => Err(format!("{e:#}")),
            },
        );
        Ok(report)
    }

    /// Starts the virtual camera ("Ferrous Studio Virtual Camera", 1080p30).
    /// On Windows this registers the camera with the system (Windows 11,
    /// camera source installed); frames flow once an app opens it.
    pub fn start_virtual_camera(&self) -> anyhow::Result<()> {
        self.start_virtual_camera_cancellable(&StartCancel::new())
    }

    /// [`Self::start_virtual_camera`] with a token a stop can cancel before the camera is
    /// registered. The driver call itself cannot be interrupted.
    ///
    /// The camera is created, started and (when it stops) removed on a dedicated
    /// `virtual-camera` thread that owns its own COM apartment — see `vcam_worker`. `Ok` means
    /// Windows registered the camera; `Err` means it did not (Windows 11 and the installed camera
    /// source are required), and in that case the thread is joined and nothing is left registered.
    pub fn start_virtual_camera_cancellable(&self, cancel: &StartCancel) -> anyhow::Result<()> {
        if cancel.is_cancelled() {
            anyhow::bail!("the start was cancelled");
        }
        if self.shared.outputs.lock().vcam.is_some() {
            return Ok(());
        }
        let (tx, rx) = crossbeam_channel::bounded::<VideoFrame>(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let status = Arc::new(VcamStats::default());
        // The thread reports whether Windows registered the camera, so a driver failure is still
        // this call's error and is not stored as a half-started output.
        let (started, start) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (stop, status) = (stop.clone(), status.clone());
            thread::Builder::new()
                .name("virtual-camera".into())
                .spawn(move || vcam_worker(rx, stop, status, started))?
        };
        match wait_for_vcam_start(&start, cancel) {
            Ok(()) => {
                let mut o = self.shared.outputs.lock();
                o.vcam = Some(VirtualCamera {
                    tx,
                    stop,
                    thread: Some(thread),
                    status,
                    started: Instant::now(),
                    last_sent: Instant::now() - Duration::from_secs(1),
                });
                o.vcam_last_stop = None;
                drop(o);
                let _ = self
                    .shared
                    .events
                    .try_send(EngineEvent::Info("Virtual camera started".into()));
                Ok(())
            }
            Err(error) => {
                // Also the cancel path: if the driver was still registering, the thread checks the
                // flag on entry and removes the camera immediately. Joining means the caller can
                // retry knowing the previous attempt left no thread or registration.
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                let cancelled = cancel.is_cancelled();
                self.shared.outputs.lock().vcam_last_stop = Some(StopReport {
                    status: if cancelled {
                        StopStatus::Cancelled
                    } else {
                        StopStatus::StoppedWithError
                    },
                    bytes_written: 0,
                    bytes_piped: 0,
                    frames_written: 0,
                    elapsed: Duration::ZERO,
                    drift_ms: None,
                    audio_chunks_dropped: 0,
                    packets_dropped: 0,
                    gap_note: None,
                    error: (!cancelled).then(|| format!("{error:#}")),
                });
                Err(error)
            }
        }
    }

    /// Stops the virtual camera. The camera's worker thread removes the registration from the
    /// system and exits before this returns, so the completion is already satisfied and the camera
    /// can be started again immediately. The camera's final counters are kept in the status
    /// snapshot's [`last_stop`](OutputStatus::last_stop).
    pub fn stop_virtual_camera(&self) -> StopCompletion {
        let mut o = self.shared.outputs.lock();
        let v = o.vcam.take();
        if let Some(v) = &v {
            let report = StopReport {
                status: StopStatus::Stopped,
                bytes_written: v.status.bytes.load(Ordering::Relaxed),
                bytes_piped: 0,
                frames_written: v.status.frames.load(Ordering::Relaxed),
                elapsed: v.started.elapsed(),
                drift_ms: None,
                audio_chunks_dropped: 0,
                packets_dropped: 0,
                gap_note: None,
                error: None,
            };
            o.vcam_last_stop = Some(report);
        }
        drop(o);
        drop(v);
        finished(Ok(()))
    }

    pub fn is_virtual_camera_active(&self) -> bool {
        self.shared.outputs.lock().vcam.is_some()
    }

    /// (connected to a camera app, frames sent) while the camera is on.
    pub fn virtual_camera_status(&self) -> Option<(bool, u64)> {
        self.shared.outputs.lock().vcam.as_ref().map(|v| {
            (
                v.status.connected.load(Ordering::Relaxed),
                v.status.frames.load(Ordering::Relaxed),
            )
        })
    }

    pub fn is_replay_active(&self) -> bool {
        let o = self.shared.outputs.lock();
        o.replay.is_some() || o.replay_retry.is_some()
    }

    /// Starts keeping the last `settings.replay.seconds` in rolling segments.
    pub fn start_replay(&self) -> anyhow::Result<()> {
        self.start_replay_cancellable(&StartCancel::new())
    }

    /// [`Self::start_replay`] with a token a stop can cancel while the GPU encoder is attached or
    /// between the main and the vertical buffer.
    pub fn start_replay_cancellable(&self, cancel: &StartCancel) -> anyhow::Result<()> {
        if cancel.is_cancelled() {
            anyhow::bail!("the start was cancelled");
        }
        let s = &self.settings;
        let dir = ferrous_core::paths::config_dir().join(format!("replay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let seg = REPLAY_SEGMENT_SECS;
        let cfg = OutputConfig {
            ffmpeg: self.ffmpeg(),
            target: Target::Replay {
                dir: dir.clone(),
                segment_secs: seg,
                count: s.replay.seconds.div_ceil(seg) + 3,
            },
            video: s.video.clone(),
            encoder: s.replay_encoder(),
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: s.record.audio_bitrate_kbps,
            audio_tracks: ferrous_output::tracks_from_mask(s.record.audio_tracks),
        };
        let out = match start_output(&self.shared, &self.audio, cfg.clone(), cancel) {
            Ok(out) => out,
            Err(error) => {
                // A cancelled/failed start must not leave the ring directory (or the segments a
                // racing FFmpeg wrote into it) behind.
                let _ = std::fs::remove_dir_all(&dir);
                return Err(error);
            }
        };
        {
            let mut o = self.shared.outputs.lock();
            o.replay_retry = None;
            o.replay_cfg = Some(cfg.clone());
            o.replay = Some((out, dir.clone()));
            o.replay_last_stop = None;
        }
        if let (true, Some((vw, vh))) = (s.replay.vertical_too, s.video.vertical) {
            if cancel.is_cancelled() {
                // The main buffer is live; the caller's stop path tears it down.
                anyhow::bail!("the start was cancelled");
            }
            let vdir = dir.with_extension("vertical");
            let _ = std::fs::remove_dir_all(&vdir);
            std::fs::create_dir_all(&vdir)?;
            let vcfg = OutputConfig {
                target: Target::Replay {
                    dir: vdir.clone(),
                    segment_secs: seg,
                    count: s.replay.seconds.div_ceil(seg) + 3,
                },
                video: ferrous_core::VideoSettings {
                    base_width: vw,
                    base_height: vh,
                    output_width: vw,
                    output_height: vh,
                    ..s.video.clone()
                },
                ..cfg
            };
            let vout = match start_output_on(&self.shared, &self.audio, vcfg.clone(), true, cancel)
            {
                Ok(vout) => vout,
                Err(error) => {
                    // The main buffer stays live (the caller's stop tears it down); only the
                    // vertical ring that failed to start is removed.
                    let _ = std::fs::remove_dir_all(&vdir);
                    return Err(error);
                }
            };
            let mut o = self.shared.outputs.lock();
            o.replay_vertical_retry = None;
            o.replay_vertical_cfg = Some(vcfg);
            o.replay_vertical = Some((vout, vdir));
        }
        Ok(())
    }

    /// Stops the replay buffer (main and vertical) and returns its completion: `Ok` once every
    /// segment file is closed and its directory removed.
    pub fn stop_replay(&self) -> StopCompletion {
        // Stop feeding, then let each ring's encoder flush before its segment muxer closes (E3).
        let flush = self.shared.release_encoder_leases(EncoderKind::Replay);
        let (vertical, main, queued) = {
            let mut o = self.shared.outputs.lock();
            // A stop during a recovery gap cancels the pending restart and forgets its configs.
            o.replay_retry = None;
            o.replay_vertical_retry = None;
            o.replay_cfg = None;
            o.replay_vertical_cfg = None;
            (
                o.replay_vertical.take(),
                o.replay.take(),
                o.replay_queued_save.take(),
            )
        };
        if let Some(queued) = queued {
            (queued.cancel)("the replay buffer was stopped".into());
        }
        let pending = usize::from(vertical.is_some()) + usize::from(main.is_some());
        if pending == 0 {
            return finished(Ok(()));
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let finaliser = Arc::new(Finaliser::new(tx, pending));
        for (index, slot) in [vertical, main].into_iter().enumerate() {
            let Some((out, dir)) = slot else { continue };
            let finaliser = finaliser.clone();
            let shared = self.shared.clone();
            // Index 1 is the main ring (`[vertical, main]`); the vertical twin has no status slot
            // of its own (see `EngineStatus::replay`).
            let is_main = index == 1;
            let flush = flush.clone();
            thread::spawn(move || {
                wait_for_encoder_flush(&flush, if is_main { "replay" } else { "vertical replay" });
                let report = out.stop_report();
                if is_main {
                    shared.outputs.lock().replay_last_stop = Some(report.clone());
                }
                let _ = std::fs::remove_dir_all(dir);
                finaliser.finish(report.result());
            });
        }
        rx
    }

    /// Saves the buffered history to the recordings folder (in the background).
    pub fn save_replay(&self) -> anyhow::Result<PathBuf> {
        self.save_replay_with_completion().map(|(path, _)| path)
    }

    /// Saves the buffered history and returns a completion that fires once the clip(s) are written.
    ///
    /// Like [`Self::save_replay`] this only snapshots the buffer and spawns the encoder, so it does
    /// not block; the path is valid immediately. The completion is `Ok` once both the main clip and,
    /// when the vertical buffer is on, the vertical clip are finalised, or the first error.
    pub fn save_replay_with_completion(&self) -> anyhow::Result<(PathBuf, StopCompletion)> {
        // A Save pressed while the buffer restarts is queued, not refused: the user pressed the
        // button, and the restarted ring is what there will be to save (see `QueuedReplaySave`).
        let dirs = {
            let o = self.shared.outputs.lock();
            match &o.replay {
                Some((_, dir)) => Some((
                    dir.clone(),
                    o.replay_vertical.as_ref().map(|(_, d)| d.clone()),
                )),
                None if o.replay_retry.is_some() || o.replay_vertical_retry.is_some() => {
                    if o.replay_queued_save.is_some() {
                        anyhow::bail!(
                            "a replay save is already queued; it runs when the buffer is back"
                        );
                    }
                    None
                }
                None => anyhow::bail!("the replay buffer isn't running"),
            }
        };
        let s = &self.settings;
        std::fs::create_dir_all(&s.record.folder)?;
        // The names are the output crate's: two saves in the same second must write two files, and
        // an existing clip must never be replaced (`replay_clip_paths` checks the disk and every
        // name this process already handed out).
        let (out, vertical_path) =
            ferrous_output::replay_clip_paths(&s.record.folder, s.replay.format);
        let (tx, rx) = crossbeam_channel::bounded(1);
        let job = ReplaySaveJob {
            ffmpeg: self.ffmpeg(),
            secs: s.replay.seconds,
            fmt: s.replay.format,
            events: self.shared.events.clone(),
            path: out.clone(),
            vertical_path,
            result: tx.clone(),
        };
        match dirs {
            Some((dir, vdir)) => spawn_replay_save(job, dir, vdir),
            None => {
                let events = self.shared.events.clone();
                let mut o = self.shared.outputs.lock();
                if o.replay_queued_save.is_some() {
                    anyhow::bail!(
                        "a replay save is already queued; it runs when the buffer is back"
                    );
                }
                let cancel_events = events.clone();
                o.replay_queued_save = Some(QueuedReplaySave {
                    not_before: None,
                    give_up_at: None,
                    run: Box::new(move |dir, vdir| spawn_replay_save(job, dir, vdir)),
                    cancel: Box::new(move |why| {
                        let _ = cancel_events
                            .try_send(EngineEvent::Error(format!("Replay save cancelled: {why}")));
                        let _ = tx.send(Err(anyhow::anyhow!(why)));
                    }),
                });
                drop(o);
                let _ = events.try_send(EngineEvent::Info(
                    "The replay buffer is restarting: your Save is queued and runs as soon as the new buffer has filled for a moment".into(),
                ));
            }
        }
        Ok((out, rx))
    }

    /// Stops every stream (main and destinations) and returns its completion: `Ok` once every
    /// connection is closed and its packets flushed.
    pub fn stop_streaming(&self) -> StopCompletion {
        *self.shared.stream_config.lock() = None;
        // Stop feeding every stream (main and extras), then let each one's encoder flush before its
        // muxer closes, so the last pictures are sent rather than refused (E3). The wait is bounded
        // and happens on the per-output threads below, never here.
        let flush = self.shared.release_encoder_leases(EncoderKind::Stream);
        let (extras, main) = {
            let mut o = self.shared.outputs.lock();
            o.stream_retry = None;
            o.stream_primary_vertical = false;
            (std::mem::take(&mut o.extras), o.stream.take())
        };
        let pending = extras.len() + usize::from(main.is_some());
        if pending == 0 {
            return finished(Ok(()));
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let finaliser = Arc::new(Finaliser::new(tx, pending));
        for e in extras {
            let finaliser = finaliser.clone();
            let flush = flush.clone();
            let name = e.name;
            thread::spawn(move || {
                wait_for_encoder_flush(&flush, &format!("stream {name}"));
                let result = match e.output {
                    Some(out) => out.stop_report().result(),
                    None => Ok(()),
                };
                if let Err(error) = &result {
                    log::warn!("stream stop ({name}): {error:#}");
                }
                finaliser.finish(result);
            });
        }
        if let Some(out) = main {
            let events = self.shared.events.clone();
            let shared = self.shared.clone();
            let finaliser = finaliser;
            thread::spawn(move || {
                wait_for_encoder_flush(&flush, "stream");
                let report = out.stop_report();
                shared.outputs.lock().stream_last_stop = Some(report.clone());
                let result = report.result();
                if let Err(e) = &result {
                    log::warn!("stream stop: {e}");
                }
                let _ = events.try_send(saved_event("Stream ended".into(), &report));
                finaliser.finish(result);
            });
        }
        rx
    }
}

/// How long a quit waits for **all** outputs to finalise, in total.
///
/// One output's stop already has [`ferrous_output::STOP_BOUND`] (17 s in a release build: a 15 s
/// FFmpeg finalise grace plus a 2 s writer-join grace). Quitting used to pay that per output,
/// serially — a stream, a recording, the vertical companion and two replay rings could take ~85 s —
/// and the vertical companion was never stopped explicitly at all (it was finalised later, during
/// `Shared`'s drop, with no bound). Now every output finalises on its own thread and the quit waits
/// this one bound for all of them.
const QUIT_BOUND: Duration = {
    let stop = ferrous_output::STOP_BOUND;
    Duration::from_millis(stop.as_millis() as u64 + 500)
};

/// What a bounded quit did, for the shutdown log line.
#[derive(Debug, Default, PartialEq, Eq)]
struct StopSummary {
    /// Outputs whose muxer finalised normally.
    finished: usize,
    /// Outputs still running when the bound expired: their muxer was terminated, so the file ends
    /// at the last packet written (truncated, never deleted).
    terminated: usize,
}

/// One output to finalise while the engine goes away.
struct QuitOutput {
    label: &'static str,
    output: Output,
    /// A replay ring's generation directory: removed only after its muxer has exited (a ring whose
    /// muxer was terminated keeps its segments, which is recoverable; deleting them is not).
    dir: Option<PathBuf>,
}

/// The outputs (and the virtual camera) taken out of [`Outputs`] for the quit path.
struct QuitWork {
    outputs: Vec<QuitOutput>,
    /// Not an `Output`: no muxer, no stop report. Its worker is joined by its own `Drop`, which runs
    /// after the outputs so the camera keeps publishing until the last one is finalised.
    vcam: Option<VirtualCamera>,
}

/// Runs `run` on one thread per job and waits at most `bound` **in total**.
///
/// Returns `(finished, terminated)`: how many jobs completed and how many were still running when
/// the bound expired, in which case `terminate` is called for each with the key the caller attached
/// to its job, and the job threads are detached. This is the whole quit contract, and it is generic
/// so it is tested without an encoder: N jobs that each block for `job_time` cost
/// `min(bound, job_time)`, never `N * job_time`.
fn run_bounded<J, K>(
    jobs: Vec<(J, K)>,
    bound: Duration,
    run: impl Fn(J) + Send + Sync + 'static,
    terminate: impl Fn(K),
) -> (usize, usize)
where
    J: Send + 'static,
    K: Copy + Send + 'static,
{
    let pending = jobs.len();
    if pending == 0 {
        return (0, 0);
    }
    let run = std::sync::Arc::new(run);
    let (tx, rx) = crossbeam_channel::unbounded::<(usize, K)>();
    let mut keys = Vec::with_capacity(pending);
    for (index, (job, key)) in jobs.into_iter().enumerate() {
        keys.push(key);
        let send = tx.clone();
        let run = std::sync::Arc::clone(&run);
        let spawned = thread::Builder::new()
            .name("quit-output".into())
            .spawn(move || {
                run(job);
                let _ = send.send((index, key));
            });
        if let Err(e) = spawned {
            // Its job was dropped with the closure; count it as finished so nothing is terminated
            // for a thread that never started.
            log::warn!("quit: could not start an output stop thread: {e}");
            let _ = tx.send((index, key));
        }
    }
    drop(tx);
    let deadline = Instant::now() + bound;
    let mut done = vec![false; pending];
    let mut finished = 0;
    while finished < pending {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left) {
            Ok((index, _)) => {
                if !done[index] {
                    done[index] = true;
                    finished += 1;
                }
            }
            Err(_) => break,
        }
    }
    let mut terminated = 0;
    for (index, key) in keys.iter().enumerate() {
        if done[index] {
            continue;
        }
        terminate(*key);
        terminated += 1;
    }
    (finished, terminated)
}

/// Finalises every output concurrently, within [`QUIT_BOUND`].
fn finalise_outputs(outputs: Vec<QuitOutput>) -> StopSummary {
    let jobs: Vec<(QuitOutput, u32)> = outputs
        .into_iter()
        .map(|item| {
            let pid = item.output.pid();
            (item, pid)
        })
        .collect();
    let (finished, terminated) = run_bounded(
        jobs,
        QUIT_BOUND,
        |item| {
            let report = item.output.stop_report();
            if let Some(dir) = &item.dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            if let Some(error) = report.error.as_deref() {
                log::warn!("quit: {} stopped with an error: {error}", item.label);
            }
            // `item.output` drops here; `stop_report` is idempotent and already cached its report.
        },
        terminate_process,
    );
    StopSummary {
        finished,
        terminated,
    }
}

/// Terminates a process this engine started (an output's FFmpeg muxer), by pid.
///
/// Used only when [`QUIT_BOUND`] expires: the muxer is wedged (a dead network stream, a stuck disk)
/// and the alternative is leaving it running after the app exits. The file ends at the last packet
/// written, which is what a kill gives; everything up to that point is in it.
fn terminate_process(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        // SAFETY: opening a pid for termination; the handle is closed here either way.
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(handle, 1);
                let _ = CloseHandle(handle);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    log::warn!(
        "quit: terminated muxer pid {pid} (did not finish within {} ms)",
        QUIT_BOUND.as_millis()
    );
}

/// Takes everything that must be finalised at quit out of `Outputs`, in one lock.
///
/// The vertical companion is included like any other output: before this it was left to `Shared`'s
/// drop, which ran after the render thread was joined, with no lease wait and no bound.
fn take_quit_work(o: &mut Outputs) -> QuitWork {
    let mut outputs = Vec::new();
    let mut push = |output: Option<Output>, label: &'static str, dir: Option<PathBuf>| {
        if let Some(output) = output {
            outputs.push(QuitOutput { label, output, dir });
        }
    };
    push(o.record.take(), "recording", None);
    push(o.record_vertical.take(), "vertical recording", None);
    push(o.stream.take(), "stream", None);
    for extra in o.extras.drain(..) {
        push(extra.output, "destination", None);
    }
    if let Some((out, dir)) = o.replay.take() {
        push(Some(out), "replay", Some(dir));
    }
    if let Some((out, dir)) = o.replay_vertical.take() {
        push(Some(out), "vertical replay", Some(dir));
    }
    // Paths and configs exist for restarts and status only; nothing can restart during a quit.
    o.record_path = None;
    o.record_vertical_path = None;
    o.record_base = None;
    o.record_cfg = None;
    o.replay_cfg = None;
    o.replay_vertical_cfg = None;
    QuitWork {
        outputs,
        vcam: o.vcam.take(),
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // A pending M3 restart must not spawn an output while the engine is going away; a restart
        // thread already running sees the cleared recovery and drops what it started.
        let queued;
        {
            let mut o = self.shared.outputs.lock();
            o.record_retry = None;
            o.replay_retry = None;
            o.replay_vertical_retry = None;
            queued = o.replay_queued_save.take();
        }
        // The stream is not running any more; a status read from another thread must not see a
        // configuration for it (this is what `stop_streaming` did before the concurrent quit).
        *self.shared.stream_config.lock() = None;
        if let Some(queued) = queued {
            (queued.cancel)("the engine is shutting down".into());
        }
        // Stop composing first: nothing new is pushed while the outputs finalise (and the render
        // thread is already on its way out of the loop).
        self.shared.stop.store(true, Ordering::Relaxed);
        // The encoders' last chance to hand over the pictures they still hold (E3), bounded.
        let flush = self.shared.release_all_encoder_leases();
        wait_for_encoder_flush(&flush, "engine shutdown");
        // Every output finalises concurrently, against one bound (E8): a stream, a recording, the
        // vertical companion and both replay rings cost one bound together, not one each.
        let QuitWork { outputs, vcam } = take_quit_work(&mut self.shared.outputs.lock());
        let summary = finalise_outputs(outputs);
        drop(vcam);
        log::info!(
            "engine shutdown: {} output(s) finalised, {} terminated after the {} ms quit bound",
            summary.finished,
            summary.terminated,
            QUIT_BOUND.as_millis()
        );
        if let Some(h) = self.render.take() {
            let _ = h.join();
        }
    }
}

fn apply_device_audio(audio: &AudioEngine, settings: &Settings) {
    let a = &settings.audio;
    if let Some(c) = audio.mixer.channel("desktop") {
        c.set_volume(a.desktop_volume);
        c.set_muted(a.desktop_muted);
        c.filters.lock().set(&a.desktop_filters);
        c.set_tracks(a.desktop_tracks);
        c.set_monitor(monitor_mode(a.desktop_monitor));
        c.set_delay_ms(a.desktop_delay_ms);
    }
    if let Some(c) = audio.mixer.channel("mic") {
        c.set_volume(a.mic_volume);
        c.set_muted(a.mic_muted);
        c.filters.lock().set(&a.mic_filters);
        c.set_tracks(a.mic_tracks);
        c.set_monitor(monitor_mode(a.mic_monitor));
        c.set_delay_ms(a.mic_delay_ms);
    }
    // Everything about an extra channel except its device/loopback/enabled (which need the
    // stream reopened, see `audio_devices_changed`) is adjustable live, the same as above.
    for e in &a.extra_inputs {
        if let Some(c) = audio.mixer.channel(&e.id) {
            c.set_volume(e.volume);
            c.set_muted(e.muted);
            c.filters.lock().set(&e.filters);
            c.set_tracks(e.tracks);
            c.set_monitor(monitor_mode(e.monitor));
            c.set_delay_ms(e.delay_ms);
        }
    }
    if let Some(c) = audio.mixer.channel("soundboard") {
        let s = &settings.soundboard.channel;
        c.set_volume(s.volume);
        c.set_muted(s.muted);
        c.filters.lock().set(&s.filters);
        c.set_tracks(s.tracks);
        c.set_monitor(monitor_mode(s.monitor));
        c.set_delay_ms(s.delay_ms);
    }
}

fn monitor_mode(v: u8) -> ferrous_audio::MonitorMode {
    match v {
        1 => ferrous_audio::MonitorMode::MonitorOnly,
        2 => ferrous_audio::MonitorMode::MonitorAndOutput,
        _ => ferrous_audio::MonitorMode::Off,
    }
}

fn audio_devices_changed(a: &Settings, b: &Settings) -> bool {
    // Extra channels compared on id/device/loopback/enabled only: a volume or mute change (or
    // adding/removing a group label) must not restart every audio device and drop a few frames
    // of sound, the same as desktop/mic volume changes don't.
    let extra_shape = |s: &Settings| -> Vec<(String, String, bool, bool)> {
        s.audio
            .extra_inputs
            .iter()
            .map(|e| (e.id.clone(), e.device.clone(), e.loopback, e.enabled))
            .collect()
    };
    a.audio.desktop_device != b.audio.desktop_device
        || a.audio.mic_device != b.audio.mic_device
        || a.audio.desktop_enabled != b.audio.desktop_enabled
        || a.audio.mic_enabled != b.audio.mic_enabled
        || extra_shape(a) != extra_shape(b)
}

#[cfg(test)]
#[test]
fn the_soundboard_channel_takes_its_saved_settings() {
    let mut s = Settings::default();
    (s.audio.desktop_enabled, s.audio.mic_enabled) = (false, false);
    let audio = AudioEngine::start(&s.audio);
    let _board = SoundboardEngine::start(audio.mixer.clone());
    s.soundboard.channel = ferrous_core::ChannelSettings {
        volume: 0.5,
        muted: true,
        tracks: 0b10,
        monitor: 2,
        delay_ms: 40,
        ..Default::default()
    };
    apply_device_audio(&audio, &s);
    let c = audio.mixer.channel("soundboard").expect("its channel");
    assert_eq!(c.monitor(), ferrous_audio::MonitorMode::MonitorAndOutput);
    assert_eq!((c.volume(), c.muted()), (0.5, true));
    assert_eq!((c.tracks(), c.delay_ms()), (0b10, 40));
}

#[cfg(test)]
#[test]
fn a_monitor_switch_is_a_live_change_not_a_pipeline_restart() {
    let base = Settings::default();
    let mut monitor = base.clone();
    monitor.audio.monitor_device = Some("Some DAC".into());
    assert!(
        !audio_devices_changed(&monitor, &base),
        "the monitoring device is switched on the audio thread (§14.15), so it must not gate on \
         `restart_refusal` while an output is live"
    );
    let mut mic = base.clone();
    mic.audio.mic_device = Some("USB Mic".into());
    assert!(
        audio_devices_changed(&mic, &base),
        "a capture-device change still restarts the audio engine"
    );
}

#[cfg(test)]
#[test]
fn a_scaled_jpeg_link_plans_jfif_at_the_link_size() {
    let s = plan_nv12_served(
        (1920, 1080),
        false,
        &[],
        &[JpegLinkNeed {
            size: (1280, 720),
            full_chroma: false,
        }],
        true,
    );
    assert_eq!(
        s.plan,
        Nv12Plan::Scaled((1280, 720)),
        "the pass writes the Link's size, so its NV12 is the picture the sender encodes"
    );
    assert!(s.jfif && !s.full_chroma);
    assert_eq!(s.unserved_jpeg, 0);
}

#[cfg(test)]
#[test]
fn a_canvas_420_link_is_the_same_plan_as_before() {
    for (canvas, size) in [((1920, 1080), (1920, 1080)), ((1280, 720), (1280, 720))] {
        let s = plan_nv12_served(
            canvas,
            false,
            &[],
            &[JpegLinkNeed {
                size,
                full_chroma: false,
            }],
            true,
        );
        assert_eq!(s.plan, Nv12Plan::Canvas);
        assert!(s.jfif, "the common case still takes the GPU YCbCr path");
        assert!(!s.full_chroma);
        assert_eq!(s.unserved_jpeg, 0);
    }
}

#[cfg(test)]
#[test]
fn a_444_jpeg_link_gets_full_chroma_but_a_mixed_pair_serves_420() {
    let all_444 = plan_nv12_served(
        (1920, 1080),
        false,
        &[],
        &[JpegLinkNeed {
            size: (1280, 720),
            full_chroma: true,
        }],
        true,
    );
    assert_eq!(all_444.plan, Nv12Plan::Scaled((1280, 720)));
    assert!(all_444.jfif && all_444.full_chroma);

    let mixed = plan_nv12_served(
        (1920, 1080),
        false,
        &[],
        &[
            JpegLinkNeed {
                size: (1280, 720),
                full_chroma: true,
            },
            JpegLinkNeed {
                size: (1280, 720),
                full_chroma: false,
            },
        ],
        true,
    );
    assert!(
        mixed.jfif && !mixed.full_chroma,
        "one pass cannot be two chroma layouts; the default format is served"
    );
    assert_eq!(
        mixed.unserved_jpeg, 1,
        "the 4:4:4 link keeps its BGRA fallback instead of an upsampled 4:2:0 picture"
    );
}

#[cfg(test)]
#[test]
fn a_video_consumer_wins_the_single_pass_over_a_jpeg_link() {
    let s = plan_nv12_served(
        (1920, 1080),
        false,
        &[(1920, 1080)],
        &[JpegLinkNeed {
            size: (1280, 720),
            full_chroma: false,
        }],
        true,
    );
    assert_eq!(s.plan, Nv12Plan::Canvas);
    assert!(
        !s.jfif,
        "one pass, one colour formula: the encoders' NV12 wins"
    );
    assert_eq!(s.unserved_jpeg, 1, "the JPEG link falls back to BGRA");
}

#[cfg(test)]
#[test]
fn two_jpeg_links_at_different_sizes_fall_back_rather_than_guessing() {
    let s = plan_nv12_served(
        (1920, 1080),
        false,
        &[],
        &[
            JpegLinkNeed {
                size: (1280, 720),
                full_chroma: false,
            },
            JpegLinkNeed {
                size: (960, 540),
                full_chroma: false,
            },
        ],
        true,
    );
    assert_eq!(s.plan, Nv12Plan::Off);
    assert!(!s.jfif);
    assert_eq!(s.unserved_jpeg, 2);
}
fn output_status(
    o: Option<&Output>,
    reconnecting: bool,
    starting: bool,
    last_stop: Option<&StopReport>,
) -> OutputStatus {
    match o {
        Some(o) => {
            let state = o.state();
            OutputStatus {
                active: true,
                zero_copy: o.is_encoded_input(),
                reconnecting,
                phase: state.phase,
                elapsed: o.elapsed(),
                bitrate_kbps: state.bitrate_kbps,
                speed: state.speed,
                frames_written: state.frames_written,
                frames_skipped: o.stats.frames_skipped.load(Ordering::Relaxed),
                packets_dropped: o.stats.packets_dropped.load(Ordering::Relaxed),
                bytes_written: state.bytes_piped,
                bytes_output: state.bytes_written,
                replay: state.replay,
                last_stop: state.stop,
            }
        }
        None => {
            let phase = if reconnecting {
                if starting {
                    OutputPhase::Starting
                } else {
                    OutputPhase::Failed
                }
            } else {
                last_stop.map(StopReport::phase).unwrap_or_default()
            };
            OutputStatus {
                reconnecting,
                phase,
                bytes_output: last_stop.map(|r| r.bytes_written).unwrap_or(0),
                last_stop: last_stop.cloned(),
                ..Default::default()
            }
        }
    }
}

/// The virtual camera's numbers in the same shape as the other outputs, so a snapshot has no
/// clock or counter of its own.
fn vcam_output_status(v: Option<&VirtualCamera>, last_stop: Option<&StopReport>) -> OutputStatus {
    match v {
        Some(v) => OutputStatus {
            active: true,
            phase: OutputPhase::Running,
            elapsed: v.started.elapsed(),
            frames_written: v.status.frames.load(Ordering::Relaxed),
            bytes_written: v.status.bytes.load(Ordering::Relaxed),
            bytes_output: v.status.bytes.load(Ordering::Relaxed),
            ..Default::default()
        },
        None => OutputStatus {
            phase: last_stop.map(StopReport::phase).unwrap_or_default(),
            bytes_output: last_stop.map(|r| r.bytes_written).unwrap_or(0),
            last_stop: last_stop.cloned(),
            ..Default::default()
        },
    }
}

fn spawn_render(
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    settings: &Settings,
) -> JoinHandle<()> {
    // R7 follow-up: the new loop's applied snapshot. Publishing it here (rather than handing the
    // value into `render_loop`) is what lets a later `Reconfigure` apply land in the same loop.
    publish_video(
        &shared.video,
        &shared.video_generation,
        settings.video.clone(),
    );
    let ffmpeg = ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path);
    // The render thread that this one replaces published its device when it exited (R7). A change
    // that needs a different device cleared it (`apply_settings`), so whatever is here may be reused.
    let handoff = shared.render_handoff.lock().take();
    thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            // The compositor's parallel work gets a pool of its own, which
            // this thread joins. On the shared global pool, Ferrous Link's JPEG
            // encoder, filters and previews queue alongside it, and a frame
            // could wait mid-composite for their work to finish.
            let threads = thread::available_parallelism().map_or(4, |n| n.get());
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .use_current_thread()
                .thread_name(|i| format!("compose-{i}"))
                .start_handler(|_| raise_thread_priority())
                .build()
                .map_err(|e| log::warn!("render pool: {e}; using the shared pool"))
                .ok();
            raise_thread_priority();
            match &pool {
                Some(p) => p.install(|| render_loop(shared, audio, ffmpeg, handoff)),
                None => render_loop(shared, audio, ffmpeg, handoff),
            }
            drop(pool);
        })
        .expect("spawn render thread")
}

/// Waits for the camera thread to report whether Windows registered the camera.
///
/// Polls so a cancelled start is not stuck behind the driver call; the thread still finishes the
/// registration and the caller joins it, so cancelling never leaks a registration.
fn wait_for_vcam_start(
    start: &Receiver<anyhow::Result<()>>,
    cancel: &StartCancel,
) -> anyhow::Result<()> {
    loop {
        if cancel.is_cancelled() {
            anyhow::bail!("the start was cancelled");
        }
        match start.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                anyhow::bail!("the virtual-camera thread exited before registering the camera")
            }
        }
    }
}

/// The virtual-camera thread: owns the camera for its whole life and feeds it program frames.
///
/// Media Foundation's virtual camera is a COM object bound to the apartment of the thread that
/// created it, so one dedicated thread both initializes a multithreaded apartment (MTA) and
/// creates, starts and removes the camera. Nothing about the camera is touched from the caller's
/// thread (the FFI worker or the GUI), which only sends frames and a stop flag. `start` carries
/// the registration result back once; the thread then runs [`vcam_loop`] until `stop` and removes
/// the camera before it exits.
fn vcam_worker(
    rx: Receiver<VideoFrame>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    status: Arc<VcamStats>,
    start: Sender<anyhow::Result<()>>,
) {
    #[cfg(windows)]
    {
        let apartment = match Apartment::new() {
            Ok(apartment) => apartment,
            Err(error) => {
                let _ = start.send(Err(error));
                return;
            }
        };
        let camera = match ferrous_vcam::win::Camera::start() {
            Ok(camera) => camera,
            Err(error) => {
                let _ = start.send(Err(error));
                return;
            }
        };
        let _ = start.send(Ok(()));
        vcam_loop(rx, &stop, &status);
        // Removed on the thread that registered it, before `VirtualCamera::drop` returns.
        camera.stop();
        drop(apartment);
    }
    #[cfg(not(windows))]
    {
        let _ = start.send(Ok(()));
        vcam_loop(rx, &stop, &status);
    }
}

/// The thread's COM apartment, left when the thread exits.
///
/// The engine never initializes COM on its caller threads, so the camera thread initializes its
/// own (MTA, which is what Media Foundation wants) instead of depending on the apartment of
/// whichever thread happened to call `start_virtual_camera`.
#[cfg(windows)]
struct Apartment;

#[cfg(windows)]
impl Apartment {
    fn new() -> anyhow::Result<Self> {
        use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        // SAFETY: this is a brand-new thread, so it has no apartment yet and owns this one until
        // it exits; `CoUninitialize` is paired in `Drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            anyhow::bail!(
                "the virtual-camera thread is already in a single-threaded apartment; \
                 Media Foundation needs an MTA"
            );
        }
        hr.ok().map_err(|error| {
            anyhow::anyhow!("initializing the virtual camera's COM apartment: {error}")
        })?;
        Ok(Self)
    }
}

#[cfg(windows)]
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with the successful `CoInitializeEx` above, on the same thread.
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

/// Converts program frames to 1080p NV12 and writes them for the camera.
fn vcam_loop(rx: Receiver<VideoFrame>, stop: &std::sync::atomic::AtomicBool, status: &VcamStats) {
    let mut producer: Option<ferrous_vcam::Producer> = None;
    let mut last_try = Instant::now() - Duration::from_secs(5);
    let mut conv: Option<((u32, u32), ferrous_output::convert::Converter)> = None;
    let mut nv12 = Vec::new();
    let mut last_src: Option<Arc<Vec<u8>>> = None;
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        if producer.is_none() && last_try.elapsed() > Duration::from_secs(1) {
            last_try = Instant::now();
            producer = ferrous_vcam::Producer::open().ok();
            status
                .connected
                .store(producer.is_some(), Ordering::Relaxed);
        }
        let Some(p) = &producer else { continue };
        // The same buffer as last time (a static scene): the NV12 we
        // already have is still right, so just publish it again.
        if same_buffer(&last_src, &frame) && !nv12.is_empty() {
            p.write(&nv12);
            status.frames.fetch_add(1, Ordering::Relaxed);
            status.bytes.fetch_add(nv12.len() as u64, Ordering::Relaxed);
            continue;
        }
        last_src = Some(frame.data.clone());
        let size = (frame.width, frame.height);
        if conv.as_ref().map(|c| c.0) != Some(size) {
            conv = Some((
                size,
                ferrous_output::convert::Converter::new(
                    size,
                    (ferrous_vcam::WIDTH, ferrous_vcam::HEIGHT),
                    ferrous_output::convert::YuvLayout::Nv12,
                ),
            ));
        }
        conv.as_ref().unwrap().1.convert(&frame.data, &mut nv12);
        p.write(&nv12);
        status.frames.fetch_add(1, Ordering::Relaxed);
        status.bytes.fetch_add(nv12.len() as u64, Ordering::Relaxed);
    }
}

/// True when `frame` is the very buffer last used (nothing new to show).
fn same_buffer(last: &Option<Arc<Vec<u8>>>, frame: &VideoFrame) -> bool {
    last.as_ref().is_some_and(|l| Arc::ptr_eq(l, &frame.data))
}

/// Whether the program picture must be read back as BGRA for the virtual camera on this frame.
///
/// The camera takes whole frames at 30 fps, so only frames around its next send need the read-back.
/// Without pipelining the read-back is this frame's picture, so only a due frame asks for it. With
/// pipelined read-back the picture returned now was requested last frame, so a frame that is not
/// due but whose next frame will be asks now, and a due frame asks again only when the previous
/// frame asked for nothing (otherwise its picture is already on the way). At a canvas rate equal to
/// the camera's every frame is due, so each one requests the picture for the next.
fn vcam_wants_bgra(
    since_last: Duration,
    interval: Duration,
    period: Duration,
    pipelined: bool,
    previous_read_back: bool,
) -> bool {
    let due = since_last >= interval;
    if !pipelined {
        return due;
    }
    if due {
        period >= interval || !previous_read_back
    } else {
        since_last + period >= interval
    }
}

/// Which preview a frame is for.
#[derive(Clone, Copy)]
enum PreviewKind {
    Program = 0,
    Vertical = 1,
    Studio = 2,
}

/// Per preview kind: the frame to show, the width to make it, its serial.
type PreviewSlots = [Option<(VideoFrame, u32, u64)>; 3];

/// Makes the UI previews (downscale + RGBA) on its own thread, so the render
/// thread only hands over a frame pointer. Each kind has a one-frame slot:
/// if the worker falls behind, the newest frame wins.
struct PreviewWorker {
    jobs: Arc<Mutex<PreviewSlots>>,
    wake: crossbeam_channel::Sender<()>,
}

impl PreviewWorker {
    fn start(shared: Arc<Shared>) -> Self {
        let jobs: Arc<Mutex<PreviewSlots>> = Arc::default();
        let (wake, woken) = crossbeam_channel::bounded::<()>(1);
        let j = jobs.clone();
        let _ = thread::Builder::new()
            .name("preview".into())
            .spawn(move || {
                while woken.recv().is_ok() {
                    let pending = std::mem::take(&mut *j.lock());
                    for (kind, job) in pending.into_iter().enumerate() {
                        let Some((frame, width, serial)) = job else {
                            continue;
                        };
                        let (w, h, rgba) = ferrous_render::preview_rgba(&frame, width);
                        let p = Some(Arc::new(PreviewFrame {
                            width: w,
                            height: h,
                            rgba,
                            serial,
                        }));
                        match kind {
                            0 => *shared.preview.lock() = p,
                            1 => *shared.vertical_preview.lock() = p,
                            _ => *shared.studio_preview.lock() = p,
                        }
                    }
                    shared.notify_frame();
                }
            });
        Self { jobs, wake }
    }

    fn submit(&self, kind: PreviewKind, frame: &VideoFrame, width: u32, serial: u64) {
        self.jobs.lock()[kind as usize] = Some((frame.clone(), width, serial));
        let _ = self.wake.try_send(());
    }
}

/// Rendering ahead of encoders, previews and background work keeps frame
/// times steady when the CPU is busy (a game, encoders, Ferrous Link).
/// Windows: above-normal priority. Elsewhere raising needs privileges, so
/// threads stay at the default.
fn raise_thread_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

/// Keeps Windows from sleeping or blanking the display while Ferrous is streaming or recording
/// (OBS does the same). The state belongs to the calling thread, so it is set and cleared there.
struct KeepAwake(bool);

impl KeepAwake {
    fn set(&mut self, on: bool) {
        if on == self.0 {
            return;
        }
        self.0 = on;
        #[cfg(windows)]
        // SAFETY: plain Win32 call that only changes this thread's execution-state request.
        unsafe {
            use windows::Win32::System::Power::{
                SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
            };
            SetThreadExecutionState(if on {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS
            });
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Asks Windows to schedule this process's GPU work ahead of other
/// programs' (the same call OBS makes): rendering lag shrinks when a game
/// uses the whole GPU. "Realtime" needs administrator rights, so "high" is
/// the fallback. No-op elsewhere.
fn raise_gpu_priority() {
    #[cfg(windows)]
    ferrous_render::ferrous_nvenc::priority::go_first();
    #[cfg(windows)]
    unsafe {
        #[link(name = "gdi32")]
        extern "system" {
            fn D3DKMTSetProcessSchedulingPriorityClass(process: isize, class: i32) -> i32;
        }
        let me = windows::Win32::System::Threading::GetCurrentProcess().0 as isize;
        for (class, name) in [(4, "high"), (5, "realtime")] {
            if D3DKMTSetProcessSchedulingPriorityClass(me, class) >= 0 {
                log::info!("GPU scheduling priority: {name}");
                return;
            }
        }
        log::warn!("couldn't raise the GPU scheduling priority");
    }
}

/// Frames of timing history kept (10 s at 60 fps).
const FRAME_HISTORY: usize = 600;

/// Publishes a submitted shared slot for `target`. The first frame of a generation takes a lease so
/// the ring cannot be dropped while it is the published (but not yet acquired) generation.
fn publish_shared_preview(shared: &Shared, target: CanvasTarget, preview: SharedPreview) {
    let mut published = shared.shared_preview.lock();
    publish_into_slot(&mut published[target.index()], preview);
}

/// Multiview tier (b): the same publication rule for the grid's sheet ring, which is not a canvas
/// target and therefore has its own slot.
fn publish_shared_sheet(shared: &Shared, preview: SharedPreview) {
    let mut published = shared.multiview_sheet.lock();
    publish_into_slot(&mut published, preview);
}

/// [`publish_shared_preview`]'s body, for one publication slot.
fn publish_into_slot(slot: &mut Option<PublishedSharedPreview>, preview: SharedPreview) {
    if slot
        .as_ref()
        .is_some_and(|p| p.preview.generation == preview.generation)
    {
        if let Some(existing) = slot.as_mut() {
            existing.preview = preview;
        }
        return;
    }
    preview.lifetime.acquire();
    let hold = PublishedGeneration(preview.lifetime.clone());
    // Replacing the publication ends the previous generation's hold (when `previous` drops, off the
    // lock); prune after that, so a retired ring only this hold kept alive is freed at once.
    let previous = slot.replace(PublishedSharedPreview {
        preview,
        _hold: hold,
    });
    drop(previous);
    let _ = ferrous_render::prune_retired_shared_rings();
}

/// FILTERS-AB: the shortest interval between two *chain* updates of the preview target. A new item
/// or side is applied immediately (a toggle has to feel like a toggle); a new chain for the same
/// item and side waits for this, so a slider drag sends one compose per interval at most and the
/// last edit wins. One published frame is 33 ms at the pane's 30 fps, so the delay is one pane tick.
const FILTER_AB_COALESCE: Duration = Duration::from_millis(100);

/// Whether the studio preview target composes this frame.
///
/// Only while the target's ring exists and its rate gate is due, and only if a window holds it —
/// with one exception: a generation that has not published anything yet gets one frame, because a
/// consumer cannot acquire a ring it has never been handed. After that, an unheld target costs
/// nothing (idle stays idle).
fn preview_target_due(ring_ready: bool, held: bool, published: bool, due: bool) -> bool {
    ring_ready && due && (held || !published)
}

/// [`preview_target_due`] for the multiview sheet, with one addition: "a window holds it" is also
/// true for a shell that **displays** the sheet without leasing it.
///
/// The egui window samples the sheet's published slot on the window's own device and never acquires
/// the D3D12 ring, so there is no lease to hold; [`Engine::set_multiview_sheet_displayed`] is its
/// "a window holds it". Everything else is the preview's rule: the ring must exist, the rate gate
/// must be due, and the first frame of a generation is always drawn. A closed dock sends no grid
/// request, so `ready` is false and nothing composes (`MULTIVIEW-DESIGN.md` 10.7).
fn multiview_sheet_due(
    ready: bool,
    held: bool,
    displayed: bool,
    published: bool,
    due: bool,
) -> bool {
    preview_target_due(ready, held || displayed, published, due)
}

/// The engine's window-device sheet slot ([`Engine::window_multiview_sheet`]), from one frame's
/// inputs:
///
/// * `requested` — the grid request the render loop applied. A withdrawn grid has no picture to
///   hand out, and the slot is dropped in the same frame the ring is retired.
/// * `sheet` — the compositor's `window_multiview_sheet()`: the published slot as `(texture,
///   generation)`. It is `None` on a compositor with a device of its own (no *GPU preview*) and
///   before the first publication, so such a shell keeps its programme picture in every tile.
/// * `serial` — the sheet publication the texture holds.
///
/// Generic over the picture so the rule can be pinned without a GPU (production passes the
/// `wgpu::Texture` straight through; the compositor's own tests prove the pixels).
fn window_sheet_slot<T>(
    requested: bool,
    sheet: Option<(T, u64)>,
    serial: u64,
) -> Option<(T, u64, u64)> {
    if !requested {
        return None;
    }
    let (picture, generation) = sheet?;
    Some((picture, generation, serial))
}

/// Whether studio mode's pane is served by its preview ring: the target is applied, the adapter
/// accepted a ring, and that ring serves at least one consumer. Both the preview target's compose
/// gate and the program picture's studio penalties (A1) are this one condition.
fn preview_ring_serves_pane(applied: bool, supported: bool, consumers: usize) -> bool {
    applied && supported && consumers > 0
}

/// Whether the program picture has to pay studio mode's penalties this frame: the full BGRA
/// read-back and the synchronous (non-pipelined) compose.
///
/// A1: only the CPU preview path needs them. It composes the staging scene on this same compositor
/// right after the program's compose, so the program picture is handed to the CPU as well, and the
/// compose that feeds it has to drain the pipeline first. Once the preview ring is live the pane
/// takes its picture from that ring (its own compose, its own submit), and nothing on the CPU looks
/// at the program picture for studio mode's sake: the read-back and the stall would be paid for
/// nobody.
fn studio_costs_program_readback(studio_on: bool, ring_serves_pane: bool) -> bool {
    studio_on && !ring_serves_pane
}

/// Whether the program ring is the **only** thing that wants the program picture this frame.
///
/// [`MAIN_REASONS`] is the list of consumers that keep the main canvas composing; the ring is one of
/// them, and every other entry needs the picture *itself* (a read-back, an output, a Link, the
/// camera, studio mode, a transition, a GPU encoder, an extra output). Only when the ring is alone
/// may a frame the ring's rate gate is **not due** for reuse the last picture instead of composing:
/// the ring publishes nothing that frame either way (`AUDIT-RENDER-PIPELINE.md` R1), so the picture
/// would be read back by nobody.
///
/// The vertical canvas already worked this way (`v_ring_only` in `render_loop`); this is the program
/// canvas's version of the same rule.
fn ring_is_the_only_main_reason(reasons: [bool; MAIN_REASONS.len()]) -> bool {
    reasons[MAIN_REASON_RING]
        && !reasons
            .iter()
            .enumerate()
            .any(|(i, on)| i != MAIN_REASON_RING && *on)
}

/// The program ring's facts for one frame, and the single source the gate and the counters read
/// (`AUDIT-RENDER-PIPELINE.md` R1 for the skip, R11 for the counters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RingFrame {
    /// A slot was handed to the ring's consumers: the target was due and live.
    published: bool,
    /// The rate gate suppressed this frame: the ring is requested, but this is not one of its due
    /// frames, so nothing was published. Every `gated` frame is a publication the ring did not get.
    gated: bool,
    /// The program composition was served from the previous picture (R1's saving): not a due frame,
    /// the ring is the only consumer, and the last picture is still the right size.
    skip_compose: bool,
}

/// What the loop knows about the program ring on one frame; see [`ring_frame`].
#[derive(Clone, Copy, Debug, Default)]
struct RingInputs {
    /// This frame is one of the ring's due frames (`max_fps` on the render clock).
    due: bool,
    /// The ring exists and the adapter can host one (a requested target that has been applied).
    live: bool,
    /// The shell asked for the target (the `program ring request` entry of [`MAIN_REASONS`]).
    requested: bool,
    /// [`ring_is_the_only_main_reason`]: no output, Link, camera, studio mode, transition, encoder,
    /// extra output or CPU preview needs the picture itself.
    ring_is_the_only_reason: bool,
    /// `program_last` holds a picture at the compositor's current size, so it can be reused.
    can_reuse_last: bool,
}

/// One frame's program-ring accounting. The gate and the counters both come from here, so a change
/// to the rule cannot leave `compose skips` counting something the compositor did not skip.
fn ring_frame(i: RingInputs) -> RingFrame {
    RingFrame {
        published: i.due && i.live,
        gated: i.requested && !i.due,
        skip_compose: !i.due && i.live && i.ring_is_the_only_reason && i.can_reuse_last,
    }
}

/// The consumers that could keep the main canvas composing this frame, in [`MAIN_REASONS`] order.
///
/// The two output flags are named for the canvas they actually read, not for whether a session is
/// running: a vertical primary is a live output with `*_on_main == false`, and that is what makes a
/// vertical-only session leave the main canvas alone.
#[derive(Clone, Copy, Debug, Default)]
struct MainDemand {
    preview: bool,
    ring: bool,
    recording_on_main: bool,
    streaming_on_main: bool,
    replay: bool,
    vcam: bool,
    studio: bool,
    link: bool,
    transition: bool,
    encoding: bool,
    landscape_extra: bool,
}

/// [`MainDemand`] laid out as `MAIN_REASONS` (`main_reasons[i]` is on only when `MAIN_REASONS[i]`
/// needs the main canvas). Kept as one function so the perf log, the compose gate and the VRAM
/// release cannot disagree about what a vertical-only session needs.
fn main_reasons(d: MainDemand) -> [bool; MAIN_REASONS.len()] {
    [
        d.preview,
        d.ring,
        d.recording_on_main || d.streaming_on_main,
        d.replay,
        d.vcam,
        d.studio,
        d.link,
        d.transition,
        d.encoding,
        d.landscape_extra,
    ]
}

/// Sums the GPU time of Ferrous's own timed work between two status updates (see
/// [`EngineStatus::gpu_busy_ms_per_s`]).
#[derive(Default)]
struct GpuBusy {
    ms: f32,
    /// A timing has been read since collection was switched on. Until then "0 ms" would claim a
    /// measurement that never happened; after it, a second with no work really is 0.
    seen: bool,
}

impl GpuBusy {
    /// `total` is the whole compose submission; `passes` stand in for it on a device that can only
    /// time passes (the same rule as the perf log's `gpu busy`).
    fn frame(&mut self, ui_seen: bool, ui_ms: f32, total: Option<f32>, passes: [Option<f32>; 4]) {
        let compose = total.or_else(|| {
            passes
                .iter()
                .any(Option::is_some)
                .then(|| passes.into_iter().flatten().sum())
        });
        self.seen |= ui_seen || compose.is_some();
        self.ms += ui_ms + compose.unwrap_or(0.0);
    }

    /// The figure for the `secs` since the last call, and starts the next interval.
    fn take(&mut self, collecting: bool, secs: f32) -> Option<f32> {
        let ms = std::mem::take(&mut self.ms);
        if !collecting {
            self.seen = false;
            return None;
        }
        (self.seen && secs > 0.0).then_some(ms / secs)
    }
}

/// Why an output with an NVIDIA encoder is not encoded inside Ferrous, for the log: `None` when the
/// settings allow it (or the encoder is not NVIDIA's, where FFmpeg encoding is simply the design).
/// Mirrors the checks at the top of [`zero_copy_config`], which declines silently.
fn zero_copy_blocker(cfg: &OutputConfig) -> Option<&'static str> {
    if !matches!(
        cfg.encoder.encoder.as_str(),
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc"
    ) {
        return None;
    }
    if !cfg.video.zero_copy_encoding {
        Some("\"Encode on the GPU without copying frames\" is off in Settings, Video")
    } else if cfg.video.renderer == ferrous_core::RendererMode::Cpu {
        Some("the compositor is set to CPU only")
    } else if !cfg.encoder.custom_args.trim().is_empty() {
        Some("custom FFmpeg encoder options are set")
    } else if ferrous_encode::preset_number(&cfg.encoder.encoder, &cfg.encoder.preset).is_none() {
        Some("the encoder preset is not one NVENC has")
    } else {
        None
    }
}

/// Whether GPU pass timestamps start collected: `FERROUS_GPU_STATS` or `FERROUS_PERF_LOG` is set to
/// something other than empty/`0` (a stats consumer). Cached once in [`Engine::start`] and in the
/// compositor's own construction; nothing looks the environment up per frame.
fn gpu_timestamps_from_env() -> bool {
    let on = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0");
    on("FERROUS_GPU_STATS") || on("FERROUS_PERF_LOG")
}

/// Whether GPU pass timings should run: while a Stats/Performance dock is open (`dock`), or always
/// when the environment asked for the numbers (`forced`, see [`gpu_timestamps_from_env`]) regardless
/// of the docks. Timestamps cost a resolve, a copy and a map per composition, so a streamer with no
/// stats dock open pays none of it; the bench and the perf log, which exist to print the numbers,
/// keep them on.
fn timings_wanted(dock: bool, forced: bool) -> bool {
    dock || forced
}

/// What a video-settings change needs (R7 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoChange {
    /// No video field changed: no restart.
    Same,
    /// New textures or loop parameters on the **same** device. R7 reused the device and still
    /// re-spawned the render thread; the R7 follow-up applies the diff in the running loop instead
    /// (`VideoActions`), unless `FERROUS_NO_LOOP_RESTART=0` asks for the old restart.
    Reconfigure,
    /// A different device is wanted: create one.
    Rebuild,
}

/// The field triage: which video settings need a new GPU device.
///
/// * `Rebuild` — `renderer` (GPU↔CPU backend) and `gpu_preview` (the compositor's own device vs the
///   window's; the field is documented "takes effect on restart", and reusing the old device would
///   silently keep the old owner).
/// * `Reconfigure` — `base_width`/`base_height`, `vertical`, `fps`, `output_width`/`output_height`,
///   `zero_copy_encoding`, `gpu_priority`, `gpu_link_frames` and `conversion`: they reallocate
///   textures, re-parameterise the loop or set a flag, and the device is reused.
/// * `Same` — nothing changed.
///
/// Filters, scenes, layers and sources are **not** here at all: they go through `set_scenes`, which
/// never restarts the render thread (a filter edit cannot rebuild the device).
fn video_change_path(
    old: &ferrous_core::VideoSettings,
    new: &ferrous_core::VideoSettings,
) -> VideoChange {
    if old == new {
        return VideoChange::Same;
    }
    if old.renderer != new.renderer || old.gpu_preview != new.gpu_preview {
        return VideoChange::Rebuild;
    }
    VideoChange::Reconfigure
}

/// What `apply_settings` does with a video change (R7 follow-up).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoApply {
    /// The render loop keeps running and is never told: no video field moved.
    Nothing,
    /// The running loop gets the new snapshot through `Shared::video`; nothing is torn down.
    InPlace,
    /// The render thread is stopped and re-spawned (audio devices, or a device-level change).
    Restart,
}

/// The restart decision for one apply. Pure, so the field table stays pinned by tests.
///
/// `in_place` is [`in_place_video_changes`]: the R7 follow-up path, on unless
/// `FERROUS_NO_LOOP_RESTART=0`. An audio-device change always restarts (the loop owns the mixer it
/// was handed, and the new audio engine must reach `SourceEnv`), and a `Rebuild` always does.
fn video_apply(change: VideoChange, audio_changed: bool, in_place: bool) -> VideoApply {
    match change {
        VideoChange::Same if audio_changed => VideoApply::Restart,
        VideoChange::Same => VideoApply::Nothing,
        VideoChange::Reconfigure if audio_changed || !in_place => VideoApply::Restart,
        VideoChange::Reconfigure => VideoApply::InPlace,
        VideoChange::Rebuild => VideoApply::Restart,
    }
}

/// Whether an fps/canvas/vertical change is applied in the running render loop instead of
/// re-spawning it (R7 follow-up). **On by default.**
///
/// `FERROUS_NO_LOOP_RESTART=0` restores the pre-follow-up behaviour (stop + re-spawn on every
/// `Reconfigure` change, reusing the device), which is the A/B arm of the hitch measurement: run
/// the same change twice and compare the `frame` interval/work gap (see the audit's R7 section).
/// Read once; `apply_settings` is not the hot path, but the switch must not be looked up twice.
fn in_place_video_changes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !std::env::var_os("FERROUS_NO_LOOP_RESTART").is_some_and(|v| !v.is_empty() && v == "0")
    })
}

/// Exactly what an in-place video change has to do at the next frame boundary (R7 follow-up).
///
/// Every field is derived from the two settings and nothing else, so the diff is testable without a
/// device. `output_width`/`output_height`, `conversion` and `zero_copy_encoding` are deliberately
/// absent: they are not loop state. Each started output carries the encoder size it was opened
/// with (`Output::frame_size`), the NV12 plan reads that per frame, and a live output is never
/// resized under itself — the next start reads the new settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct VideoActions {
    /// `fps`: the loop `period`, the preview divisor and `SourceEnv.fps`.
    fps: bool,
    /// `base_width`/`base_height`: the program canvas, in place.
    canvas: bool,
    /// `vertical`: rebuild the vertical renderer (or turn it on/off).
    vertical: bool,
    /// `gpu_priority` turned **on**; there is no call that lowers it again.
    gpu_priority: bool,
    /// `gpu_link_frames`: re-evaluate whether Link pictures stay on the GPU.
    link_frames: bool,
}

impl VideoActions {
    fn any(self) -> bool {
        self.fps || self.canvas || self.vertical || self.gpu_priority || self.link_frames
    }
}

/// The vertical canvas as the loop holds it: the configured pair with both axes rounded down to
/// even (a BGRA row and 4:2:0 divide evenly), or `None` when it is off.
fn vertical_size(vertical: Option<(u32, u32)>) -> Option<(u32, u32)> {
    vertical.map(|(w, h)| (w & !1, h & !1))
}

/// The diff between two video snapshots (R7 follow-up). Pure.
fn video_actions(
    old: &ferrous_core::VideoSettings,
    new: &ferrous_core::VideoSettings,
) -> VideoActions {
    VideoActions {
        fps: old.fps != new.fps,
        canvas: (old.base_width, old.base_height) != (new.base_width, new.base_height),
        vertical: vertical_size(old.vertical) != vertical_size(new.vertical),
        gpu_priority: !old.gpu_priority && new.gpu_priority,
        link_frames: old.gpu_link_frames != new.gpu_link_frames,
    }
}

/// Reads the render loop's video snapshot and its generation.
///
/// The generation is bumped **while the slot is locked** (`publish_video`), so taking the lock and
/// then reading it makes the pair consistent: a reader can never see generation `g` beside a picture
/// older than `g` (it can apply the same picture twice — an empty diff — and never miss one).
/// Copying one `Arc` per frame is the pattern `Shared::scenes` already uses.
fn read_video(
    slot: &Mutex<Arc<ferrous_core::VideoSettings>>,
    generation: &AtomicU64,
) -> (Arc<ferrous_core::VideoSettings>, u64) {
    let video = slot.lock().clone();
    let generation = generation.load(Ordering::Acquire);
    (video, generation)
}

/// Replaces the snapshot a running render loop reads (R7 follow-up). The pointer and the generation
/// move under the same lock, so [`read_video`] can never split them.
fn publish_video(
    slot: &Mutex<Arc<ferrous_core::VideoSettings>>,
    generation: &AtomicU64,
    video: ferrous_core::VideoSettings,
) {
    let mut slot = slot.lock();
    *slot = Arc::new(video);
    generation.fetch_add(1, Ordering::Release);
}

/// The outcome of one frame-boundary check of the video snapshot.
#[derive(Debug)]
enum VideoStep {
    /// The applied snapshot is still the published one.
    Idle,
    /// The diff was applied and committed.
    Applied(VideoActions),
    /// The compositor refused (a ring or an in-process encoder owns the canvas): **nothing** was
    /// applied, `applied` still holds the old snapshot, and the same generation is retried next
    /// frame. This is the "a live output defers" path.
    Deferred(String),
}

/// Applies the diff between `applied` and `wanted` exactly once, committing `wanted` only when the
/// whole diff succeeded (R7 follow-up).
///
/// `apply` is the loop's one-step applier; it is called with `(old, new)` and must be safe to call
/// again with the same arguments after a `Deferred` (every step diffs against the old snapshot, so
/// a retry repeats nothing that was already done — nothing *was* done).
fn step_video(
    applied: &mut Arc<ferrous_core::VideoSettings>,
    applied_generation: &mut u64,
    wanted: (Arc<ferrous_core::VideoSettings>, u64),
    apply: impl FnOnce(
        &ferrous_core::VideoSettings,
        &ferrous_core::VideoSettings,
    ) -> anyhow::Result<VideoActions>,
) -> VideoStep {
    if wanted.1 == *applied_generation {
        return VideoStep::Idle;
    }
    match apply(applied, &wanted.0) {
        Ok(actions) => {
            *applied = wanted.0;
            *applied_generation = wanted.1;
            VideoStep::Applied(actions)
        }
        Err(e) => VideoStep::Deferred(format!("{e:#}")),
    }
}

/// The vertical renderer for a configured size (`None` = the canvas is off), built the way the loop
/// builds it at start and after a loss. Both axes are rounded down to even.
///
/// It is built **on the program renderer's device** (R7 follow-up: one device for both canvases).
/// `Renderer::new_sharing` keeps the program's `wgpu::Device`, queue and adapter and creates only the
/// vertical canvas's own pipelines, targets and rings; `Renderer::new` would create a second D3D12
/// device, which is what made a Landscape↔Both↔Vertical toggle cost seconds of GPU time. The CPU
/// backend has no device to lend, so there the vertical canvas keeps its own CPU compositor.
fn vertical_renderer(
    program: &Renderer,
    vertical: Option<(u32, u32)>,
    prefer_gpu: bool,
) -> Option<((u32, u32), Renderer)> {
    vertical_size(vertical).map(|(w, h)| {
        let renderer = program.new_sharing(w, h).unwrap_or_else(|| {
            log::warn!("vertical canvas: no device to share; building its own");
            Renderer::new(w, h, prefer_gpu).0
        });
        ((w, h), renderer)
    })
}

/// The render-loop state one in-place video change updates (R7 follow-up).
///
/// Every field is borrowed from `render_loop`, so [`Self::apply`] is a single call at the frame
/// boundary and the loop keeps its own locals. The cheap per-frame parameters (`fps`, `period`,
/// `env.fps`) are updated here because they are one-line diffs; the cached pictures that belong to
/// a replaced canvas are cleared by the caller, which is the only place that owns them.
struct VideoTarget<'a> {
    shared: &'a Shared,
    compositor: &'a mut Renderer,
    vertical: &'a mut Option<((u32, u32), Renderer)>,
    prefer_gpu: bool,
    gpu_capture: bool,
    gpu_link: &'a mut bool,
    env: &'a mut SourceEnv,
}

impl VideoTarget<'_> {
    /// Applies one diff. Either every step lands or nothing does: a refused resize returns `Err`
    /// before any other step, so the loop keeps its old snapshot and retries the whole change.
    fn apply(
        &mut self,
        old: &ferrous_core::VideoSettings,
        new: &ferrous_core::VideoSettings,
    ) -> anyhow::Result<VideoActions> {
        let actions = video_actions(old, new);
        // An in-process encoder on the vertical canvas owns surfaces at its size, exactly like the
        // program's (`reconfigure` refuses there itself). Rebuilding the renderer under it would
        // drop the session mid-stream, so this defers like a program resize does.
        if actions.vertical
            && self
                .vertical
                .as_ref()
                .is_some_and(|(_, vr)| vr.gpu_encoder_count() > 0)
        {
            anyhow::bail!("an in-process encoder is attached to the vertical canvas");
        }
        if actions.canvas {
            // An output whose FFmpeg input is the canvas size (`needs_base_frames`: FFmpeg
            // conversion, or custom encoder arguments) reads BGRA at `video.base_*`. A new base
            // desyncs that pipe: the writer drops every frame whose size is not the base it opened
            // FFmpeg with, so the recording silently stops writing while `is_recording()` still
            // says true (found by CI on a 2-core runner, where `resolved_conversion` picks FFmpeg).
            // Defer instead, exactly like a ring or an in-process encoder on the old surface. On
            // the Ferrous conversion path no output needs the old base, so the resize still applies
            // in place.
            let needs_base = {
                let outputs = self.shared.outputs.lock();
                program_outputs(&outputs)
                    .iter()
                    .any(|out| out.needs_base_frames())
            };
            anyhow::ensure!(
                !needs_base,
                "an output reads the canvas at its current size (FFmpeg conversion)"
            );
            // Fails (and changes nothing) when a ring or an encoder is attached: the caller defers.
            self.compositor
                .set_base_size(new.base_width, new.base_height)?;
            // An auto-sized browser resolves its shown scale against the program canvas.
            self.env.canvas = (new.base_width, new.base_height);
        }
        if actions.vertical {
            // The same pin on the vertical canvas: an output that pipes the vertical canvas to
            // FFmpeg at its own size cannot take a new one under it.
            let needs_base = {
                let outputs = self.shared.outputs.lock();
                vertical_outputs(&outputs)
                    .iter()
                    .any(|out| out.needs_base_frames())
            };
            anyhow::ensure!(
                !needs_base,
                "a vertical output reads the vertical canvas at its current size (FFmpeg conversion)"
            );
            // The engine's publication holds a lease on the old ring; end it before the renderer it
            // was made on goes, so the ring is retired rather than kept pinned by a dead picture.
            self.shared.shared_preview.lock()[CanvasTarget::Vertical.index()] = None;
            *self.vertical = vertical_renderer(self.compositor, new.vertical, self.prefer_gpu);
            self.env.vertical_canvas = self.vertical.as_ref().map(|(size, _)| *size);
            log::info!(
                "vertical renderer rebuilt in place: {:?}",
                self.vertical.as_ref().map(|(size, _)| *size)
            );
        }
        if actions.fps {
            let fps = new.fps.clamp(1, 240);
            self.env.fps = fps;
            log::info!("render loop clock now {fps} fps (no thread restart)");
        }
        if actions.gpu_priority {
            log::info!("GPU scheduling priority raised in place");
            raise_gpu_priority();
        }
        if actions.link_frames {
            // The same rule `probe_compositor` applies at start, re-evaluated once.
            *self.gpu_link = new.gpu_link_frames && self.gpu_capture;
            ferrous_link::set_gpu_frames(if *self.gpu_link {
                self.compositor.adapter_luid()
            } else {
                None
            });
            log::info!("Link frames on the GPU: {}", *self.gpu_link);
        }
        Ok(actions)
    }
}

/// A consumer's request for readable pixels is honoured for this long before the engine re-asserts
/// the Link GPU preference (AUDIT-LINK-FULL C8/L9): the same 2 s as the media source's `CPU_GRACE`,
/// and short enough that a Link that is only drawn on the GPU gets its path back quickly.
const LINK_GPU_REQUEST_GRACE: Duration = ferrous_link::PIXELS_REQUEST_GRACE;

/// Watches the process-wide Link GPU preference for clears that came from a consumer's poll.
///
/// [`ferrous_link::LinkReceiver::latest_frame`] cannot convert a shared GPU picture, so taking one
/// clears the preference (`ferrous_link::set_gpu_frames(None)`) and shows nothing for that tick. That
/// is a request for pixels, not the setting being switched off: the engine's own intent is still on,
/// so only a poll can have cleared it. Leaving it cleared would downgrade every hardware Link in the
/// process for the rest of the session (the audit's poison pill), so the engine re-asserts the
/// compositor's adapter once the request is [`LINK_GPU_REQUEST_GRACE`] old: a consumer that still
/// wants pixels asks again on the next GPU picture, and one that stopped asking gets the path back.
#[derive(Default)]
struct LinkGpuWatch {
    /// When the preference was seen cleared while the engine still wants it.
    cleared_at: Option<Instant>,
    /// Clears seen (one per request, not one per tick).
    requests: u64,
    /// Times the engine re-asserted its own choice afterwards.
    rearms: u64,
}

impl LinkGpuWatch {
    /// One supervise tick. `wanted` is the engine's own intent (the setting is on and the compositor
    /// can take shared pictures), `live` what the Link decoders see, `luid` the compositor's adapter.
    /// Returns the adapter to re-assert, at most once per request.
    fn step(
        &mut self,
        wanted: bool,
        live: Option<i64>,
        luid: Option<i64>,
        now: Instant,
    ) -> Option<i64> {
        let Some(luid) = luid.filter(|_| wanted) else {
            self.cleared_at = None;
            return None;
        };
        if live.is_some() {
            self.cleared_at = None;
            return None;
        }
        match self.cleared_at {
            None => {
                self.cleared_at = Some(now);
                self.requests += 1;
                log::info!(
                    "a Link consumer asked for readable pixels; keeping Link pictures in memory for \
                     {} s before trying the GPU path again",
                    LINK_GPU_REQUEST_GRACE.as_secs()
                );
                None
            }
            Some(since) if now.duration_since(since) < LINK_GPU_REQUEST_GRACE => None,
            Some(_) => {
                self.cleared_at = None;
                self.rearms += 1;
                Some(luid)
            }
        }
    }
}

/// How bad a decoder's GPU path state is, worst highest: what the aggregate shows.
fn gpu_state_rank(state: &str) -> u8 {
    match state {
        "gave-up" => 5,
        "cooling" => 4,
        "adapter-wait" => 3,
        "on" => 2,
        "off" => 1,
        _ => 0,
    }
}

/// The engine's [`LinkGpuState`]: the setting and the compositor, plus the decoders' published states.
/// The worst decoder state wins, so one path that gave up is never hidden by another that works.
fn link_gpu_state(
    wanted: bool,
    luid: Option<i64>,
    watch: &LinkGpuWatch,
    paths: &[ferrous_link::gpu_path::GpuPathStatus],
) -> LinkGpuState {
    let mut st = LinkGpuState {
        enabled: wanted,
        adapter_luid: luid,
        receivers: paths.len() as u32,
        cpu_requests: watch.requests,
        rearms: watch.rearms,
        ..Default::default()
    };
    // Only a decoder that is worse than "on" outranks the engine's own view: a path that gave up,
    // one cooling after a failure, or one waiting for a keyframe to follow the compositor.
    let mut worst = paths
        .iter()
        .max_by_key(|p| gpu_state_rank(p.state))
        .filter(|p| gpu_state_rank(p.state) > 2);
    for p in paths {
        st.failures += p.failures;
        st.slot_busy += p.slot_busy;
        st.on_gpu += p.on_gpu;
        st.in_memory += p.in_memory;
        st.direct += p.direct;
        st.copies += p.copies;
        st.rebuilds += p.rebuilds;
        st.consecutive_failures = st.consecutive_failures.max(p.consecutive_failures);
        st.retry_in_ms = st.retry_in_ms.max(p.retry_in_ms);
    }
    if let Some(worst) = worst.take() {
        st.state = worst.state;
        st.last_error = worst.last_error.clone();
        return st;
    }
    st.state = if !wanted {
        "off"
    } else if watch.cleared_at.is_some() {
        "cpu-requested"
    } else if st.receivers == 0 {
        // Wanted but no hardware Link is decoding: nothing is on the GPU to describe.
        "off"
    } else {
        "on"
    };
    st
}

fn render_loop(
    shared: Arc<Shared>,
    audio: Arc<AudioEngine>,
    ffmpeg_path: PathBuf,
    handoff: Option<ferrous_render::DeviceHandoff>,
) {
    // R7 follow-up: the loop owns the *applied* video snapshot, not the settings. `spawn_render`
    // seeds `Shared::video`, and `apply_settings` publishes into it; the generation is compared once
    // a frame below, and a change is diffed in place instead of re-spawning this thread.
    let (mut video, mut video_generation) = read_video(&shared.video, &shared.video_generation);
    let mut fps = video.fps.clamp(1, 240);
    let mut period = Duration::from_secs_f64(1.0 / fps as f64);
    let (mut compositor, gpu_error) = Renderer::new_with_handoff(
        handoff,
        video.base_width,
        video.base_height,
        video.renderer != ferrous_core::RendererMode::Cpu,
    );
    log::info!(
        "render thread on device serial {} ({})",
        compositor.device_serial(),
        compositor.describe()
    );
    if let Some(e) = gpu_error {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "GPU compositor unavailable, using CPU: {e}"
        )));
    }
    let CompositorProbe {
        mut gpu_capture,
        mut gpu_link,
        mut on_gpu,
    } = probe_compositor(&shared, &video, &mut compositor);
    // GPU path: have it convert to NV12 for encoders (when one will use it)
    // and read results back a frame late instead of waiting on the GPU.
    if video.gpu_priority {
        raise_gpu_priority();
    }
    // Read GPU results a frame late instead of waiting for them (always: waiting only adds stalls).
    let mut pipelined_readback = on_gpu;
    let prefer_gpu = video.renderer != ferrous_core::RendererMode::Cpu;
    let mut vertical = vertical_renderer(&compositor, video.vertical, prefer_gpu);
    // M2: the loss record of every compositor device (program and vertical), read once per frame (one
    // atomic load each), the debug hook that destroys the program device on a chosen frame (debug
    // builds only; see `ForceLoss`) and the rule for when to stop rebuilding on the GPU.
    let mut loss_guard =
        ferrous_render::LossGuard::new(None, ferrous_render::ForceLoss::from_env());
    loss_guard.set_health(device_healths(&compositor, &vertical));
    let mut rebuild_policy = ferrous_render::RebuildPolicy::from_env();
    let mut gpu_epoch = 1u64;
    shared.status.lock().gpu_epoch = gpu_epoch;
    let mut cache: HashMap<u64, CachedSource> = HashMap::new();
    let mut env = SourceEnv {
        fps,
        ffmpeg: ffmpeg_path.clone(),
        mixer: audio.mixer.clone(),
        events: shared.events.clone(),
        retry: shared.source_retry.clone(),
        link_receivers: shared.link_receivers.clone(),
        canvas: (video.base_width, video.base_height),
        vertical_canvas: vertical.as_ref().map(|(size, _)| *size),
    };
    let mut next = Instant::now();
    let mut serial = 0u64;
    // Previews go out every `divisor`-th rendered frame. Counting frames
    // (not timing them) keeps the gaps even: a ">= 33 ms" timer against a
    // 33.3 ms frame period skipped whole frames whenever one came in early.
    let mut frame_no: u64 = 0;
    // The transition clock: `frame_no` jumps by every missed deadline (the output timeline), this
    // one by a little at a time (see where frames are found missing).
    let mut render_frame: u64 = 0;
    let mut last_supervise = Instant::now();
    // C8/L9: consumers that poll Link pictures as pixels, and the re-asserts that follow.
    let mut link_gpu_watch = LinkGpuWatch::default();
    let mut starved = StarvedWatch::default();
    let mut fps_window = (Instant::now(), 0u32);
    let mut gpu_busy = GpuBusy::default();
    let mut lagged = 0u64;
    let mut render_ms_avg = 0f32;
    let mut max_frame_ms = 0f32;
    let mut stalls_seen = 0u64;
    // `FERROUS_PERF_LOG=1` writes a timing summary to the log every few seconds (see `PerfLog`).
    let mut perf_log = std::env::var_os("FERROUS_PERF_LOG")
        .filter(|v| !v.is_empty() && v != "0")
        .map(|_| PerfLog::new());
    // Pipeline counters for the status (benches) and the perf log. Cumulative, so a consumer can
    // subtract two snapshots; gauges (sessions/VRAM) are always the latest frame's.
    let mut pipe_total = PipelineCounters::default();
    let mut pipe_frames = 0u64;
    // The program index and the collection it was taken from (a pointer
    // copy), so a transition can start from the scene as it was.
    let mut last_program: Option<(usize, Arc<SceneCollection>)> = None;
    // The drag-override generation the last composition saw (see `Shared::transform_overrides`).
    let mut last_override_generation = 0u64;
    let mut transition: Option<ActiveTransition> = None;
    let mut last_synced: Option<Arc<SceneCollection>> = None;
    // Which canvases the last frame drew; decides which of the program scene's items need to run.
    let mut canvas_use = CanvasUse::BOTH;
    let mut canvas_seen = CanvasSeen::new(Instant::now());
    let mut last_sync = Instant::now();
    // One warning per truncated nested path (the render loop clears the set when the collection
    // changes): a fixed collection must not repeat it every frame.
    let mut nest_warnings = NestWarnings::with_events(shared.events.clone());
    // A connected Link holds its last picture on unchanged frames. Refresh it about once a second
    // (as a keyframe) while it is still, so a receiver that joins starts promptly and the receiver's
    // stall watchdog never fires; that costs one encode a second, not 60.
    let mut last_link_refresh = Instant::now();
    let mut link_clients_last = false;
    // P0-6: the wanted compose size and the frame it was first wanted on (a short grace period
    // keeps a preview toggling between base and output width from rebuilding the compositor).
    let mut pending_compose: Option<((u32, u32), u64)> = None;
    // Escape hatch / A-B switch: keep composing at the logical base (the pre-P0-6 path). Read once;
    // the hot path must not look up environment variables.
    let force_compose_base =
        std::env::var_os("FERROUS_COMPOSE_BASE").is_some_and(|v| !v.is_empty() && v != "0");
    // Lever A A/B switch: `FERROUS_STATIC_SKIP=0` keeps composing a still scene every frame, so the
    // gate's saving can be measured against the old behaviour without rebuilding. Read once.
    let static_skip_enabled =
        !std::env::var_os("FERROUS_STATIC_SKIP").is_some_and(|v| !v.is_empty() && v == "0");
    // `FERROUS_NV12_FUSE=0` keeps the pre-P1-1 output scale: a scaled output reads BGRA back and
    // converts on the CPU (A/B evidence for the benchmark; read once, like the switch above).
    let nv12_fuse =
        !std::env::var_os("FERROUS_NV12_FUSE").is_some_and(|v| !v.is_empty() && v == "0");
    // Whether the program canvas was served from the memo last frame (a still picture).
    let mut program_static_last = false;
    // An edit, a drag step or a source appearing that no composed frame has shown yet. It outlives the
    // frame it happened on: a preview slower than the canvas does not compose on every frame, and a
    // still scene has no later change to catch up with.
    let mut picture_dirty = true;
    let (mut last_multiview, mut multiview_next) = (Instant::now(), 0usize);
    // Multiview tier (b): what the sheet ring was made for (sheet size + consumers), the per-tile
    // source/serial the engine last drew, and the numbers the status reports.
    let mut applied_sheet: Option<((u32, u32), u32)> = None;
    let mut tile_serials: HashMap<u32, (MultiviewTileSource, u64)> = HashMap::new();
    let mut sheet_composes = 0u64;
    let mut sheet_last_serial: Option<u64> = None;
    let mut last_source_view = Instant::now();
    // Buffers the previews were last made from: an unchanged canvas (a
    // memoised static scene) needs no new preview and no texture upload.
    let mut preview_src: Option<Arc<Vec<u8>>> = None;
    let mut vpreview_src: Option<Arc<Vec<u8>>> = None;
    let mut studio_src: Option<Arc<Vec<u8>>> = None;
    // FILTERS-AB: the request the preview target is showing and when it last changed (the 100 ms
    // coalescer above), and the status of the last picture it composed.
    let mut filter_ab_shown: Option<FilterPreview> = None;
    let mut filter_ab_shown_at = Instant::now() - FILTER_AB_COALESCE;
    // The last composed picture with CPU pixels: the virtual camera re-publishes it on frames where
    // no BGRA read-back was made (it takes whole frames at 30 fps, not every composed frame).
    let mut vcam_last: Option<VideoFrame> = None;
    // Since when the vertical canvas could be composed smaller.
    let mut v_shrink: Option<u64> = None;
    // The last vertical picture: when the shared vertical ring is the only consumer, the canvas
    // composes on the ring's due frames (the dock draws at 30 fps), and the frames in between reuse
    // this picture for the source-lifecycle accounting.
    let mut vertical_last: Option<VideoFrame> = None;
    // The last plain program picture, for the same rule on the program ring (R1): when the ring is
    // the only consumer and its rate gate is not due, that frame reuses this picture instead of
    // composing one nobody reads. Cleared while a transition runs.
    let mut program_last: Option<VideoFrame> = None;
    let vcam_interval = Duration::from_millis(1000 / ferrous_vcam::FPS as u64 - 2);
    // Whether the last program picture was read back as BGRA: with pipelined read-back that is
    // this frame's picture, so the virtual camera's deadline can avoid asking for one already
    // on its way.
    let mut last_program_bgra = false;
    let mut last_start: Option<Instant> = None;
    let previews = PreviewWorker::start(shared.clone());
    let (mut keep_awake, mut awake_check) = (KeepAwake(false), Instant::now());
    // `FERROUS_SHARED_CANVAS=1` turns the shareable preview on at startup (the FFI can do the same
    // and can turn it off again). The ring is created on the first loop iteration.
    if std::env::var_os("FERROUS_SHARED_CANVAS")
        .filter(|v| !v.is_empty() && v != "0")
        .is_some()
    {
        shared.shared_preview_cfg.lock()[CanvasTarget::Program.index()] =
            Some(SharedPreviewConfig {
                width: 0,
                height: 0,
                format: SharedPreviewFormat::Bgra8,
                max_fps: 0,
                consumers: 1,
            });
    }
    // Per-target ring settings applied to the compositor (program and preview on the main
    // renderer, vertical on the vertical one).
    let mut applied_shared: [Option<SharedPreviewConfig>; CanvasTarget::SLOTS] =
        [None; CanvasTarget::SLOTS];
    // The last picture the FFmpeg-process outputs were given and when: a device rebuild repeats it for the
    // frames nobody could produce (M2 stage 3). Clones share the pixels; nothing is copied.
    let mut last_cpu_frame: Option<VideoFrame> = None;
    let mut last_vcpu_frame: Option<VideoFrame> = None;
    let mut last_push = Instant::now();
    // The applied video generation whose deferral was already logged (R7 follow-up): a live output
    // keeps the canvas pinned, and the retry must not print a line every frame.
    let mut video_deferral_logged: Option<u64> = None;
    let (mut wipes, mut wipes_size) = (WipeMaps::default(), (0, 0));

    while !shared.stop.load(Ordering::Relaxed) {
        // A lost GPU device: no GPU work of any kind on it from here on (no record, submit, map, unmap,
        // poll or wait; the first call on a dead device is what used to panic). The loss is published
        // first, then, between two frames, both compositors are rebuilt (M2 stage 2).
        if loss_guard.is_held() {
            if let Some(report) = loss_guard.take_report() {
                publish_device_loss(&shared, report);
            }
            let started = Instant::now();
            let plan = rebuild_policy.on_loss(started);
            let prefer_gpu = plan == ferrous_render::RebuildPlan::Gpu
                && video.renderer != ferrous_core::RendererMode::Cpu;
            let gpu_error =
                rebuild_compositors(&shared, &mut compositor, &mut vertical, prefer_gpu);
            // The capability answers can change with a new adapter, so ask again (the same helper the
            // start used).
            let probe = probe_compositor(&shared, &video, &mut compositor);
            (gpu_capture, gpu_link, on_gpu) = (probe.gpu_capture, probe.gpu_link, probe.on_gpu);
            pipelined_readback = on_gpu;
            loss_guard.set_health(device_healths(&compositor, &vertical));
            // The shared-preview rings went to the retired list with the old compositor; the next
            // frame creates new ones (new generations) if they are still wanted.
            applied_shared = [None; CanvasTarget::SLOTS];
            // The multiview sheet ring went with it too: the next frame makes a new one.
            applied_sheet = None;
            compositor.force_next_draw();
            if let Some((_, vr)) = vertical.as_mut() {
                vr.force_next_draw();
            }
            gpu_epoch += 1;
            // The epoch is visible before any output is touched: a start that attached under the old one
            // sees the change and fails itself (`start_zero_copy`).
            shared.status.lock().gpu_epoch = gpu_epoch;
            // Outputs (M2 stage 3). In-process encoder sessions died with the old device: fail those
            // outputs into M3's restart (a new segment, a new session on this compositor, an IDR at its
            // first packet). FFmpeg-process outputs keep their process and are given the last picture
            // for the frames nobody could produce.
            let restarted = fail_encoded_outputs(&shared);
            let gap = last_push.elapsed();
            let repeated = frames_to_repeat(gap, fps);
            repeat_last_frames(
                &shared,
                last_cpu_frame.as_ref(),
                last_vcpu_frame.as_ref(),
                repeated,
            );
            // Ferrous Link senders that encode in process: re-attach them (their keyframe follows).
            let gpu_links = shared
                .links
                .lock()
                .iter()
                .any(|l| l._encoder_lease.is_some());
            if gpu_links {
                spawn_link_restart(&shared, &audio, &video, &ffmpeg_path);
            }
            // The supervisor looks at the failed outputs on its next pass rather than half a second later.
            last_supervise = Instant::now() - Duration::from_millis(500);
            publish_gpu_recovered(
                &shared,
                gpu_epoch,
                started.elapsed(),
                !compositor.is_gpu(),
                gpu_error,
                RebuildOutputs {
                    gap,
                    restarted,
                    repeated,
                },
            );
            continue;
        }
        // R7 follow-up: `apply_settings` replaced the video snapshot instead of re-spawning this
        // thread. This is the frame boundary: diff the published snapshot against the applied one
        // and apply it in place, once. A compositor that refuses a resize (a ring or an in-process
        // encoder owns surfaces at the old size) defers it: nothing is applied, the applied
        // snapshot stays, and the same generation is retried next frame.
        let wanted = read_video(&shared.video, &shared.video_generation);
        match step_video(&mut video, &mut video_generation, wanted, |old, new| {
            VideoTarget {
                shared: &shared,
                compositor: &mut compositor,
                vertical: &mut vertical,
                prefer_gpu,
                gpu_capture,
                gpu_link: &mut gpu_link,
                env: &mut env,
            }
            .apply(old, new)
        }) {
            VideoStep::Idle => {}
            VideoStep::Deferred(why) => {
                // Once per deferred generation (the applied generation does not move until the
                // whole diff lands), so a live output does not log this every frame.
                if video_deferral_logged != Some(video_generation) {
                    video_deferral_logged = Some(video_generation);
                    log::info!(
                        "video change deferred (it retries every frame): {why}; still running \
                         {}x{} @ {fps} fps",
                        video.base_width,
                        video.base_height
                    );
                }
            }
            VideoStep::Applied(actions) => {
                video_deferral_logged = None;
                if actions.fps {
                    fps = video.fps.clamp(1, 240);
                    period = Duration::from_secs_f64(1.0 / fps as f64);
                    // Start the new cadence now rather than after whatever was left of the old
                    // period's wait.
                    next = Instant::now();
                }
                if actions.canvas {
                    // A new canvas surface: the cached pictures, the P0-6 grace and the multiview
                    // sheet belong to the old one. No shared ring can be attached here (the resize
                    // would have deferred), so there is nothing else to reset.
                    pending_compose = None;
                    program_last = None;
                    preview_src = None;
                    studio_src = None;
                    last_cpu_frame = None;
                    applied_sheet = None;
                }
                if actions.vertical {
                    // The vertical renderer is new: its ring died with the old one, and its cached
                    // picture is the old size (the ring-only reuse does not size-check it).
                    applied_shared[CanvasTarget::Vertical.index()] = None;
                    vertical_last = None;
                    vpreview_src = None;
                    last_vcpu_frame = None;
                    loss_guard.set_health(device_healths(&compositor, &vertical));
                }
                if actions.any() {
                    log::info!(
                        "video settings applied in place (no thread restart): {}x{} @ {fps} fps, \
                         vertical {:?} {actions:?}",
                        video.base_width,
                        video.base_height,
                        video.vertical
                    );
                }
            }
        }
        // GPU pass timestamps are collected only while a stats consumer wants them (P1-4): a
        // Stats/Performance dock, or `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` at startup. The engine
        // flag is one atomic load per frame; the compositor is toggled only when it changes and
        // does no query resolve/copy/map at all while off.
        let want_gpu_timestamps = timings_wanted(
            shared.gpu_timestamps.load(Ordering::Relaxed),
            shared.gpu_timestamps_forced,
        );
        compositor.set_timestamp_collection(want_gpu_timestamps);
        if let Some((_, vr)) = vertical.as_mut() {
            vr.set_timestamp_collection(want_gpu_timestamps);
        }
        let now = Instant::now();
        if now.duration_since(awake_check) >= Duration::from_secs(1) {
            awake_check = now;
            let o = shared.outputs.lock();
            keep_awake.set(
                o.record.is_some()
                    || o.stream.is_some()
                    || o.stream_retry.is_some()
                    || !o.extras.is_empty(),
            );
        }
        if next > now {
            thread::sleep(next - now);
        } else if now - next > period * 2 {
            // Missed deadlines: skip ahead rather than burst, and count it. Advance the video clock
            // too: the NVENC frame number is what timestamps the output, so leaving it at one frame
            // per loop iteration makes video fall behind the real-time audio after any stall.
            let missed = ((now - next).as_secs_f64() / period.as_secs_f64()) as u64;
            lagged += missed;
            frame_no += missed;
            // A transition keeps to its length when frames are being dropped, as in OBS: one that
            // took longer would hold two scenes' work for longer, just when there is no time for
            // it. One long hitch still only skips a tenth of a second of it.
            render_frame += missed.min(u64::from(fps / 10));
            next = now;
        }
        next += period;
        let t0 = Instant::now();
        let interval_ms = last_start.map_or(0.0, |l: Instant| (t0 - l).as_secs_f32() * 1000.0);
        last_start = Some(t0);
        let mut laps = Laps::new();
        frame_no += 1;
        render_frame += 1;
        // A device loss may have killed the transition's scratch pictures and stinger source
        // between frames. Drop it before composing anything (the state readout keeps the abort).
        if shared.transition_abort.swap(false, Ordering::Relaxed) {
            transition = None;
        }
        // GPU encoders for outputs that just started (the compositor lives on this thread).
        let requests = std::mem::take(&mut *shared.encoder_requests.lock());
        for r in requests {
            if r.cancel.is_cancelled() {
                // The caller stopped during the start and is no longer waiting: answer it without
                // taking a session, so nothing is left encoding for an output that never ran.
                let _ = r.reply.send(Err("the start was cancelled".to_string()));
                continue;
            }
            let target = if r.vertical {
                vertical.as_mut().map(|(_, vr)| vr)
            } else {
                Some(&mut compositor)
            };
            let res = match target {
                Some(t) => {
                    // An in-process encoder owns surfaces at its `input` size (the group's BGRA
                    // slots and the canvas→slot copy are made when it attaches, and a resize is
                    // refused while it is attached). Put the canvas there first — R7's in-place
                    // `set_canvas_size`, which defers while a ring pins the old size — instead of
                    // forcing the full base: the encoder's `input` is the encoded size, so this is
                    // what makes the copy 1:1 and the slots that size (P0-6 for the encoder). The
                    // vertical canvas is its own size and is never shrunk.
                    let want = if r.vertical {
                        t.base_size()
                    } else {
                        r.config.input
                    };
                    let sized = if t.size() == want {
                        Ok(())
                    } else {
                        t.set_canvas_size(want.0, want.1)
                    };
                    match sized {
                        Ok(()) => t
                            .add_gpu_encoder(r.config, r.options)
                            .map_err(|e| format!("{e:#}")),
                        Err(e) => Err(format!(
                            "could not restore the canvas before encoding: {e:#}"
                        )),
                    }
                }
                None => Err("the vertical canvas is off".to_string()),
            };
            let _ = r.reply.send(res.map(|a| (a, gpu_epoch)));
        }
        let pcfg = *shared.preview_cfg.lock();
        let divisor = if pcfg.max_fps == 0 {
            1
        } else {
            u64::from(fps.div_ceil(pcfg.max_fps.max(1)))
        };
        let preview_due = pcfg.enabled && frame_no.is_multiple_of(divisor);
        let main_due = preview_due && pcfg.main;
        if !pcfg.enabled {
            // Re-enabling must publish at once, even for a static scene.
            preview_src = None;
            vpreview_src = None;
        }

        // A shared-preview request is applied after the compose size is chosen: the ring is
        // allocated at the canvas size, so the renderer must already be at its base for it.
        let requested_shared = *shared.shared_preview_cfg.lock();
        let preview_shared_wanted = requested_shared[CanvasTarget::Preview.index()].is_some()
            && shared.shared_preview_support.lock().supported;
        let shared_wanted = requested_shared[CanvasTarget::Program.index()].is_some()
            && shared.shared_preview_support.lock().supported;
        // Either main-renderer ring is allocated at the compositor canvas size, so any of them
        // keeps the base size (P0-6 must not shrink the canvas under a live generation). The
        // vertical ring is allocated on the vertical renderer, so it never pins the main canvas.
        // FILTERS-AB needs no term of its own here: the A/B pane can only show a picture by holding
        // the preview ring, which is `preview_shared_wanted` above. That is the clause the
        // `filters-ab` bench row prints (`program compose width`), not an assumption.
        let any_shared_wanted = shared_wanted || preview_shared_wanted;

        // FILTERS-AB: the preview target's other source. A new item or side takes effect at once (a
        // toggle must not lag); a new chain for the same item and side at most once per
        // `FILTER_AB_COALESCE`, the last edit winning — the pane publishes at 30 fps, so a slider
        // drag must not rebuild the plan per mouse move. The *shown* request is what composes and
        // what its serial reports.
        let filter_ab_requested = shared.filter_preview.lock().clone();
        let filter_ab_item_side =
            |r: &Option<FilterPreview>| r.as_ref().map(|r| (r.item_id, r.side));
        if filter_ab_requested != filter_ab_shown
            && (filter_ab_item_side(&filter_ab_requested) != filter_ab_item_side(&filter_ab_shown)
                || filter_ab_shown_at.elapsed() >= FILTER_AB_COALESCE)
        {
            filter_ab_shown = filter_ab_requested.clone();
            filter_ab_shown_at = Instant::now();
        }
        let filter_ab_item = filter_ab_shown.as_ref().map(|r| r.item_id);

        let scenes = shared.scenes.lock().clone();
        // The transient placements of a canvas gesture (a drag in progress). One pointer copy per
        // frame, like `scenes`; `get` on it is one hash lookup per visible item.
        let overrides = shared.transform_overrides();
        // A drag override that starts, moves or ends must draw once even when the memo already holds
        // the resulting layer set. A memo hit draws nothing and publishes no window preview, so the
        // pane would otherwise keep the previous picture: the item would not follow the first
        // pointer movement, and would stay at the dragged place after the gesture ended.
        let drag_moved = overrides.generation() != last_override_generation;
        if drag_moved {
            last_override_generation = overrides.generation();
            compositor.force_next_draw();
            if let Some((_, vr)) = vertical.as_mut() {
                vr.force_next_draw();
            }
        }
        // Composes that are not a canvas the user is dragging on (a Link Scene target, a multiview
        // thumbnail, a source projector) see no override: a UI gesture must not leak into them.
        let no_overrides = ferrous_render::TransformOverrides::new();
        // Diff sources against the scenes only when they changed, plus a
        // periodic pass to restart dead sources and retry failed ones.
        let collection_changed = !last_synced
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(p, &scenes));
        // A source whose video just became visible must compose once, even if its own serial did not
        // move while it was hidden (AUDIT-CAPTURE finding 5).
        let mut visibility_changed = false;
        if collection_changed {
            // A fixed path may be deep again after this edit; report it once more.
            nest_warnings.reported.clear();
        }
        if collection_changed || wipes_size != compositor.size() {
            wipes_size = compositor.size();
            wipes.want(&scenes, wipes_size);
        }
        if collection_changed || last_sync.elapsed() >= Duration::from_millis(250) {
            let program_idx = scenes.current.min(scenes.scenes.len().saturating_sub(1));
            let mut link_targets: Vec<_> = shared
                .links
                .lock()
                .iter()
                .filter(|l| l.sender.has_clients())
                .map(|l| l.cfg.target.clone())
                .collect();
            let on_air_targets = link_targets.clone();
            if shared.multiview.load(Ordering::Relaxed) {
                link_targets.extend(scenes.scenes.iter().map(|s| {
                    ferrous_core::LinkSourceTarget::Scene {
                        name: s.name.clone(),
                    }
                }));
            }
            // A watched item (a source projector, a source being tried out) runs even when it is
            // hidden; a watched scene brings its own sources along.
            let watched = *shared.source_watch.lock();
            let watched = watched.filter(|id| {
                let items = scenes.scenes.iter().flat_map(|s| &s.items);
                match items.clone().find(|i| i.id == *id).map(|i| &i.source) {
                    Some(SourceConfig::Scene { name }) => {
                        link_targets
                            .push(ferrous_core::LinkSourceTarget::Scene { name: name.clone() });
                        true
                    }
                    Some(_) => true,
                    None => false,
                }
            });
            let studio_idx = *shared.studio_scene.lock();
            let mut shown = shown_items_for(
                &scenes,
                program_idx,
                studio_idx,
                transition.as_ref().map(|t| &t.from),
                &link_targets,
                canvas_use,
                filter_ab_item,
            );
            let mut video = video_items_for(
                &scenes,
                program_idx,
                studio_idx,
                transition.as_ref().map(|t| &t.from),
                &link_targets,
                canvas_use,
                filter_ab_item,
            );
            // Multiview tier (b): the sources a tile names must run even when their scene is not on
            // air - the grid is showing them. Only while the grid is requested, so a closed dock
            // starts nothing (the same rule as the thumbnail carousel, without its 100 ms composes).
            if let Some(grid) = shared.multiview_grid.lock().as_ref() {
                for id in tile_item_ids(&scenes, grid) {
                    shown.insert(id);
                    video.insert(id);
                }
            }
            if let Some(id) = watched {
                shown.insert(id);
                video.insert(id);
            }
            visibility_changed |=
                sync_sources_with_video(&mut cache, &scenes, &env, &shown, &video);
            // Seen is not heard: what is only lined up, tiled or tried out stays out of the mix.
            let heard = heard_items(
                &scenes,
                program_idx,
                transition.as_ref().map(|t| &t.from),
                &on_air_targets,
                canvas_use,
            );
            for (id, entry) in &cache {
                if let Some(ch) = &entry.audio {
                    ch.set_off_air(!heard.contains(id));
                }
            }
            last_synced = Some(scenes.clone());
            last_sync = Instant::now();
        }

        let program = scenes.current.min(scenes.scenes.len().saturating_sub(1));
        if last_program
            .as_ref()
            .is_some_and(|(idx, _)| *idx != program)
        {
            // A new program scene must draw once even if the memo already has it, so the preview
            // texture changes with the program picture.
            compositor.force_next_draw();
            if let Some((_, vr)) = vertical.as_mut() {
                vr.force_next_draw();
            }
            let (idx, prev) = last_program.take().unwrap();
            let from = prev.scenes[idx.min(prev.scenes.len().saturating_sub(1))].clone();
            // The scene going live may bring its own transition.
            let cfg = scenes.scenes[program]
                .transition
                .clone()
                .unwrap_or_else(|| scenes.transition.clone());
            // A cut, a zero duration and a duration past the clamp are all the old path: one
            // compose, no mix. The rest is a whole number of rendered frames (frame clock, not
            // wall clock; a stall must not eat part of the blend).
            if let Some(duration_frames) = crate::transition::duration_frames(&cfg, video.fps) {
                let stinger = match &cfg.kind {
                    ferrous_core::TransitionKind::Stinger { path, .. }
                    | ferrous_core::TransitionKind::Matte { path, .. } => {
                        // Its strip is not in the mixer: it is there for a second, and its volume is
                        // set with the transition.
                        let channel = (cfg.volume > 0.0).then(|| {
                            let ch = env
                                .mixer
                                .source_channel(ferrous_audio::STINGER_CHANNEL, "Stinger");
                            ch.set_volume(cfg.volume);
                            ch
                        });
                        Some(StingerClip::open(path, &env.ffmpeg, video.fps, channel))
                    }
                    _ => None,
                };
                transition = Some(ActiveTransition {
                    from,
                    from_index: idx,
                    cfg,
                    start_frame: render_frame,
                    duration_frames,
                    stinger,
                });
                shared.transition_aborted.store(false, Ordering::Relaxed);
            }
        }
        last_program = Some((program, scenes.clone()));

        // A1: studio mode on its own no longer costs the program picture anything. Its pane is
        // served by the preview ring once that target is live; only the CPU fallback (no ring: the
        // CPU compositor, an adapter that refused one, or a shell that never enabled it) needs the
        // program picture itself. Read once, so the whole frame sees one value.
        let studio_on = shared.studio_scene.lock().is_some();
        // Drawn beside the program on the GPU, the pane costs the program picture nothing.
        let studio_cpu_preview = studio_costs_program_readback(
            studio_on && !compositor.draws_asides(),
            preview_ring_serves_pane(
                applied_shared[CanvasTarget::Preview.index()].is_some(),
                shared.shared_preview_support.lock().supported,
                compositor.shared_target_consumers(CanvasTarget::Preview),
            ),
        );
        // The program picture is the one steady stream of compositions, so it
        // is the one that can be read back a frame late; a transition or
        // anything else composed meanwhile goes through the waiting path.
        // The GPU's NV12 conversion (and its extra readback) only pays off when
        // something will encode this picture: skip it for a plain preview.
        let program_pipelined = pipelined_readback
            && transition.is_none()
            && !studio_cpu_preview
            && !shared.links.lock().iter().any(|l| {
                l.sender.has_clients()
                    && matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Scene { .. })
            });
        // With pipelined read-back the frame returned now was drawn last time, so a preview due
        // next frame counts too.
        let preview_soon = pcfg.enabled
            && pcfg.main
            && (preview_due || (pipelined_readback && (frame_no + 1).is_multiple_of(divisor)));
        // E10: what needed an NV12 surface this frame, filled in by the GPU block below and reported
        // after `encoding` (the in-process encoder's conversion) is known.
        let (mut video_nv12, mut jfif) = (false, false);
        // Whether something on the CPU needs a transition's mixed picture. In-process encoders, the
        // window and the preview rings take theirs on the GPU.
        let mut mix_bgra = true;
        if on_gpu {
            // What the program picture has to come back as, this frame:
            // - video NV12 (BT.709) for outputs that take the GPU's NV12, and Hardware links fed
            //   frames at canvas size;
            // - JPEG's YCbCr for Program JPEG links, at the Link's own size (a scaled link included,
            //   L3) and in the Link's chroma layout (4:2:0, or 4:4:4 with full-resolution chroma);
            // - BGRA (4 bytes a pixel, the GPU path's biggest per-frame cost) only when something on
            //   the CPU looks at the picture itself, or a link could not be served by the pass's one
            //   size/format.
            let base = (video.base_width, video.base_height);
            let canvas_size = |l: &ActiveLink| {
                l.cfg.width == 0
                    || l.cfg.height == 0
                    || ((l.cfg.width & !1), (l.cfg.height & !1)) == base
            };
            let (video_canvas, hardware_bgra, lossless_bgra, jpeg_links) = {
                let ls = shared.links.lock();
                // A Link nobody is connected to encodes nothing, so it needs no read-back either.
                let program = |l: &&ActiveLink| {
                    matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
                        && l.sender.has_clients()
                };
                let hw_frames = |l: &&ActiveLink| {
                    matches!(l.cfg.codec, ferrous_core::LinkCodec::Hardware { .. })
                        && l.sender.stream_input().is_none()
                };
                let jpeg_links: Vec<JpegLinkNeed> = ls
                    .iter()
                    .filter(program)
                    .filter_map(|l| match l.cfg.codec {
                        ferrous_core::LinkCodec::Jpeg { full_chroma, .. } => Some(JpegLinkNeed {
                            size: if canvas_size(l) {
                                base
                            } else {
                                ((l.cfg.width.max(2)) & !1, (l.cfg.height.max(2)) & !1)
                            },
                            full_chroma,
                        }),
                        _ => None,
                    })
                    .collect();
                (
                    ls.iter()
                        .filter(program)
                        .any(|l| hw_frames(&l) && canvas_size(l)),
                    // A Hardware link that is not at canvas size takes whole frames and scales them
                    // in its own encoder: it needs the CPU picture, as before.
                    ls.iter()
                        .filter(program)
                        .any(|l| hw_frames(&l) && !canvas_size(l)),
                    // A lossless Link encodes the CPU picture itself; it has no GPU YCbCr path.
                    ls.iter()
                        .filter(program)
                        .any(|l| matches!(l.cfg.codec, ferrous_core::LinkCodec::Lossless)),
                    jpeg_links,
                )
            };
            let (chosen, outputs_bgra) = {
                let o = shared.outputs.lock();
                let all = program_outputs(&o);
                let sizes: Vec<(u32, u32)> = all
                    .iter()
                    .filter(|x| x.takes_nv12())
                    .map(|x| x.frame_size())
                    .collect();
                let chosen = plan_nv12_served(
                    base,
                    video_canvas,
                    &sizes,
                    &jpeg_links,
                    // A transition blends `to` on the CPU (and the outputs get the blended canvas,
                    // not `to`), so a fused pass on `to` would be one nobody reads: keep the old
                    // canvas path while one plays.
                    nv12_fuse && transition.is_none(),
                );
                // The size the pass writes: the fused output/link size, or the canvas.
                let served = nv12_served(chosen.plan, base);
                // The virtual camera is handed whole frames at 30 fps, so its BGRA read-back (the
                // GPU path's biggest per-frame cost) is only needed around its send deadline;
                // other frames reuse the last picture.
                let vcam_bgra = o.vcam.as_ref().is_some_and(|v| {
                    vcam_wants_bgra(
                        v.last_sent.elapsed(),
                        vcam_interval,
                        period,
                        program_pipelined,
                        last_program_bgra,
                    )
                });
                (
                    chosen,
                    vcam_bgra || all.iter().any(|x| x.needs_bgra_at(served)),
                )
            };
            video_nv12 = chosen.plan != Nv12Plan::Off && !chosen.jfif;
            jfif = chosen.jfif;
            // The pair is the Link's format (AUDIT-LINK-FULL L3): full chroma is JPEG's, and it is
            // only asked for when the JFIF flag is on. Asserted here as well as in the render pass.
            debug_assert!(
                !chosen.full_chroma || chosen.jfif,
                "full-chroma NV12 is a JPEG format"
            );
            debug_assert!(
                !jfif || chosen.plan != Nv12Plan::Off,
                "a JPEG link served by a pass must have a plan"
            );
            compositor.set_nv12(video_nv12 || jfif);
            compositor.set_nv12_jfif(jfif);
            compositor.set_nv12_chroma(jfif && chosen.full_chroma);
            // P1-1: the encoders' input/link size is smaller than the canvas, so the NV12 pass writes
            // it directly and the BGRA read-back above stays off. Otherwise (Canvas) it converts at
            // the canvas size exactly as before.
            let nv12_size = match chosen.plan {
                Nv12Plan::Scaled(size) => Some(size),
                _ => None,
            };
            compositor.set_nv12_size(nv12_size);
            // The format is one unit: the JFIF flag, the size and the chroma layout are chosen by
            // `plan_nv12_served` and applied together. Read them back so a future call site that
            // sets one without the other fails a debug run at the frame it happens, not weeks later
            // in a receiver's picture.
            debug_assert_eq!(compositor.nv12_jfif(), jfif, "JFIF flag/size pair");
            debug_assert_eq!(
                compositor.nv12_full_chroma(),
                jfif && chosen.full_chroma,
                "full chroma is JPEG's, set with JFIF"
            );
            debug_assert_eq!(compositor.nv12_size(), nv12_size, "JFIF/size pair");
            compositor.set_nv12_filter(output_scale_filter(&video));
            let links_bgra = hardware_bgra || lossless_bgra || chosen.unserved_jpeg > 0;
            mix_bgra = transition.is_some()
                && ({
                    let o = shared.outputs.lock();
                    // The mix makes no NV12, so an output that takes it gets the whole picture.
                    o.vcam.is_some() || program_outputs(&o).iter().any(|x| x.needs_bgra_at((0, 0)))
                } || shared.links.lock().iter().any(|l| {
                    matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
                        && l.sender.has_clients()
                }));
            // The preview is drawn at its own size on the GPU and read back on its own (a quarter of
            // the bytes or less, no CPU downscale), so it doesn't need the full picture.
            compositor.set_preview_width(preview_soon.then_some(pcfg.width));
            let program_bgra = outputs_bgra
                || links_bgra
                || transition.is_some()
                // A1: only while studio mode's pane is on the CPU path; a live preview ring carries
                // the pane's picture itself.
                || studio_cpu_preview;
            compositor.set_bgra(program_bgra);
            last_program_bgra = program_bgra;
        }
        compositor.set_pipelined(program_pipelined);
        // GPU encoders copy the program picture as it is composed; during a transition the blend is
        // made on the CPU, so they get that instead (below).
        let in_transition = transition.is_some();
        // B3: a scene transition is assembled from two composed pictures on the CPU; keep the GPU
        // on the safe full-compose path while it runs.
        compositor.set_transition_active(in_transition);
        // A clientless Link is not a consumer. A GPU encoder created for a zero-copy Hardware Link
        // outlives its receiver, so feed/tick it only while an output or a Program Link with a
        // receiver is actually active; otherwise an idle Link kept the canvas composing forever.
        let links_on = shared.links.lock().iter().any(|l| {
            matches!(l.cfg.target, ferrous_core::LinkSourceTarget::Program)
                && l.sender.has_clients()
        });
        // Scene/source Links also compose through this renderer and publish whole frames; keep them
        // on the base path in M1 rather than changing the size their consumers receive.
        let any_link_on = shared.links.lock().iter().any(|l| l.sender.has_clients());
        // A Scene Link (and a Program Link) composes on this compositor, so it needs the main
        // canvas; a Source link only forwards a source's own frames and needs neither.
        let composing_links_on = shared.links.lock().iter().any(|l| {
            l.sender.has_clients()
                && matches!(
                    l.cfg.target,
                    ferrous_core::LinkSourceTarget::Program
                        | ferrous_core::LinkSourceTarget::Scene { .. }
                )
        });
        let outputs_active = {
            let o = shared.outputs.lock();
            o.record.is_some()
                || o.stream.is_some()
                || o.replay.is_some()
                || o.replay_vertical.is_some()
                || o.vcam.is_some()
                || o.extras.iter().any(|e| e.output.is_some())
        };
        let encoding = compositor.gpu_encoder_count() > 0 && (outputs_active || links_on);
        if encoding && !in_transition {
            compositor.set_encode_pts(Some(frame_no));
        }
        if let Some(p) = &mut perf_log {
            // E10: which consumers needed an NV12 surface this frame. `encode` is the in-process
            // encoder's own BGRA→NV12 conversion (its ring's video-processor blit); `output` is the
            // compositor's NV12 pass for FFmpeg/Link outputs; `preview` is that same pass serving a
            // JPEG/YUV Link (the UI preview reads BGRA and never needs NV12). Two at once are two
            // conversions of one composed picture.
            p.nv12_consumers(encoding, video_nv12, jfif);
        }
        // A live Link holds its last picture while the canvas is unchanged. Draw one real frame
        // (a keyframe) when a receiver first connects and about once a second while the canvas is
        // still, so a new receiver can join promptly, the receiver's stall watchdog never fires, and
        // the sparse stream stays decodable. While the picture is moving, its normal frames key the
        // stream; forcing extra keyframes there would only cost bitrate.
        if shared.link_keyframe_due.swap(false, Ordering::Relaxed) {
            // The Link encoders were re-attached after a device rebuild: treat it like a receiver
            // connecting, so the new sessions key at once.
            link_clients_last = false;
        }
        if links_on
            && !in_transition
            && (!link_clients_last
                || (program_static_last && last_link_refresh.elapsed() >= Duration::from_secs(1)))
        {
            compositor.force_next_draw();
            compositor.force_link_keyframes();
            last_link_refresh = Instant::now();
        }
        link_clients_last = links_on;
        // Nothing uses the main canvas this frame (vertical-only on screen, or the window minimised,
        // and no output, active Program Link, virtual camera, studio mode or transition): don't
        // composite it. `studio_on` is the value read once above (A1).
        // The program ring's demand is the request itself: the shell withdraws it when the pane is not
        // on screen (`SharedPreviewController::setPaneVisible`), which is the only place that knows.
        // Gating on `shared_target_held` here cannot work: the shell leases per Qt frame, so a tick
        // between leases would stop publishing, and a consumer can only re-hold by acquiring a new
        // frame — the preview would latch off. The Preview/studio target keeps its own guard because
        // its consumer protocol publishes a first frame per generation.
        // The request is the demand signal (the shell withdraws it when the pane is off screen). A
        // `held`-sampled write gate was tried and removed: the pane can only acquire a newly
        // published frame, so any tick that stops publishing latches the preview at the keep-alive
        // rate (measured: 6 fps with the pane visible).
        let (main_reasons, main_in_use) = {
            let o = shared.outputs.lock();
            let demand = |preview: bool| MainDemand {
                preview,
                ring: shared_wanted,
                recording_on_main: o.record.is_some() && !o.record_primary_vertical,
                streaming_on_main: o.stream.is_some() && !o.stream_primary_vertical,
                replay: o.replay.is_some(),
                vcam: o.vcam.is_some(),
                // Drawn beside the program, Studio Mode's pane does not need the program picture.
                studio: studio_on && !compositor.draws_asides(),
                link: composing_links_on,
                transition: in_transition,
                encoding,
                landscape_extra: o.extras.iter().any(|e| e.output.is_some() && !e.vertical),
            };
            let reasons = main_reasons(demand(main_due));
            // VRAM is a steady-state question, not a per-frame one: a preview pane that is on screen
            // keeps the canvas between its capped frames, and a source projector / the multiview
            // thumbnails compose on their own cadence through this same compositor.
            let in_use = main_reasons(MainDemand {
                preview: (pcfg.enabled && pcfg.main)
                    || shared.source_watch.lock().is_some()
                    || shared.multiview.load(Ordering::Relaxed)
                    || studio_on,
                ..demand(false)
            });
            (reasons, in_use)
        };
        let main_idle = !main_reasons.iter().any(|r| *r);
        // R14: a canvas nobody uses costs no VRAM. In a vertical-only session every reason above is
        // off, so the horizontal canvas is released (not allocated at all) until something real needs
        // it again; a reallocated canvas holds no picture, so a ring-only skip must not reuse one.
        if compositor.set_canvas_usage(main_in_use.iter().any(|r| *r), false) {
            program_last = None;
        }
        // P0-6: compose no larger than the largest current consumer needs. Base-size consumers
        // (shared ring, vcam, source projector, multiview, Links, and outputs FFmpeg still scales
        // from base) keep the old path. A transition, a nested scene and Studio Mode's pane are
        // made at whatever size that comes to, so none of them resizes the canvas under a running
        // picture. Otherwise the preview read-back and the FFmpeg outputs' encoder sizes compete.
        let (output_sizes, outputs_need_base, vcam_on) = {
            let o = shared.outputs.lock();
            let mut sizes = Vec::new();
            let mut need_base = false;
            let outs = program_outputs(&o);
            for out in outs {
                if out.encoded() {
                    // An in-process encoder copies the canvas into its own slot at this size, so it
                    // is an ordinary size consumer (P0-6): it does not force the base canvas.
                    sizes.push(out.frame_size());
                } else if out.needs_base_frames() {
                    need_base = true;
                } else {
                    sizes.push(out.frame_size());
                }
            }
            (sizes, need_base, o.vcam.is_some())
        };
        let force_base = any_shared_wanted
            || (studio_on && !compositor.draws_asides())
            || any_link_on
            || shared.multiview.load(Ordering::Relaxed)
            || shared.source_watch.lock().is_some()
            || vcam_on
            || outputs_need_base;
        // The preview's pane, not *this frame's* publication: a capped preview is due on one frame
        // in N, and a target that flips back to base in between makes the canvas churn. It also
        // meant that at 15 fps — where one preview frame is never followed by another — the
        // two-frame shrink wait never elapsed, so the picture was composed at the base size and the
        // pane width only decided the (more expensive) pass. Sizing on "the pane is open" keeps the
        // canvas at the preview's compose size between ticks, where nothing else reads it.
        let preview_pane = (pcfg.enabled && pcfg.main)
            .then(|| preview_compose_width(pcfg.width, video.base_width));
        let target = compose_size(
            (video.base_width, video.base_height),
            force_base || force_compose_base,
            preview_pane,
            &output_sizes,
        );
        if target != compositor.size() {
            let first = match pending_compose {
                Some((size, at)) if size == target => at,
                _ => {
                    pending_compose = Some((target, frame_no));
                    frame_no
                }
            };
            // Growing back to base (a new consumer) is urgent; shrinking waits two frames.
            let to_base = target == (video.base_width, video.base_height);
            if to_base || frame_no.saturating_sub(first) >= 2 {
                match compositor.set_canvas_size(target.0, target.1) {
                    Ok(()) => pending_compose = None,
                    Err(e) => {
                        log::warn!(
                            "compose at {}x{} not possible ({e:#}); keeping the base size",
                            target.0,
                            target.1
                        );
                        pending_compose = None;
                        let base = (video.base_width, video.base_height);
                        if compositor.size() != base {
                            if let Err(e) = compositor.set_canvas_size(base.0, base.1) {
                                log::error!("could not restore the base compose size: {e:#}");
                            }
                        }
                    }
                }
            }
        } else {
            pending_compose = None;
        }
        // The renderer is now at its final size for this frame: the rings can be created at that
        // size (which is forced to base above) and the program picture composed. Both targets are
        // applied in one step so they always share one size and one device epoch.
        for target in CanvasTarget::ALL {
            let index = target.index();
            // A rate change is live (the due gate reads the config); only the shape of the ring
            // (format, consumer count) or turning it on/off needs a new generation.
            let reshaped = match (requested_shared[index], applied_shared[index]) {
                (Some(requested), Some(applied)) => {
                    requested.format != applied.format || requested.consumers != applied.consumers
                }
                (None, None) => false,
                _ => true,
            };
            if !reshaped {
                applied_shared[index] = requested_shared[index];
                continue;
            }
            match requested_shared[index] {
                Some(cfg) => {
                    let consumers = usize::try_from(cfg.consumers).unwrap_or(1);
                    match compositor.enable_shared_target_for(target, cfg.format, consumers) {
                        Ok(()) => {
                            *shared.shared_preview_support.lock() = SharedPreviewSupport {
                                supported: true,
                                reason: None,
                            };
                            log::info!(
                                "shared {} target enabled: {}x{} {} ({} slots, {} consumer(s), {} MB)",
                                target.as_str(),
                                compositor.size().0,
                                compositor.size().1,
                                cfg.format.label(),
                                ferrous_render::RING_SIZE,
                                compositor.shared_target_consumers(target),
                                compositor.shared_target_vram(target).unwrap_or(0) / (1024 * 1024)
                            );
                        }
                        Err(error) => {
                            let reason = format!("{error:#}");
                            log::warn!("shared {} target unavailable: {reason}", target.as_str());
                            if target == CanvasTarget::Program {
                                *shared.shared_preview_support.lock() = SharedPreviewSupport {
                                    supported: false,
                                    reason: Some(reason),
                                };
                                // A ring that cannot exist means studio mode has nothing to show.
                                shared.studio_preview_ring.store(false, Ordering::Relaxed);
                            }
                            shared.shared_preview.lock()[index] = None;
                        }
                    }
                }
                None => {
                    // End the engine's hold first: a ring that is disabled while still held is kept
                    // as retired until something prunes it.
                    shared.shared_preview.lock()[index] = None;
                    compositor.disable_shared_target(target);
                }
            }
            applied_shared[index] = requested_shared[index];
        }
        // The vertical target belongs to the vertical renderer, which composes at the vertical
        // canvas size (1080x1920 and whatever Settings > Video says). Creating its ring on
        // `compositor` would allocate it at the program size, so it is applied here, to `vr`, under
        // the same rules as the loop above.
        {
            let index = CanvasTarget::Vertical.index();
            let requested = requested_shared[index];
            match vertical.as_mut() {
                Some((size, vr)) => {
                    let reshaped = match (requested, applied_shared[index]) {
                        (Some(requested), Some(applied)) => {
                            requested.format != applied.format
                                || requested.consumers != applied.consumers
                        }
                        (None, None) => false,
                        _ => true,
                    };
                    match (reshaped, requested) {
                        (true, Some(cfg)) => {
                            let consumers = usize::try_from(cfg.consumers).unwrap_or(1);
                            match vr.enable_shared_target_for(
                                CanvasTarget::Vertical,
                                cfg.format,
                                consumers,
                            ) {
                                Ok(()) => log::info!(
                                    "shared vertical target enabled: {}x{} {} ({} slots, {} consumer(s), {} MB)",
                                    size.0,
                                    size.1,
                                    cfg.format.label(),
                                    ferrous_render::RING_SIZE,
                                    vr.shared_target_consumers(CanvasTarget::Vertical),
                                    vr.shared_target_vram(CanvasTarget::Vertical).unwrap_or(0)
                                        / (1024 * 1024)
                                ),
                                Err(error) => {
                                    log::warn!("shared vertical target unavailable: {error:#}")
                                }
                            }
                        }
                        (true, None) => {
                            // End the engine's publication hold first: a ring that is disabled while
                            // still held is kept as retired until the consumer releases it.
                            shared.shared_preview.lock()[index] = None;
                            vr.disable_shared_target(CanvasTarget::Vertical);
                            log::info!("shared vertical target disabled: {}x{}", size.0, size.1);
                        }
                        _ => {}
                    }
                    applied_shared[index] = requested;
                }
                None => {
                    // No vertical renderer this run (the vertical canvas is off): the target only
                    // exists on it. Drop the publication, ending the hold on a retired generation.
                    if applied_shared[index].is_some() {
                        shared.shared_preview.lock()[index] = None;
                    }
                    applied_shared[index] = None;
                }
            }
        }
        // Per-target rate gate: the program and vertical targets publish every frame unless their
        // config asks otherwise; the preview target defaults to 30 fps, the rate the pane is drawn
        // at.
        let target_due = |target: CanvasTarget| -> bool {
            let Some(cfg) = applied_shared[target.index()] else {
                return false;
            };
            let max_fps = match (cfg.max_fps, target) {
                (0, CanvasTarget::Program | CanvasTarget::Vertical) => 0,
                (0, _) => 30,
                (n, _) => n,
            };
            max_fps == 0 || frame_no.is_multiple_of(u64::from(fps.div_ceil(max_fps.max(1))))
        };
        let program_ring_due = target_due(CanvasTarget::Program);
        // One read of the ring's shape, used by the publication gate and the compose gate below.
        let program_ring_live = applied_shared[CanvasTarget::Program.index()].is_some()
            && shared.shared_preview_support.lock().supported;
        // Lever A: a still scene must not compose (nor publish a second identical preview). The
        // gate is deliberately conservative: every visible source must say it produced no new
        // picture, and nothing else that changes pixels may be in flight. A source that cannot tell
        // is always-changing; a missed change would freeze the preview, which is worse than a
        // wasted compose. Skipping keeps the last picture in the preview ring and the window
        // preview texture; the next changed frame composes and publishes normally.
        let ring_has_picture = !program_ring_live
            || shared.shared_preview.lock()[CanvasTarget::Program.index()].is_some();
        picture_dirty |= drag_moved || collection_changed || visibility_changed || in_transition;
        let static_candidate = static_skip_enabled
            && !main_idle
            && !in_transition
            && !encoding
            && !any_link_on
            && !outputs_active
            && !studio_on
            && !preview_shared_wanted
            && !shared.multiview.load(Ordering::Relaxed)
            && shared.source_watch.lock().is_none()
            && !vcam_on
            && !picture_dirty
            && ring_has_picture
            && program_last
                .as_ref()
                .is_some_and(|f| (f.width, f.height) == compositor.size())
            && !presence_animating(&scenes, &cache)
            && !filters_animating(&scenes, &cache);
        let static_scene = static_candidate && !sources_new_picture(&mut cache);
        // R1/R11: this frame's program-ring facts, from one function, so the compose gate and the
        // three counters (`compose_skips`, `ring_publishes`, `ring_gated`) cannot disagree.
        let ring_now = ring_frame(RingInputs {
            due: program_ring_due,
            live: program_ring_live,
            requested: main_reasons[MAIN_REASON_RING],
            ring_is_the_only_reason: ring_is_the_only_main_reason(main_reasons),
            can_reuse_last: program_last
                .as_ref()
                .is_some_and(|f| (f.width, f.height) == compositor.size()),
        });
        let shared_on = ring_now.published && !static_scene;
        compositor.set_shared_preview_live(shared_on);
        // R1: the ring's rate gate has to gate the *composition*, not only the publication. When the
        // ring is the program picture's only consumer and this is not one of its due frames, the
        // picture it published last time is the one it would show now: reuse it instead of composing
        // (and publishing nothing). Every other consumer keeps `main_idle` false here, so the gate
        // can never starve an output, a Link, the camera or studio mode (brief 7.9).
        let program_ring_skip = ring_now.skip_compose || static_scene;
        // The perf log's "main canvas rendered" is a compose count, so a ring-only skip frame does not
        // count as rendered (the reasons array still shows the ring's *demand* at 100 %).
        if let Some(p) = &mut perf_log {
            p.main_canvas(!main_idle && !program_ring_skip, main_reasons);
        }
        // Progress is decided before the compose so the GPU mix can own the incoming scene. When it
        // runs, composing `to` here would be a third full compose and a read-back nobody reads; the
        // mix composes both scenes into its two scratch pictures instead.
        // The clock starts with the clip's first picture, so its cut point falls where it was set.
        if let Some(t) = &mut transition {
            if t.stinger.as_mut().is_some_and(|c| c.waiting()) {
                t.start_frame = render_frame;
            }
        }
        let transition_at = transition.as_ref().map(|t| {
            let elapsed = render_frame.saturating_sub(t.start_frame);
            (
                elapsed,
                crate::transition::progress(elapsed, t.duration_frames),
            )
        });
        let gpu_transition = on_gpu && transition_at.is_some_and(|(_, p)| p < 1.0);
        // A frame this engine composes for the program picture itself (not a skip, an idle canvas or
        // the GPU mix). Its result is what `program_ring_skip` reuses later.
        let composing_program = !main_idle && !gpu_transition && !program_ring_skip;
        if composing_program {
            picture_dirty = false;
        }
        // Both the idle path and the GPU mix own the incoming picture: an idle
        // main window has nothing to compose, and the mix composes both scenes
        // into its own scratch pictures below.
        let to = if program_ring_skip {
            program_last
                .clone()
                .expect("a ring-only skip has the picture it reuses")
        } else if main_idle || gpu_transition {
            let (w, h) = compositor.size();
            VideoFrame {
                width: w,
                height: h,
                data: Arc::new(Vec::new()),
                nv12: None,
                nv12_jfif: false,
                gpu: None,
                src_nv12: None,
                changes: None,
            }
        } else {
            compose_nested(
                &scenes.scenes[program],
                Some(&scenes),
                &mut cache,
                &mut compositor,
                0,
                &mut Vec::new(),
                &mut nest_warnings,
                &overrides,
            )
        };
        compositor.set_encode_pts(None);
        // Everything composed after the program picture (studio preview, multiview, scenes for links)
        // is read back as plain BGRA.
        compositor.set_bgra(true);
        compositor.set_nv12(false);
        compositor.set_nv12_jfif(false);
        compositor.set_preview_width(None);
        let mut gpu_preview = compositor.take_preview();
        compositor.set_pipelined(false);
        // Capture the program's preview now: Link Scene compositions below reuse the same compositor
        // and would clear its "preview drawn" state before it is published.
        let program_fresh = !compositor.last_was_memoized();
        program_static_last = !program_fresh || static_scene;
        let mut program_window_preview =
            if main_due && !in_transition && program_fresh && !static_scene {
                compositor.window_preview()
            } else {
                None
            };
        let mut gpu_mix_used = false;
        let canvas = match &mut transition {
            Some(t) => {
                let elapsed_frames = render_frame.saturating_sub(t.start_frame);
                let p = crate::transition::progress(elapsed_frames, t.duration_frames);
                if p >= 1.0 {
                    transition = None;
                    // The next composition must draw: the preview texture still holds the last
                    // blended frame, not the finished scene.
                    compositor.force_next_draw();
                    if let Some((_, vr)) = vertical.as_mut() {
                        vr.force_next_draw();
                    }
                    to
                } else {
                    // Frame-clock stinger cut point: same clock as the progress, so a stall cannot
                    // move the cut relative to the video.
                    let elapsed_ms = elapsed_frames.saturating_mul(1000) / u64::from(fps.max(1));
                    let mixed = if on_gpu {
                        // Both scenes gathered once, composed into the mix's own scratch pictures:
                        // two full-canvas composes plus one full-canvas mix pass. No read-back, no
                        // frame copy, no upload, and one compose for the encoders instead of two.
                        let from_layers = scene_layers(
                            &t.from,
                            Some(&scenes),
                            &mut cache,
                            &mut compositor,
                            0,
                            &mut Vec::new(),
                            &mut nest_warnings,
                            None,
                            &overrides,
                        );
                        let to_layers = scene_layers(
                            &scenes.scenes[program],
                            Some(&scenes),
                            &mut cache,
                            &mut compositor,
                            0,
                            &mut Vec::new(),
                            &mut nest_warnings,
                            None,
                            &overrides,
                        );
                        let from = from_layers.layers();
                        let to = to_layers.layers();
                        let (cw, ch) = compositor.size();
                        // The encoders take the mixed program picture from the same submit (D1-B
                        // stays off because BGRA is wanted), so they no longer need a re-compose.
                        if encoding {
                            compositor.set_encode_pts(Some(frame_no));
                        }
                        // Read back only what somebody on the CPU looks at; the window's picture is
                        // drawn small, from the mix itself, as on any other frame.
                        compositor.set_bgra(mix_bgra);
                        compositor.set_preview_width(main_due.then_some(pcfg.width));
                        let out = match &t.cfg.kind {
                            ferrous_core::TransitionKind::Luma { wipe, image, .. } => {
                                // R3: the map's process-unique version is its identity, so the pass
                                // uploads the canvas-sized map once instead of every frame.
                                let (map, map_id) = ferrous_render::transitions::luma_map_versioned(
                                    wipe,
                                    image.as_deref(),
                                    cw,
                                    ch,
                                );
                                compositor.compose_transition(
                                    &from,
                                    &to,
                                    &t.cfg.kind,
                                    p,
                                    Some((cw, ch, map_id, map.as_slice())),
                                    &[],
                                )
                            }
                            ferrous_core::TransitionKind::Stinger { cut_point_ms, .. } => {
                                let under = if elapsed_ms < u64::from(*cut_point_ms) {
                                    0.0
                                } else {
                                    1.0
                                };
                                match t.stinger.as_mut().and_then(|s| s.latest_frame()) {
                                    Some(sf) => {
                                        let tf = ferrous_core::Transform::fit_to(
                                            sf.width,
                                            sf.height,
                                            video.base_width,
                                            video.base_height,
                                        )
                                        .scaled(
                                            (video.base_width, video.base_height),
                                            compositor.size(),
                                        );
                                        let overlay = [Layer {
                                            frame: &sf,
                                            transform: tf,
                                            filters: &[],
                                        }];
                                        compositor.compose_transition(
                                            &from,
                                            &to,
                                            &t.cfg.kind,
                                            under,
                                            None,
                                            &overlay,
                                        )
                                    }
                                    // Until the video's first frame arrives, hold the outgoing
                                    // scene; the switch still runs.
                                    None => compositor.compose_transition(
                                        &from,
                                        &to,
                                        &t.cfg.kind,
                                        under,
                                        None,
                                        &[],
                                    ),
                                }
                            }
                            ferrous_core::TransitionKind::Matte { layout, .. } => {
                                match t.stinger.as_mut().and_then(|s| s.latest_frame()) {
                                    Some(sf) => {
                                        let (picture, matte) =
                                            ferrous_render::transitions::split_matte(&sf, *layout);
                                        // A matte video's mask is rebuilt every frame: id 0 asks the
                                        // pass to upload it every time (R3).
                                        let mask =
                                            (matte.width, matte.height, 0, matte.luma.as_slice());
                                        match picture {
                                            Some(pic) => {
                                                let tf = ferrous_core::Transform::fit_to(
                                                    pic.width,
                                                    pic.height,
                                                    video.base_width,
                                                    video.base_height,
                                                )
                                                .scaled(
                                                    (video.base_width, video.base_height),
                                                    compositor.size(),
                                                );
                                                let overlay = [Layer {
                                                    frame: &pic,
                                                    transform: tf,
                                                    filters: &[],
                                                }];
                                                compositor.compose_transition(
                                                    &from,
                                                    &to,
                                                    &t.cfg.kind,
                                                    p,
                                                    Some(mask),
                                                    &overlay,
                                                )
                                            }
                                            None => compositor.compose_transition(
                                                &from,
                                                &to,
                                                &t.cfg.kind,
                                                p,
                                                Some(mask),
                                                &[],
                                            ),
                                        }
                                    }
                                    // No matte video yet: hold the outgoing scene for the switch.
                                    None => compositor.compose_transition(
                                        &from,
                                        &to,
                                        &t.cfg.kind,
                                        0.0,
                                        None,
                                        &[],
                                    ),
                                }
                            }
                            kind => compositor.compose_transition(&from, &to, kind, p, None, &[]),
                        };
                        if encoding {
                            compositor.set_encode_pts(None);
                        }
                        if out.is_some() && main_due {
                            program_window_preview = compositor.window_preview();
                            gpu_preview = compositor.take_preview();
                        }
                        compositor.set_preview_width(None);
                        compositor.set_bgra(true);
                        out
                    } else {
                        None
                    };
                    match mixed {
                        Some(frame) => {
                            gpu_mix_used = true;
                            frame
                        }
                        None => {
                            // The CPU compositor, or a mix pipeline that could not be made: keep
                            // the existing two-compose + CPU blend, selected per frame (never once
                            // at transition start).
                            let to = compose_nested(
                                &scenes.scenes[program],
                                Some(&scenes),
                                &mut cache,
                                &mut compositor,
                                0,
                                &mut Vec::new(),
                                &mut nest_warnings,
                                &overrides,
                            );
                            let from = compose_nested(
                                &t.from,
                                Some(&scenes),
                                &mut cache,
                                &mut compositor,
                                0,
                                &mut Vec::new(),
                                &mut nest_warnings,
                                &overrides,
                            );
                            blend_transition_cpu(
                                &t.cfg.kind,
                                &from,
                                &to,
                                p,
                                elapsed_ms,
                                &mut t.stinger,
                                &mut compositor,
                                (video.base_width, video.base_height),
                            )
                        }
                    }
                }
            }
            None => to,
        };
        // One pollable reading per rendered frame, for the shell's progress readout.
        *shared.transition.lock() = match &transition {
            Some(t) => {
                let elapsed = render_frame.saturating_sub(t.start_frame);
                TransitionStatus {
                    active: true,
                    from: t.from_index,
                    to: program,
                    kind: crate::transition::kind_name(&t.cfg.kind),
                    duration_ms: t.cfg.duration_ms,
                    frame: elapsed,
                    duration_frames: t.duration_frames,
                    progress: crate::transition::progress(elapsed, t.duration_frames),
                    aborted: None,
                }
            }
            None => TransitionStatus::default(),
        };
        // R1: what a later ring-only skip frame reuses. A transition's blend is not a plain program
        // picture, so it clears the cache instead of feeding it: the first frame after a transition
        // composes again, and only then can a skip reuse the result.
        if in_transition {
            program_last = None;
        } else if composing_program {
            program_last = Some(canvas.clone());
        }
        // Keep the last read-back picture for the virtual camera to re-publish when this frame was
        // composed without BGRA (see the `outputs_bgra` decision above).
        if !canvas.data.is_empty() {
            vcam_last = Some(canvas.clone());
        }
        if encoding && in_transition && !gpu_mix_used {
            compositor.set_encode_pts(Some(frame_no));
            let _ = compositor.compose(&[Layer {
                frame: &canvas,
                transform: Default::default(),
                filters: &[],
            }]);
            compositor.set_encode_pts(None);
        }
        if encoding {
            compositor.encoders_tick(frame_no);
        }
        if shared_on {
            // Publish the final program picture (including a transition's blended output), then
            // stop sending later nested/Link compositions into the ring.
            if let Some(preview) = compositor.shared_target(CanvasTarget::Program) {
                publish_shared_preview(&shared, CanvasTarget::Program, preview);
            }
            compositor.set_shared_target_live(None);
        }

        laps.lap(0);
        // Vertical canvas: same program scene, its own layout.
        // Like the program picture: the full vertical picture is read back only when an output (or a
        // transition) needs it, and its preview is drawn at preview size on the GPU.
        //
        // A2: the vertical target takes the same fused NV12 pass as the program (P1-1). A vertical
        // FFmpeg output that reads the GPU's NV12 is served at its own size, so the BGRA read-back
        // and its CPU conversion disappear; an output that wants BGRA (FFmpeg's own conversion, a
        // size/format the pass cannot write) keeps the old path, exactly as on the program.
        let (v_outputs, v_plan, v_bgra) = {
            let o = shared.outputs.lock();
            let outs: Vec<&Output> = vertical_outputs(&o);
            let sizes: Vec<(u32, u32)> = outs
                .iter()
                .filter(|x| x.takes_nv12())
                .map(|x| x.frame_size())
                .collect();
            // The pass writes the vertical canvas (or, fused, the output size). No Link targets the
            // vertical canvas, so nothing ever needs its NV12 at the canvas size by fiat. A
            // transition blends both pictures on the CPU and the outputs get that blended frame, so
            // nothing could read an NV12 pass while one plays: keep the old path for its duration
            // instead of converting a picture nobody consumes.
            let v_canvas = vertical.as_ref().map(|(size, _)| *size);
            let plan = match (v_canvas, transition.is_none()) {
                (Some(canvas), true) => plan_nv12(canvas, false, &sizes, nv12_fuse),
                _ => Nv12Plan::Off,
            };
            let served = v_canvas.map_or((0, 0), |canvas| nv12_served(plan, canvas));
            (
                !outs.is_empty(),
                plan,
                outs.iter().any(|x| x.needs_bgra_at(served)),
            )
        };
        let v_preview_soon = on_gpu
            && transition.is_none()
            && pcfg.enabled
            && (preview_due || (pipelined_readback && (frame_no + 1).is_multiple_of(divisor)));
        let mut v_gpu_preview = None;
        let mut v_window_preview = None;
        // Work follows demand: only a vertical output, the vertical preview dock on screen, or a
        // shared "vertical" ring request composes this canvas. A configured vertical canvas with no
        // consumer, or a scene transition with no vertical consumer, does not.
        let v_shared_wanted = applied_shared[CanvasTarget::Vertical.index()].is_some();
        let v_needed = vertical_demanded(v_outputs, pcfg.enabled && pcfg.vertical, v_shared_wanted);
        // The same VRAM rule as the main canvas: a vertical renderer with no consumer keeps no
        // canvas. `set_canvas_usage(false, v_needed)` is the vertical renderer's own flag.
        if let Some((_, vr)) = vertical.as_mut() {
            if vr.set_canvas_usage(false, v_needed) {
                vertical_last = None;
            }
        }
        // Only the preview pane looks at it: compose what the pane shows, not the whole canvas, like
        // the wide one. Going back up is immediate; going down waits until it has settled.
        if let Some((size, vr)) = vertical.as_mut().filter(|_| v_needed) {
            let whole = v_outputs || v_shared_wanted || vr.gpu_encoder_count() > 0;
            let pane = preview_compose_width(pcfg.vertical_width, size.0);
            let target = compose_size(*size, whole || force_compose_base, Some(pane), &[]);
            if target == vr.size() {
                v_shrink = None;
            } else {
                let since = *v_shrink.get_or_insert(frame_no);
                if target == *size || frame_no.saturating_sub(since) >= u64::from(fps / 4) {
                    v_shrink = None;
                    if let Err(e) = vr.set_canvas_size(target.0, target.1) {
                        log::warn!(
                            "vertical canvas at {}x{} not possible: {e:#}",
                            target.0,
                            target.1
                        );
                    }
                }
            }
        }
        let vcanvas = vertical.as_mut().filter(|_| v_needed).map(|(size, vr)| {
            // The "vertical" shared target is this renderer's program ring: a compose below draws
            // straight into its next slot (no second pass, no read-back), but only while its rate
            // gate is due and a consumer holds it — plus one frame per generation, because a
            // consumer can only acquire a ring it has been handed.
            // The request (the dock being visible) is the demand, exactly as for the program ring:
            // the shell leases a slot per painted frame, so `held` is false between leases and
            // gating a publication on it starves the preview. The lease only protects the slot it
            // is reading; the ring depth covers that.
            let v_ring_ready = applied_shared[CanvasTarget::Vertical.index()].is_some()
                && vr.shared_target_consumers(CanvasTarget::Vertical) > 0;
            let v_ring_due = v_ring_ready && target_due(CanvasTarget::Vertical);
            // The shared ring is a 30 fps editor view of an already-composed canvas. When it is the
            // only consumer (no vertical output, transition or CPU preview), compose on its due
            // frames instead of every render frame: a moving 1080x1920 canvas otherwise pays a
            // second full composition at 60 fps for a picture drawn at 30.
            let v_ring_only = v_shared_wanted
                && !v_outputs
                && transition.is_none()
                && !(pcfg.enabled && pcfg.vertical);
            if v_ring_only && !v_ring_due {
                if let Some(last) = &vertical_last {
                    return last.clone();
                }
            }
            // A normal frame is the ring's publication. A CPU-blended transition is assembled
            // after the two composes, so it is drawn into the ring once below instead.
            vr.set_shared_target_live(
                (v_ring_due && transition.is_none()).then_some(CanvasTarget::Vertical),
            );
            // Like the program picture: read the vertical canvas back a frame late instead of waiting for the
            // GPU on every changed frame (a transition needs both pictures current, so it waits).
            vr.set_pipelined(pipelined_readback && transition.is_none());
            // B3: the vertical picture is blended on the CPU during a transition too.
            vr.set_transition_active(transition.is_some());
            if on_gpu {
                // A2: the vertical target's fused NV12 pass, wired exactly like the program's
                // (`compositor.set_nv12*` above). `v_plan` is `Off` whenever no vertical output can
                // be served, so a preview-only or GPU-encoder-only vertical canvas adds no pass.
                vr.set_nv12(v_plan != Nv12Plan::Off);
                vr.set_nv12_size(match v_plan {
                    Nv12Plan::Scaled(size) => Some(size),
                    _ => None,
                });
                vr.set_nv12_filter(output_scale_filter(&video));
                vr.set_bgra(v_bgra || transition.is_some());
                vr.set_preview_width(v_preview_soon.then_some(pcfg.vertical_width));
            }
            // GPU encoders copy the vertical picture as it is composed; during a transition the blend is
            // made on the CPU, so they get that instead (below), like the program picture.
            let v_encoding = on_gpu && vr.gpu_encoder_count() > 0;
            if v_encoding && transition.is_none() {
                vr.set_encode_pts(Some(frame_no));
            }
            // A mixed transition is one GPU pass over both layouts, as on the wide canvas: the
            // encoder, the ring and the window take it from there and nothing is read back for it.
            let mixed = transition
                .as_ref()
                .filter(|t| {
                    on_gpu
                        && !matches!(
                            t.cfg.kind,
                            ferrous_core::TransitionKind::Stinger { .. }
                                | ferrous_core::TransitionKind::Matte { .. }
                        )
                })
                .and_then(|t| {
                    let p = crate::transition::progress(
                        render_frame.saturating_sub(t.start_frame),
                        t.duration_frames,
                    )
                    .min(1.0);
                    let base = (video.base_width, video.base_height);
                    let mut gather = |scene| {
                        vertical_layers(
                            scene,
                            &scenes,
                            &mut cache,
                            vr,
                            *size,
                            base,
                            &mut nest_warnings,
                            &overrides,
                        )
                    };
                    let from = gather(&t.from);
                    let to = gather(&scenes.scenes[program]);
                    vr.set_pipelined(false);
                    vr.set_nv12(false);
                    vr.set_bgra(v_bgra);
                    vr.set_preview_width(
                        (pcfg.enabled && preview_due).then_some(pcfg.vertical_width),
                    );
                    vr.set_shared_target_live(v_ring_due.then_some(CanvasTarget::Vertical));
                    vr.set_encode_pts(v_encoding.then_some(frame_no));
                    let (from, to) = (from.layers(), to.layers());
                    let map = match &t.cfg.kind {
                        ferrous_core::TransitionKind::Luma { wipe, image, .. } => {
                            let (cw, ch) = vr.size();
                            Some((
                                cw,
                                ch,
                                ferrous_render::transitions::luma_map_versioned(
                                    wipe,
                                    image.as_deref(),
                                    cw,
                                    ch,
                                ),
                            ))
                        }
                        _ => None,
                    };
                    let mask = map
                        .as_ref()
                        .map(|(w, h, (m, id))| (*w, *h, *id, m.as_slice()));
                    let out = vr.compose_transition(&from, &to, &t.cfg.kind, p, mask, &[]);
                    vr.set_encode_pts(None);
                    if out.is_some() {
                        v_window_preview = vr.window_preview();
                        v_gpu_preview = vr.take_preview();
                    } else {
                        vr.set_shared_target_live(None);
                    }
                    vr.set_preview_width(None);
                    vr.set_bgra(true);
                    out
                });
            if let Some(out) = mixed {
                if v_ring_due {
                    if let Some(preview) = vr.shared_target(CanvasTarget::Vertical) {
                        publish_shared_preview(&shared, CanvasTarget::Vertical, preview);
                    }
                }
                vr.set_shared_target_live(None);
                if v_encoding {
                    vr.encoders_tick(frame_no);
                }
                return out;
            }
            let to = compose_vertical(
                &scenes.scenes[program],
                &scenes,
                &mut cache,
                vr,
                *size,
                (video.base_width, video.base_height),
                &mut nest_warnings,
                &overrides,
            );
            vr.set_encode_pts(None);
            if on_gpu {
                // Everything composed after the vertical picture (a transition's second scene, the
                // blended picture drawn into the ring) is plain BGRA, as on the program picture.
                vr.set_nv12(false);
                vr.set_preview_width(None);
                vr.set_bgra(true);
                v_gpu_preview = vr.take_preview();
                v_window_preview = vr.window_preview();
            }
            let out = match &transition {
                Some(t)
                    if !matches!(
                        t.cfg.kind,
                        ferrous_core::TransitionKind::Stinger { .. }
                            | ferrous_core::TransitionKind::Matte { .. }
                    ) =>
                {
                    let p = crate::transition::progress(
                        render_frame.saturating_sub(t.start_frame),
                        t.duration_frames,
                    );
                    let from = compose_vertical(
                        &t.from,
                        &scenes,
                        &mut cache,
                        vr,
                        *size,
                        (video.base_width, video.base_height),
                        &mut nest_warnings,
                        &overrides,
                    );
                    ferrous_render::transitions::apply(&t.cfg.kind, &from, &to, p.min(1.0))
                }
                _ => to,
            };
            if (v_encoding || v_ring_due) && transition.is_some() {
                // The blended picture the vertical outputs get is this one; the ring (and a GPU
                // encoder) needs it too, so draw it once more into the live target.
                vr.set_shared_target_live(v_ring_due.then_some(CanvasTarget::Vertical));
                vr.set_encode_pts(v_encoding.then_some(frame_no));
                if !v_encoding {
                    // The ring is the only consumer of this extra pass: no CPU read-back.
                    vr.set_bgra(false);
                }
                let _ = vr.compose(&[Layer {
                    frame: &out,
                    transform: Default::default(),
                    filters: &[],
                }]);
                vr.set_encode_pts(None);
                vr.set_bgra(true);
            }
            if v_ring_due {
                if let Some(preview) = vr.shared_target(CanvasTarget::Vertical) {
                    publish_shared_preview(&shared, CanvasTarget::Vertical, preview);
                }
            }
            // Later vertical work (the next frame, a nested compose) must not land in the ring.
            vr.set_shared_target_live(None);
            if v_encoding {
                vr.encoders_tick(frame_no);
            }
            out
        });
        if let Some(picture) = &vcanvas {
            vertical_last = Some(picture.clone());
        }
        // Next sync: sources only a canvas that isn't drawn would show can rest. A change of which canvas is
        // drawn re-checks at the next periodic sync (a quarter of a second).
        let drawn = canvas_seen.frame(
            Instant::now(),
            CanvasUse::from_frame(!main_idle, vcanvas.is_some()),
        );
        if drawn != canvas_use {
            canvas_use = drawn;
            last_sync = Instant::now() - Duration::from_secs(1);
        }
        laps.lap(1);
        if let (true, Some((texture, generation))) = (preview_due, v_window_preview) {
            serial += 1;
            *shared.window_vertical_preview.lock() = Some(WindowPreview {
                texture,
                generation,
                serial,
            });
            vpreview_src = None;
            shared.notify_frame();
        } else if let (true, Some((w, h, rgba))) = (preview_due, v_gpu_preview) {
            serial += 1;
            *shared.vertical_preview.lock() = Some(Arc::new(PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial,
            }));
            vpreview_src = None;
            shared.notify_frame();
        } else if let Some(v) = vcanvas.as_ref().filter(|v| !v.data.is_empty()) {
            if preview_due && !same_buffer(&vpreview_src, v) {
                vpreview_src = Some(v.data.clone());
                serial += 1;
                previews.submit(PreviewKind::Vertical, v, pcfg.vertical_width, serial);
            }
        }

        laps.lap(4);
        {
            let mut o = shared.outputs.lock();
            for e in &o.extras {
                if let Some(out) = &e.output {
                    match (&vcanvas, e.vertical) {
                        (Some(v), true) => out.push_frame(v),
                        (_, false) => out.push_frame(&canvas),
                        _ => {}
                    }
                }
            }
            if let (Some((r, _)), Some(v)) = (&o.replay_vertical, &vcanvas) {
                r.push_frame(v);
            }
            if let (Some(r), Some(v)) = (&o.record_vertical, &vcanvas) {
                r.push_frame(v);
            }
            if let Some(r) = &o.record {
                match (&vcanvas, o.record_primary_vertical) {
                    (Some(v), true) => r.push_frame(v),
                    (_, false) => r.push_frame(&canvas),
                    _ => {}
                }
            }
            if let Some(v) = &mut o.vcam {
                if v.last_sent.elapsed() >= vcam_interval {
                    // A frame read back this turn when one was made, else the last picture (the
                    // camera worker republishes its NV12 unchanged for the same buffer).
                    let frame = if canvas.data.is_empty() {
                        vcam_last.clone()
                    } else {
                        Some(canvas.clone())
                    };
                    if let Some(frame) = frame {
                        v.last_sent = Instant::now();
                        let _ = v.tx.try_send(frame);
                    }
                }
            } else if vcam_last.is_some() {
                // No camera: don't keep a whole frame alive.
                vcam_last = None;
            }
            if let Some(s) = &o.stream {
                match (&vcanvas, o.stream_primary_vertical) {
                    (Some(v), true) => s.push_frame(v),
                    (_, false) => s.push_frame(&canvas),
                    _ => {}
                }
            }
            if let Some((r, _)) = &o.replay {
                r.push_frame(&canvas);
            }
            // Kept for a device rebuild to repeat (see `last_cpu_frame`): a picture an FFmpeg-process
            // output can use (BGRA, or the GPU's NV12).
            // Only an output needs its last picture again (after the graphics card was reset).
            if !outputs_active {
                last_cpu_frame = None;
                last_vcpu_frame = None;
            } else if canvas.byte_len() > 0 || canvas.nv12.is_some() {
                last_cpu_frame = Some(canvas.clone());
            }
            if let Some(v) = vcanvas
                .as_ref()
                .filter(|v| outputs_active && (v.byte_len() > 0 || v.nv12.is_some()))
            {
                last_vcpu_frame = Some(v.clone());
            }
            last_push = Instant::now();
        }

        laps.lap(2);
        // Ferrous Link outputs.
        {
            let mut links = shared.links.lock();
            for l in links.iter_mut() {
                // A Link nobody is connected to needs neither composition nor encoding.
                if !l.sender.has_clients() {
                    continue;
                }
                // Tick-based cadence: equal fps pushes every frame; 30 fps pushes every second frame.
                // Wall-clock gating could skip a whole 16.7 ms slot when a tick ran slower than the
                // previous one, which Link would see as a 33 ms gap.
                let due = frame_no.saturating_mul(u64::from(l.fps)) / u64::from(l.canvas_fps);
                if due == l.last_due {
                    continue;
                }
                l.last_due = due;
                match &l.cfg.target {
                    ferrous_core::LinkSourceTarget::Program => l.sender.push_frame(&canvas),
                    ferrous_core::LinkSourceTarget::Scene { name } => {
                        if let Some(sc) = scenes.scenes.iter().find(|s| s.name == *name) {
                            let f = compose_nested(
                                sc,
                                Some(&scenes),
                                &mut cache,
                                &mut compositor,
                                0,
                                &mut Vec::new(),
                                &mut nest_warnings,
                                &no_overrides,
                            );
                            l.sender.push_frame(&f);
                        }
                    }
                    ferrous_core::LinkSourceTarget::Source { name } => {
                        let id = scenes
                            .scenes
                            .iter()
                            .flat_map(|s| &s.items)
                            .find(|i| i.name == *name)
                            .map(|i| i.id);
                        if let Some(f) = id
                            .and_then(|id| cache.get_mut(&id))
                            .and_then(|c| c.source.as_mut())
                            .and_then(|s| s.latest_frame())
                        {
                            l.sender.push_frame(&f);
                        }
                    }
                }
            }
        }

        laps.lap(3);
        // One place decides "the window cannot sample these pictures": a CPU compositor, one on a
        // device of its own, or a device that was just lost draws none of the three textures, and
        // the shell must be told (see `Shared::clear_window_previews`). A compositor that *can*
        // publish keeps its last picture even when it had nothing new to draw — that texture is
        // still the current one, so this is not a "nothing published for N frames" timer.
        if !compositor.uses_window_device() {
            shared.clear_window_previews();
        }
        // Program preview: every rendered frame unless capped. A memoised composition drew nothing,
        // so there is no new preview texture to publish.
        let window_tex = program_window_preview;
        if let Some((texture, generation)) = window_tex {
            serial += 1;
            *shared.window_preview.lock() = Some(WindowPreview {
                texture,
                generation,
                serial,
            });
            preview_src = None;
            shared.notify_frame();
        } else if let (true, Some((w, h, rgba)), true) =
            (main_due, gpu_preview, !in_transition || gpu_mix_used)
        {
            serial += 1;
            *shared.preview.lock() = Some(Arc::new(PreviewFrame {
                width: w,
                height: h,
                rgba,
                serial,
            }));
            preview_src = None;
            shared.notify_frame();
        } else if main_due && !canvas.data.is_empty() && !same_buffer(&preview_src, &canvas) {
            preview_src = Some(canvas.data.clone());
            serial += 1;
            previews.submit(PreviewKind::Program, &canvas, pcfg.width, serial);
        }

        // Side pictures drawn in an earlier frame whose pixels have arrived.
        let watched = *shared.source_watch.lock();
        for p in compositor.take_asides() {
            serial += 1;
            let frame = Arc::new(PreviewFrame {
                width: p.width,
                height: p.height,
                rgba: p.rgba,
                serial,
            });
            match p.kind {
                AsideKind::Studio => {
                    if shared.studio_scene.lock().is_some() {
                        *shared.studio_preview.lock() = Some(frame);
                    }
                }
                AsideKind::Thumb(n) => {
                    if let Some(slot) = shared.multiview_thumbs.lock().get_mut(n as usize) {
                        *slot = Some(frame);
                    }
                }
                AsideKind::Watch => {
                    if watched == Some(p.tag) {
                        *shared.source_view.lock() = Some(frame);
                    }
                }
            }
            shared.notify_frame();
        }

        // Studio mode: the preview scene goes to its own ring when that target is live, and to
        // today's CPU preview frame when it is not (CPU compositor, ring unsupported or the shell
        // did not enable it). The ring path never reads back and never touches the program picture.
        // The compositor memoises that picture (B4): `compose_to_target` returns the publication it
        // already holds, and composes nothing, while the staging scene's layers are unchanged, so
        // `compose passes` stays flat for a still scene without missing a pane tick.
        let studio = *shared.studio_scene.lock();
        // A scene index that is not in the collection is no studio picture at all (an edit removed
        // it); the A/B may then use the target instead of being refused for a pane that is not there.
        let studio_shown = studio.filter(|idx| *idx < scenes.scenes.len());
        // The same condition the program's studio penalties are gated on (A1): one definition.
        let preview_ring_ready = preview_ring_serves_pane(
            applied_shared[CanvasTarget::Preview.index()].is_some(),
            shared.shared_preview_support.lock().supported,
            compositor
                .shared_target_consumers(CanvasTarget::Preview)
                .max(
                    // The A/B pane's lease lives for one frame, so a request sampled between two of
                    // its frames would otherwise read "no consumer" and never compose: the pane would
                    // wait for a publication that the gate is withholding. A live request *is* the
                    // consumer intent for this target (FILTERS-AB section 10.3).
                    usize::from(shared.filter_preview.lock().is_some()),
                ),
        );
        // A target nobody holds must not compose. The first frame of a generation is the exception:
        // nothing can acquire a ring that has no publication yet, so one frame is composed to make
        // the generation visible, and after that only a held target composes.
        let preview_ring_due = preview_target_due(
            preview_ring_ready,
            compositor.shared_target_held(CanvasTarget::Preview),
            compositor.shared_target(CanvasTarget::Preview).is_some(),
            target_due(CanvasTarget::Preview),
        );
        match studio_shown {
            Some(idx) if preview_ring_due => {
                let gathered = scene_layers(
                    &scenes.scenes[idx],
                    Some(&scenes),
                    &mut cache,
                    &mut compositor,
                    0,
                    &mut Vec::new(),
                    &mut nest_warnings,
                    None,
                    &overrides,
                );
                let layers = gathered.layers();
                match compositor.compose_to_target(CanvasTarget::Preview, &layers) {
                    Ok(Some(preview)) => {
                        publish_shared_preview(&shared, CanvasTarget::Preview, preview)
                    }
                    Ok(None) => {}
                    Err(error) => log::warn!("studio preview compose failed: {error:#}"),
                }
                // The CPU frame path is not running: drop what it last published.
                studio_src = None;
                *shared.studio_preview.lock() = None;
            }
            Some(idx) if !preview_ring_ready && preview_due && compositor.draws_asides() => {
                let gathered = scene_layers(
                    &scenes.scenes[idx],
                    Some(&scenes),
                    &mut cache,
                    &mut compositor,
                    0,
                    &mut Vec::new(),
                    &mut nest_warnings,
                    None,
                    &overrides,
                );
                let drawn = compositor.compose_aside(
                    AsideKind::Studio,
                    idx as u64,
                    &gathered.layers(),
                    &gathered.sprites(),
                    AsideSize::Width(pcfg.width),
                );
                if let Some((texture, generation)) = drawn {
                    serial += 1;
                    *shared.studio_preview.lock() = None;
                    *shared.window_studio_preview.lock() = Some(WindowPreview {
                        texture,
                        generation,
                        serial,
                    });
                    shared.notify_frame();
                }
            }
            Some(idx) if !preview_ring_ready && preview_due => {
                let f = compose_nested(
                    &scenes.scenes[idx],
                    Some(&scenes),
                    &mut cache,
                    &mut compositor,
                    0,
                    &mut Vec::new(),
                    &mut nest_warnings,
                    &overrides,
                );
                if !same_buffer(&studio_src, &f) {
                    studio_src = Some(f.data.clone());
                    serial += 1;
                    previews.submit(PreviewKind::Studio, &f, pcfg.width, serial);
                }
            }
            None if studio_src.is_some() => {
                studio_src = None;
                *shared.studio_preview.lock() = None;
            }
            _ => {}
        }

        if studio_shown.is_none() {
            *shared.window_studio_preview.lock() = None;
            *shared.studio_preview.lock() = None;
        }
        {
            let tiles = if shared.multiview.load(Ordering::Relaxed) {
                scenes.scenes.len()
            } else {
                0
            };
            compositor.keep_asides(|k| match k {
                AsideKind::Studio => studio_shown.is_some() && !preview_ring_ready,
                AsideKind::Thumb(n) => (n as usize) < tiles,
                AsideKind::Watch => watched.is_some(),
            });
        }

        // FILTERS-AB: the same target, one item alone, only when studio mode's pane does not own it
        // (one ring cannot show two pictures; the request then reports why it shows nothing). The
        // compose goes through the side render with the request's serial, so an accepted edit whose
        // plan compares equal (a LUT rewritten in place) still redraws.
        if let Some(request) = filter_ab_requested.as_ref() {
            let update = if studio_shown.is_some() {
                Some(FilterPreviewStatus {
                    item_id: request.item_id,
                    side: request.side,
                    serial: request.serial,
                    active: false,
                    stale: true,
                    reason: Some("the studio preview is showing the staging scene".to_string()),
                })
            } else if !preview_ring_ready {
                Some(FilterPreviewStatus {
                    item_id: request.item_id,
                    side: request.side,
                    serial: request.serial,
                    active: false,
                    stale: true,
                    reason: Some(format!(
                        "live comparison needs the shared preview ring ({})",
                        shared
                            .shared_preview_support
                            .lock()
                            .reason
                            .clone()
                            .unwrap_or_else(|| "it is not enabled".to_string())
                    )),
                })
            } else if filter_ab_shown.as_ref() != Some(request) {
                // A newer chain is waiting for the coalescer: the ring holds the previous chain's
                // picture, so it must not be reported under the new serial.
                Some(FilterPreviewStatus {
                    item_id: filter_ab_shown
                        .as_ref()
                        .map_or(request.item_id, |r| r.item_id),
                    side: filter_ab_shown.as_ref().map_or(request.side, |r| r.side),
                    serial: filter_ab_shown.as_ref().map_or(0, |r| r.serial),
                    active: true,
                    stale: true,
                    reason: Some("the newest edit is not composed yet".to_string()),
                })
            } else if preview_ring_due {
                Some(compose_filter_ab(
                    &shared,
                    &scenes,
                    &mut cache,
                    &mut compositor,
                    &mut nest_warnings,
                    request,
                    (video.base_width, video.base_height),
                ))
            } else {
                // Nobody holds the ring: idle stays idle, and the last picture's status stands.
                None
            };
            if let Some(status) = update {
                *shared.filter_preview_status.lock() = status;
            }
        }

        // Multiview tier (b): one picture per tile at tile size, into one sheet ring. Not a canvas
        // target: allocated at `columns * tile_w` by `rows * tile_h`, never in `force_base`, never
        // published into the programme's or the preview's ring.
        {
            let grid_requested = shared.multiview_grid.lock().clone();
            let grid_canvas = (video.base_width, video.base_height);
            let requested_shape = grid_requested.as_ref().and_then(|g| {
                g.sheet_size(grid_canvas)
                    .map(|size| (size, g.consumers.clamp(1, 4)))
            });
            // Shape changes (a new tile size, a new grid, the dock closing) recreate or retire the
            // ring. A rate change does not: the due gate reads the request.
            if requested_shape != applied_sheet {
                match (requested_shape, applied_sheet) {
                    (Some(((w, h), consumers)), previous) => {
                        let changed = previous != Some(((w, h), consumers));
                        if changed {
                            match compositor.enable_multiview_sheet(
                                (w, h),
                                ferrous_render::SharedPreviewFormat::Bgra8,
                                consumers as usize,
                            ) {
                                Ok(()) => {
                                    log::info!(
                                        "multiview sheet: {w}x{h} ({consumers} consumer), {} tiles",
                                        grid_requested.as_ref().map_or(0, |g| g.tiles.len())
                                    );
                                    sheet_last_serial = None;
                                    sheet_composes = 0;
                                    applied_sheet = Some(((w, h), consumers));
                                }
                                Err(error) => {
                                    log::warn!("multiview sheet unavailable: {error:#}");
                                    compositor.disable_multiview_sheet();
                                    // Remembered as applied: a compositor that cannot share a
                                    // texture will not start doing so next frame, and retrying
                                    // would log once per frame. A device rebuild clears the shape
                                    // (`applied_sheet = None`), which retries on the new device.
                                    applied_sheet = Some(((w, h), consumers));
                                    *shared.multiview_status.lock() = MultiviewStatus {
                                        reason: Some(format!(
                                            "the tile sheet cannot be allocated: {error:#}"
                                        )),
                                        ..Default::default()
                                    };
                                }
                            }
                        }
                    }
                    (None, Some(_)) => {
                        compositor.disable_multiview_sheet();
                        shared.multiview_sheet.lock().take();
                        *shared.multiview_status.lock() = MultiviewStatus::default();
                        applied_sheet = None;
                        sheet_composes = 0;
                        sheet_last_serial = None;
                        log::info!("multiview sheet: dock closed, ring off");
                    }
                    (None, None) => {}
                }
            }
            if let (Some(grid), Some(((sw, sh), _))) = (grid_requested.as_ref(), applied_sheet) {
                let max_fps = grid.max_fps.max(1);
                let due = frame_no.is_multiple_of(u64::from(fps.div_ceil(max_fps)));
                let ready = compositor.multiview_sheet_size() == Some((sw, sh));
                // "Displayed" only counts when the window can actually present the sheet: a shell
                // that claims otherwise would compose a sheet nobody can sample (the GPU budget's
                // idle rule), so the capability bit is part of the term.
                let displayed = shared.multiview_displayed.load(Ordering::Relaxed)
                    && shared.window_multiview_ready.load(Ordering::Relaxed);
                let sheet_due = multiview_sheet_due(
                    ready,
                    compositor.multiview_sheet_held(),
                    displayed,
                    compositor.multiview_sheet().is_some(),
                    due,
                );
                if sheet_due {
                    let outcome = compose_multiview_grid(
                        &scenes,
                        &mut cache,
                        &mut compositor,
                        grid,
                        (sw, sh),
                        &mut tile_serials,
                        &mut nest_warnings,
                    );
                    if let Some(preview) = outcome.preview {
                        let serial = preview.serial;
                        publish_shared_sheet(&shared, preview);
                        if sheet_last_serial != Some(serial) {
                            sheet_last_serial = Some(serial);
                            sheet_composes += 1;
                        }
                    }
                    let published = compositor.multiview_sheet();
                    *shared.multiview_status.lock() = MultiviewStatus {
                        active: true,
                        sheet: Some((sw, sh)),
                        requested_tiles: grid.tiles.len() as u32,
                        served_tiles: outcome.served,
                        drawn_tiles: compositor.multiview_sheet_drawn(),
                        composes: sheet_composes,
                        gpu_ms: compositor.last_multiview_sheet_gpu_ms(),
                        generation: published.as_ref().map(|p| p.generation),
                        serial: published.as_ref().map(|p| p.serial),
                        reason: outcome.reason,
                    };
                }
            }
            // The window's own copy of the picture, when the compositor draws on its device: the
            // slot the sheet last published, with no read-back and no copy. Filled outside the due
            // gate — a still sheet publishes nothing, and the texture it already published stays
            // the one the window samples.
            let fresh = window_sheet_slot(
                grid_requested.is_some(),
                compositor.window_multiview_sheet(),
                compositor.multiview_sheet().map_or(0, |p| p.serial),
            )
            .map(|(texture, generation, serial)| WindowPreview {
                texture,
                generation,
                serial,
            });
            {
                let mut slot = shared.window_multiview_sheet.lock();
                let same = match (slot.as_ref(), fresh.as_ref()) {
                    (None, None) => true,
                    (Some(old), Some(new)) => {
                        old.generation == new.generation && old.serial == new.serial
                    }
                    _ => false,
                };
                if !same {
                    *slot = fresh;
                }
            }
        }

        // Multiview: one scene at a time, so the cost stays at a few small renders a second.
        if shared.multiview.load(Ordering::Relaxed) {
            // On the GPU a tile is one small draw, and none at all while its scene stands still.
            let every = if compositor.draws_asides() { 50 } else { 100 };
            if last_multiview.elapsed() >= Duration::from_millis(every) && !scenes.scenes.is_empty()
            {
                last_multiview = Instant::now();
                let (n, idx) = (scenes.scenes.len(), multiview_next % scenes.scenes.len());
                multiview_next += 1;
                if compositor.draws_asides() {
                    shared.multiview_thumbs.lock().resize(n, None);
                    let gathered = scene_layers(
                        &scenes.scenes[idx],
                        Some(&scenes),
                        &mut cache,
                        &mut compositor,
                        0,
                        &mut Vec::new(),
                        &mut nest_warnings,
                        None,
                        &no_overrides,
                    );
                    compositor.compose_aside(
                        AsideKind::Thumb(idx as u32),
                        0,
                        &gathered.layers(),
                        &gathered.sprites(),
                        AsideSize::Width(360),
                    );
                } else {
                    let f = compose_nested(
                        &scenes.scenes[idx],
                        Some(&scenes),
                        &mut cache,
                        &mut compositor,
                        0,
                        &mut Vec::new(),
                        &mut nest_warnings,
                        &no_overrides,
                    );
                    let (w, h, rgba) = ferrous_render::preview_rgba(&f, 360);
                    serial += 1;
                    {
                        let mut t = shared.multiview_thumbs.lock();
                        t.resize(n, None);
                        t[idx] = Some(Arc::new(PreviewFrame {
                            width: w,
                            height: h,
                            rgba,
                            serial,
                        }));
                    }
                    shared.notify_frame();
                }
            }
        } else if !shared.multiview_thumbs.lock().is_empty() {
            shared.multiview_thumbs.lock().clear();
        }

        // A source projector or screenshot: the one item alone, placed at the top-left at its own
        // size (shrunk to fit if it's bigger than the canvas), then cut out of the canvas.
        let watch = *shared.source_watch.lock();
        if let Some(id) = watch {
            if last_source_view.elapsed() >= Duration::from_millis(33) {
                last_source_view = Instant::now();
                let item = scenes
                    .scenes
                    .iter()
                    .flat_map(|s| s.items.iter())
                    .find(|i| i.id == id);
                let canvas = (video.base_width, video.base_height);
                let size = match item.map(|i| &i.source) {
                    Some(SourceConfig::Scene { .. }) => canvas,
                    _ => cache.get(&id).map_or((0, 0), |c| c.size),
                };
                // Its size is known once it has been drawn: the first round draws it and shows
                // nothing, for a source that is in no picture yet.
                let known = size.0 > 0 && size.1 > 0;
                let (sw, sh) = if known { size } else { canvas };
                if let Some(item) = item {
                    let fit = (video.base_width as f32 / sw as f32)
                        .min(video.base_height as f32 / sh as f32)
                        .min(1.0);
                    let mut alone = item.clone();
                    alone.visible = true;
                    alone.transform = ferrous_core::Transform {
                        scale_x: fit,
                        scale_y: fit,
                        ..Default::default()
                    };
                    let scene = ferrous_core::Scene {
                        name: String::new(),
                        items: vec![alone],
                        vertical: Vec::new(),
                        transition: None,
                    };
                    if compositor.draws_asides() {
                        let gathered = scene_layers(
                            &scene,
                            Some(&scenes),
                            &mut cache,
                            &mut compositor,
                            0,
                            &mut Vec::new(),
                            &mut nest_warnings,
                            None,
                            &no_overrides,
                        );
                        if known {
                            // The canvas may be drawn smaller than it is laid out.
                            let drawn = compositor.size();
                            let cut = |v: u32, to: u32, base: u32| {
                                ((v as f32 * fit * to as f32 / base as f32).round() as u32).max(1)
                            };
                            compositor.compose_aside(
                                AsideKind::Watch,
                                id,
                                &gathered.layers(),
                                &gathered.sprites(),
                                AsideSize::Corner(
                                    cut(sw, drawn.0, canvas.0),
                                    cut(sh, drawn.1, canvas.1),
                                ),
                            );
                        }
                    } else {
                        let f = {
                            compose_nested(
                                &scene,
                                Some(&scenes),
                                &mut cache,
                                &mut compositor,
                                0,
                                &mut Vec::new(),
                                &mut nest_warnings,
                                &no_overrides,
                            )
                        };
                        let (w, h) = (
                            ((sw as f32 * fit).round() as u32).min(f.width),
                            ((sh as f32 * fit).round() as u32).min(f.height),
                        );
                        if known && !f.data.is_empty() && w > 0 && h > 0 {
                            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                            for y in 0..h as usize {
                                let row = &f.data[y * f.width as usize * 4..][..w as usize * 4];
                                for px in row.as_chunks::<4>().0.iter() {
                                    rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                                }
                            }
                            serial += 1;
                            *shared.source_view.lock() = Some(Arc::new(PreviewFrame {
                                width: w,
                                height: h,
                                rgba,
                                serial,
                            }));
                            shared.notify_frame();
                        }
                    }
                }
            }
        }

        laps.lap(4);

        if last_supervise.elapsed() >= Duration::from_millis(500) {
            last_supervise = Instant::now();
            if note_dead_link_encoders(&shared, last_supervise) {
                spawn_link_restart(&shared, &audio, &video, &ffmpeg_path);
            }
            if starved.step(compositor.encoder_skipped(), video.fps, last_supervise) {
                let message = starved_message(video.gpu_priority);
                log::warn!("{message}");
                let _ = shared.events.try_send(EngineEvent::Error(message));
            }
            // A capture on another GPU is only found out when its first frame can't be opened.
            if gpu_capture && !compositor.takes_gpu_frames() {
                gpu_capture = false;
                ferrous_capture::set_gpu_capture(false);
            }
            if gpu_link && !compositor.takes_gpu_frames() {
                gpu_link = false;
                ferrous_link::set_gpu_frames(None);
            }
            // C8/L9: a Link consumer that cannot read a shared picture clears the preference, which is
            // a request for pixels rather than the setting being switched off. Re-assert it once the
            // request has had its grace, so one CPU consumer cannot downgrade every hardware Link for
            // the session. `gpu_link` (the engine's own intent) is untouched by the clear.
            if let Some(luid) = link_gpu_watch.step(
                gpu_link,
                ferrous_link::gpu_frames_wanted(),
                compositor.adapter_luid(),
                Instant::now(),
            ) {
                ferrous_link::set_gpu_frames(Some(luid));
            }
            {
                let paths = ferrous_link::gpu_path::statuses();
                shared.status.lock().link_gpu =
                    link_gpu_state(gpu_link, compositor.adapter_luid(), &link_gpu_watch, &paths);
            }
            supervise(&shared, &audio);
            {
                let mut perf = shared.perf.lock();
                perf.clear();
                let mut pids: Vec<u32> = Vec::new();
                for (id, c) in cache.iter() {
                    let mut p = c.perf.clone();
                    p.pids = c.source.as_ref().map(|s| s.pids()).unwrap_or_default();
                    pids.extend(&p.pids);
                    perf.insert(*id, p);
                }
                {
                    let o = shared.outputs.lock();
                    pids.extend(
                        o.stream
                            .iter()
                            .chain(o.record.iter())
                            .chain(o.record_vertical.iter())
                            .map(|x| x.pid()),
                    );
                    pids.extend(
                        o.replay
                            .iter()
                            .chain(o.replay_vertical.iter())
                            .map(|(x, _)| x.pid()),
                    );
                    pids.extend(
                        o.extras
                            .iter()
                            .filter_map(|e| e.output.as_ref())
                            .map(|x| x.pid()),
                    );
                }
                shared.sysmon.set_watched(pids);
            }
            let mut info = shared.source_info.lock();
            info.clear();
            for (id, c) in &cache {
                // A source that is recovering (a restarted plugin host) reports through `status`, so
                // the UI shows "attempt N/5" instead of a dead source.
                let status = c.source.as_ref().and_then(|s| s.status());
                info.insert(
                    *id,
                    (
                        c.size,
                        c.error
                            .clone()
                            .or_else(|| c.filter_error.clone())
                            .or(status),
                    ),
                );
            }
        }

        // Fold this frame's per-source costs into smoothed readouts.
        for c in cache.values_mut() {
            let (s, comp, g, seen) = std::mem::take(&mut c.acc);
            let a = 0.08;
            c.perf.source_ms += (s - c.perf.source_ms) * a;
            c.perf.composite_ms += (comp - c.perf.composite_ms) * a;
            if g > 0.0 || c.perf.gpu_ms.is_some() {
                let prev = c.perf.gpu_ms.unwrap_or(g);
                c.perf.gpu_ms = Some(prev + (g - prev) * a);
            }
            if !seen {
                c.perf.source_ms *= 0.9;
                c.perf.composite_ms *= 0.9;
            }
        }
        laps.lap(5);
        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        {
            let mut ft = shared.frame_times.lock();
            if ft.len() == FRAME_HISTORY {
                ft.pop_front();
            }
            ft.push_back(FrameSample {
                interval_ms,
                work_ms: ms,
                stages_ms: laps.ms,
                gpu_ms: compositor.last_gpu_ms(),
            });
        }
        max_frame_ms = max_frame_ms.max(ms);
        render_ms_avg = render_ms_avg * 0.95 + ms * 0.05;
        // Pipeline counters: the work this frame queued (compose/filter/NV12 passes, canvas copies,
        // read-backs, encoder submits) plus the encoder threads' latest stats. Pulled even when the
        // perf log is off, so the status/bench snapshot stays current; it allocates nothing.
        let mut pipe = compositor.take_pipeline_counters();
        let (main_pass, main_yuv) = compositor.take_perf_ms();
        let main_total = compositor.take_perf_total_ms();
        let main_segs = compositor.take_perf_segments_ms();
        let main_preview = compositor.take_preview_perf_ms();
        let (vert_pass, vert_yuv, vert_total, vert_segs, vpipe) = match vertical.as_mut() {
            Some((_, vr)) => {
                let (pass, yuv) = vr.take_perf_ms();
                (
                    pass,
                    yuv,
                    vr.take_perf_total_ms(),
                    vr.take_perf_segments_ms(),
                    vr.take_pipeline_counters(),
                )
            }
            None => (None, None, None, None, PipelineCounters::default()),
        };
        // The segment spans, summed across both canvases like `compose total` (a canvas that
        // reported nothing contributes nothing).
        let mut segs = [None::<f32>; SEGMENTS];
        for src in [main_segs, vert_segs].into_iter().flatten() {
            for (i, v) in src.into_iter().enumerate() {
                segs[i] = Some(segs[i].unwrap_or(0.0) + v);
            }
        }
        // Both canvases submit their own compose work: sum the two submission timings (a canvas
        // without one contributes nothing; `None` only when neither has it).
        let compose_total = match (main_total, vert_total) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
        // The app shell's UI-pass samples (0 when the shell does not report; the Qt shell). Always
        // swapped so a stats consumer without the perf log cannot leave them accumulating.
        let ui_us = shared.ui_gpu_us.swap(0, Ordering::Relaxed);
        let ui_samples = shared.ui_gpu_samples.swap(0, Ordering::Relaxed);
        // Add the vertical compositor's work. Its gauges are summed, not replaced: both canvases
        // hold their own encoder slots and NV12 pools.
        pipe.add_work(&vpipe);
        pipe.encoder_sessions += vpipe.encoder_sessions;
        pipe.encoder_groups += vpipe.encoder_groups;
        pipe.encoder_consumers += vpipe.encoder_consumers;
        pipe.vram_encoder_bytes += vpipe.vram_encoder_bytes;
        pipe.vram_nv12_bytes += vpipe.vram_nv12_bytes;
        pipe.vram_spare_bytes += vpipe.vram_spare_bytes;
        pipe.vram_canvas_bytes += vpipe.vram_canvas_bytes;
        pipe.vram_cache_bytes += vpipe.vram_cache_bytes;
        pipe.vram_bytes += vpipe.vram_bytes;
        // #25: the read-back slots are host-visible, kept out of the VRAM gauge, so they are summed
        // here instead of inside it. Each live canvas owns at most its two slots.
        pipe.host_readback_bytes += vpipe.host_readback_bytes;
        pipe.host_readback_slots += vpipe.host_readback_slots;
        // R11: the program ring's own accounting for this frame (the gate's answer, and the two
        // publication facts behind it). Loop-counted, not compositor-counted: the rate gate and the
        // still-scene gate are the loop's decisions (see `ring_frame` and `static_scene`).
        pipe.compose_skips += u64::from(program_ring_skip);
        pipe.ring_publishes += u64::from(ring_now.published);
        pipe.ring_gated += u64::from(ring_now.gated);
        pipe_total += pipe;
        pipe_frames += 1;
        gpu_busy.frame(
            ui_samples > 0,
            ui_us as f32 / 1000.0,
            compose_total,
            [main_pass, vert_pass, main_yuv, vert_yuv],
        );
        if let Some(p) = &mut perf_log {
            p.gpu_passes([
                main_pass,
                vert_pass,
                compose_total,
                main_yuv,
                vert_yuv,
                main_preview,
            ]);
            p.gpu_segments(segs);
            p.ui(ui_us, ui_samples);
            p.pipeline(pipe);
            p.frame(interval_ms, ms, laps.ms, compositor.gpu_wait_ms(), lagged);
        }
        let (in_a_row, total) = compositor.gpu_stalls();
        if total != stalls_seen {
            stalls_seen = total;
            // Once when it starts, and again when it looks like more than a hiccup.
            if in_a_row == 1 || in_a_row == 3 {
                let msg = if in_a_row == 1 {
                    "The GPU didn't finish a frame in time and the frame was dropped. If this repeats, update your graphics driver."
                } else {
                    "The GPU has stopped answering. Streaming and recording are getting black frames: restart Ferrous Studio, and update your graphics driver if it happens again."
                };
                let _ = shared.events.try_send(EngineEvent::Error(msg.into()));
            }
        }
        // M2 stage 1: count the frame, fire the debug hook (which records the loss before it returns)
        // and publish any loss before another device call. On a loss the rest of this frame is skipped;
        // the next iteration is held at the top of the loop.
        if let Some(report) = loss_guard.end_frame(&compositor) {
            publish_device_loss(&shared, report);
            continue;
        }
        fps_window.1 += 1;
        if fps_window.0.elapsed() >= Duration::from_secs(1) {
            let mut st = shared.status.lock();
            st.fps = fps_window.1 as f32 / fps_window.0.elapsed().as_secs_f32();
            st.render_ms = render_ms_avg;
            st.lagged_frames = lagged;
            st.max_frame_ms = max_frame_ms;
            st.gpu_ms = compositor.last_gpu_ms();
            st.gpu_busy_ms_per_s =
                gpu_busy.take(want_gpu_timestamps, fps_window.0.elapsed().as_secs_f32());
            st.preview_gpu_ms = compositor.last_side_gpu_ms();
            st.gpu_wait_ms = compositor.gpu_wait_ms();
            st.gpu_stalls = total;
            st.pipeline = pipe_total;
            st.pipeline_frames = pipe_frames;
            max_frame_ms = 0.0;
            fps_window = (Instant::now(), 0);
        }
    }
    // The loop that produced the window's pictures has stopped. Say so before anything else here:
    // the shell must fall back (a re-spawned thread publishes new pictures with a new generation; a
    // CPU renderer uploads frames) instead of sampling the texture this thread drew last. Safe while
    // a frame is in flight — the shell holds its own handle; see `Shared::clear_window_previews`.
    shared.clear_window_previews();
    // R7: this loop is exiting (a settings re-init or shutdown). Hand its device to the render thread
    // that replaces it so a video change that only needs new textures does not create another D3D12
    // device. A lost device hands over nothing, and `apply_settings` clears the slot when the change
    // wants a different device.
    let handoff = compositor.device_handoff();
    log::info!(
        "render thread stopped on device serial {} ({})",
        compositor.device_serial(),
        if handoff.is_some() {
            "device handed to the next loop"
        } else {
            "no reuse (CPU, window device or lost)"
        }
    );
    *shared.render_handoff.lock() = handoff;
}

/// Records a GPU device loss in the status and raises the one event for it (the `GpuReset` of the
/// design; a typed `EngineEvent` variant arrives with the FFI in stage 4). Touches no GPU state.
fn publish_device_loss(shared: &Shared, report: ferrous_render::LossReport) {
    log::error!("GPU device lost ({:?}): {}", report.kind, report.detail);
    let msg = if report.forced {
        format!(
            "Test: the GPU device was destroyed on purpose (FERROUS_FORCE_DEVICE_LOSS). {}",
            report.detail
        )
    } else {
        format!(
            "The GPU device was lost ({}). Rebuilding the GPU compositor.",
            report.detail
        )
    };
    {
        let mut st = shared.status.lock();
        st.gpu_device_lost = true;
        st.gpu_recovering = true;
        st.gpu_loss_reason = Some(report.detail);
    }
    // A transition's scratch pictures and its stinger decoder died with the device. Drop the mix
    // instead of carrying a half-faded picture into the new compositor (`DESIGN-TRANSITIONS.md` §8).
    shared.transition_abort.store(true, Ordering::Relaxed);
    shared.transition_aborted.store(true, Ordering::Relaxed);
    // The preview textures lived on that device: nothing can sample them again, so the shell is told
    // now — the rebuild that replaces them may be deferred by the retry policy.
    shared.clear_window_previews();
    let _ = shared.events.try_send(EngineEvent::Error(msg));
}

/// What a rebuild is told about the new compositor, and what the loop keeps from it.
struct CompositorProbe {
    gpu_capture: bool,
    gpu_link: bool,
    on_gpu: bool,
}

/// The questions asked of a compositor once it exists: what it is, whether it can share a preview,
/// whether captures and Link may keep frames on its GPU, whether encoders may take NV12 from it. Run at
/// start and again after every rebuild, because a new adapter can answer differently.
fn probe_compositor(
    shared: &Shared,
    video: &ferrous_core::VideoSettings,
    compositor: &mut Renderer,
) -> CompositorProbe {
    let renderer = compositor.describe();
    log::info!("renderer: {renderer}");
    shared.status.lock().renderer = renderer;
    let shared_support = match compositor.shared_preview_supported() {
        Ok(()) => SharedPreviewSupport {
            supported: true,
            reason: None,
        },
        Err(reason) => {
            log::info!("shared preview unavailable: {reason}");
            SharedPreviewSupport {
                supported: false,
                reason: Some(reason),
            }
        }
    };
    // Studio mode can show a pane exactly when the renderer can host a shareable ring. It is read
    // on the UI thread (the FFI's `available` bit), so it is an atomic, not a lock.
    shared
        .studio_preview_ring
        .store(shared_support.supported, Ordering::Relaxed);
    // The multiview sheet can reach the window only when the compositor draws on the window's
    // device: its published slot *is* a texture the window samples, so nothing is read back. On a
    // device of its own the sheet still works for D3D12 consumers (the Qt item), but the classic
    // shell has no texture to draw and keeps its programme picture (`MULTIVIEW-DESIGN.md` 10.7).
    shared.window_multiview_ready.store(
        compositor.on_window_device() && shared_support.supported,
        Ordering::Relaxed,
    );
    *shared.shared_preview_support.lock() = shared_support;
    // Windows capture keeps frames on the GPU whenever this compositor can draw them (a DX12
    // compositor on the capture's GPU); otherwise captures make CPU frames only, not both.
    let gpu_capture = compositor.takes_gpu_frames();
    ferrous_capture::set_gpu_capture(gpu_capture);
    // Link pictures stay on the GPU when asked for and this compositor can draw shared textures.
    let gpu_link = video.gpu_link_frames && gpu_capture;
    ferrous_link::set_gpu_frames(if gpu_link {
        compositor.adapter_luid()
    } else {
        None
    });
    let on_gpu = compositor.is_gpu();
    ferrous_output::set_gpu_nv12(on_gpu);
    compositor.set_nv12(on_gpu);
    CompositorProbe {
        gpu_capture,
        gpu_link,
        on_gpu,
    }
}

/// The loss records of the program compositor and, when there is one, the vertical compositor.
fn device_healths(
    compositor: &Renderer,
    vertical: &Option<((u32, u32), Renderer)>,
) -> Vec<Arc<ferrous_render::DeviceHealth>> {
    compositor
        .device_health()
        .into_iter()
        .chain(vertical.iter().filter_map(|(_, vr)| vr.device_health()))
        .collect()
}

/// Replaces both compositors after a device loss (a loss on either rebuilds both, so one epoch means
/// everything opened from the old devices is dead). The old ones are dropped first, which retires the
/// shared-preview ring into the process-wide keeper and releases the device-bound state (shared
/// textures, fences, read-back caches, encoder groups, NVENC sessions); nothing waits on a consumer's
/// lease. Returns why the GPU could not be used, when it could not.
fn rebuild_compositors(
    shared: &Shared,
    compositor: &mut Renderer,
    vertical: &mut Option<((u32, u32), Renderer)>,
    prefer_gpu: bool,
) -> Option<String> {
    // A gesture's transient placement was made for a picture the old device drew: the gesture is
    // gone with the rebuild, so drop it rather than let it survive into the new compositor.
    clear_drag_overrides(&shared.overrides);
    // The published preview holds a lease on the old generation's ring. That ring is about to be
    // retired and the device it lives on is dead, so nothing may still be pinning it when it gets
    // there: drop the publication first. A consumer that acquired the generation keeps its own lease
    // (and the ring with it) until it releases; only the engine's hold goes.
    *shared.shared_preview.lock() = [None, None, None];
    // Every ring dies with the device: the next frame re-enables every requested target (the
    // program/preview ones on the main compositor, the vertical one on the vertical renderer)
    // under the new epoch, and until then nothing may claim a studio preview can be shown.
    shared.studio_preview_ring.store(false, Ordering::Relaxed);
    // No window picture survives the swap: the program and vertical preview textures belong to the
    // compositor being dropped and the sheet ring goes with it, so the shell must see "none" until
    // the rebuilt compositor publishes (see `Shared::clear_window_previews`).
    shared.clear_window_previews();
    shared
        .window_multiview_ready
        .store(false, Ordering::Relaxed);
    // The shell's own device is dead too when the compositor drew on it: stop lending it.
    if compositor.uses_window_device() {
        ferrous_render::share_window_device(None);
    }
    let (w, h) = compositor.base_size();
    let mut phases = RebuildPhases::start();
    // A destroyed or lost wgpu device frees nothing until it is polled once more, and the old
    // compositor is the last thing that can poll it. Do that before it is dropped (a lent window
    // device is left alone).
    let main_teardown = compositor.teardown_after_loss();
    let vertical_teardown = vertical
        .as_ref()
        .and_then(|(_, vr)| vr.teardown_after_loss());
    phases.mark("after teardown poll");
    drop(std::mem::replace(compositor, Renderer::new(w, h, false).0));
    if let Some((size, vr)) = vertical.as_mut() {
        drop(std::mem::replace(
            vr,
            Renderer::new(size.0, size.1, false).0,
        ));
    }
    phases.mark("after old compositors dropped");
    // Rings nobody holds are gone now; the ones listed are held by a consumer's lease.
    let kept = ferrous_render::prune_retired_shared_rings();
    phases.mark("after retired rings pruned");
    rebuild_trace(&format!(
        "GPU rebuild retire: {} retired shared ring(s) kept {:?}; device teardown: main {:?}, vertical {:?}",
        kept.len(),
        kept,
        main_teardown,
        vertical_teardown
    ));
    let (new, gpu_error) = Renderer::new(w, h, prefer_gpu);
    *compositor = new;
    if let Some((size, vr)) = vertical.as_mut() {
        // R7 follow-up: after a loss the vertical canvas joins the **new** program device too, so a
        // rebuild leaves the same one-device shape a start does.
        *vr = compositor
            .new_sharing(size.0, size.1)
            .unwrap_or_else(|| Renderer::new(size.0, size.1, prefer_gpu).0);
    }
    phases.mark("after new compositors created");
    phases.finish();
    gpu_error
}

/// Asks a restarted output for an IDR (M2 stage 3, M3's restarts).
///
/// The contract is on the *new* output. A stopped or failed [`Output`] reports `NotRunning` and calls
/// nothing (its session died with the device, so there is nothing to ask), and the restart never asks
/// it: it starts a new output first, which is running as soon as it exists, and asks that one. A
/// zero-copy output forwards the request to its session's encoder (`Requested`), so a restart that
/// joined a session already mid-GOP still opens on an IDR; an FFmpeg-process output starts a fresh
/// encoder whose first picture is an IDR already (`RestartRequired`, nothing to do).
pub fn force_restart_idr(out: &Output) -> ferrous_output::KeyframeOutcome {
    if out.encoded() {
        out.request_keyframe()
    } else {
        ferrous_output::KeyframeOutcome::RestartRequired
    }
}

/// One line of the rebuild's resource trace: always in the log, and on stderr when
/// `FERROUS_REBUILD_TRACE` is set (the device-loss probe sets it, so its output carries the phases).
fn rebuild_trace(line: &str) {
    log::info!("{line}");
    if std::env::var_os("FERROUS_REBUILD_TRACE").is_some_and(|v| !v.is_empty() && v != "0") {
        eprintln!("{line}");
    }
}

/// Handles, threads and dedicated VRAM around each phase of a rebuild, so the phase that leaves
/// resources behind shows up in the numbers instead of being guessed (`rebuild_trace`). One DXGI
/// factory per reading, on a path that runs once per device loss.
struct RebuildPhases {
    last: Option<ferrous_render::ProcessUsage>,
    first: Option<ferrous_render::ProcessUsage>,
}

impl RebuildPhases {
    fn start() -> Self {
        let now = ferrous_render::process_usage();
        if let Some(u) = now {
            rebuild_trace(&format!(
                "GPU rebuild resources, before teardown: {u} (experiments: '{}')",
                ferrous_render::rebuild_experiments()
            ));
        }
        Self {
            last: now,
            first: now,
        }
    }

    fn mark(&mut self, phase: &str) {
        let Some(now) = ferrous_render::process_usage() else {
            return;
        };
        if let Some(prev) = self.last {
            let (h, t, v) = now.since(&prev);
            rebuild_trace(&format!(
                "GPU rebuild resources, {phase}: {now} (phase {h:+} handles, {t:+} threads, {v:+.1} MB)"
            ));
        }
        self.last = Some(now);
    }

    fn finish(&self) {
        if let (Some(first), Some(last)) = (self.first, self.last) {
            let (h, t, v) = last.since(&first);
            rebuild_trace(&format!(
                "GPU rebuild resources, whole rebuild: {h:+} handles, {t:+} threads, {v:+.1} MB (this is what the old device freed minus what the new one took)"
            ));
        }
    }
}

/// What a rebuild did to the running outputs, for the status and the event.
struct RebuildOutputs {
    /// Time since the last picture reached the outputs: what the FFmpeg-process outputs missed.
    gap: Duration,
    /// In-process encoder outputs failed into M3's restart.
    restarted: u32,
    /// Copies of the last picture the FFmpeg-process outputs were given for the gap.
    repeated: u32,
}

/// The rebuild is finished: bumps the epoch in the status and raises the one event for it (the
/// `GpuRecovered { cpu_fallback }` of the design).
fn publish_gpu_recovered(
    shared: &Shared,
    epoch: u64,
    took: Duration,
    cpu_fallback: bool,
    gpu_error: Option<String>,
    outputs: RebuildOutputs,
) {
    {
        let mut st = shared.status.lock();
        st.gpu_epoch = epoch;
        st.gpu_resets += 1;
        st.gpu_device_lost = false;
        st.gpu_recovering = false;
        st.gpu_cpu_fallback = cpu_fallback;
        st.gpu_gap_ms = u64::try_from(outputs.gap.as_millis()).unwrap_or(u64::MAX);
        st.gpu_outputs_restarted = outputs.restarted;
        st.gpu_frames_repeated = outputs.repeated;
    }
    log::info!(
        "GPU compositor rebuilt in {} ms: epoch {epoch}, cpu_fallback={cpu_fallback}, picture gap {} ms, {} output(s) restarting, {} frame(s) repeated",
        took.as_millis(),
        outputs.gap.as_millis(),
        outputs.restarted,
        outputs.repeated
    );
    let event = if cpu_fallback {
        let why = gpu_error.map_or_else(
            || "the GPU keeps being lost".to_string(),
            |e| format!("the GPU could not be created again: {e}"),
        );
        EngineEvent::Error(format!(
            "Ferrous Studio is using the CPU compositor now ({why}). Restart it and update your graphics driver to get the GPU back."
        ))
    } else {
        EngineEvent::Info(format!(
            "The GPU compositor was rebuilt in {} ms ({} output(s) restarting, {} frame(s) repeated).",
            took.as_millis(),
            outputs.restarted,
            outputs.repeated
        ))
    };
    let _ = shared.events.try_send(event);
}

struct ActiveLink {
    cfg: ferrous_core::LinkOutputSettings,
    sender: Arc<ferrous_link::LinkSender>,
    /// The shared GPU encoder consumer this link drains, when its Hardware codec runs in process.
    /// (Held only for its Drop: releasing it detaches the consumer.)
    _encoder_lease: Option<EncoderLease>,
    /// Link frames per second and the canvas rate they are sampled from. The push is driven by
    /// `frame_no`, not wall-clock elapsed time, so a slow tick cannot silently skip a 16.7 ms slot.
    fps: u32,
    canvas_fps: u32,
    last_due: u64,
    audio_stop: Arc<AtomicBool>,
}

impl Drop for ActiveLink {
    fn drop(&mut self) {
        self.audio_stop.store(true, Ordering::Relaxed);
    }
}

/// Shuts senders down completely, so a restarted link gets its own port back. Each link's audio thread
/// holds a reference to its sender and lets go within ~100 ms of being told to stop; starting the new
/// sender before that found the port still taken and moved to the next one, so receivers had to be
/// pointed at a new port after every settings change.
fn stop_links(old: Vec<ActiveLink>) {
    let deadline = Instant::now() + Duration::from_millis(500);
    for l in old {
        let sender = l.sender.clone();
        drop(l); // signals its audio thread to stop
        while Arc::strong_count(&sender) > 1 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        drop(sender); // the last reference: closes the listener and records the port as just released
    }
}

/// A Link's resolved frame rate: its own setting capped to the canvas rate, and 0 means "the canvas".
fn link_fps(cfg: &ferrous_core::LinkOutputSettings, v: &ferrous_core::VideoSettings) -> u32 {
    if cfg.fps == 0 {
        v.fps
    } else {
        cfg.fps.min(v.fps)
    }
}

/// A Link's resolved wire size: 0 = the canvas, and both axes made even for the encoders.
fn link_size(
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
) -> (u32, u32) {
    if cfg.width == 0 || cfg.height == 0 {
        (v.base_width, v.base_height)
    } else {
        (cfg.width & !1, cfg.height & !1)
    }
}

/// The sender config a Link's settings describe at start. The engine may later change
/// `external_stream` (a GPU-encoded Hardware link); that is the engine's choice, not a setting, so a
/// hot apply keeps the live value.
fn link_sender_config(
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> ferrous_link::sender::SenderConfig {
    let (width, height) = link_size(cfg, v);
    ferrous_link::sender::SenderConfig {
        name: cfg.name.clone(),
        codec: cfg.codec.clone(),
        width,
        height,
        fps: link_fps(cfg, v),
        port: cfg.port,
        pin: cfg.pin.clone(),
        audio: cfg.audio,
        ffmpeg: ffmpeg.to_path_buf(),
        external_stream: false,
    }
}

/// One Link's mixer feed: a track subscription pumped into the sender until `stop` is set. Returning
/// the flag is what lets a live audio on/off start and end the feed (AUDIT-LINK-FULL L14).
fn spawn_link_audio_feed(
    audio: &AudioEngine,
    sender: &Arc<ferrous_link::LinkSender>,
    track: usize,
) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let rx = audio.subscribe_track(track);
    let (s, st) = (sender.clone(), stop.clone());
    thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
                s.push_audio(&chunk);
            }
        }
    });
    stop
}

/// Starts one Ferrous Link output (its sender, in-process GPU encoder when it can, and audio feed).
/// Waits for the render thread when it asks for a GPU encoder, so it must not run on that thread.
fn start_active_link(
    shared: &Shared,
    audio: &AudioEngine,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
    cfg: &ferrous_core::LinkOutputSettings,
) -> Option<ActiveLink> {
    let fps = link_fps(cfg, v);
    let sc = link_sender_config(cfg, v, ffmpeg);
    match start_link_sender(shared, sc, cfg, v) {
        Ok((sender, encoder_lease)) => {
            let sender = Arc::new(sender);
            let audio_stop = if cfg.audio {
                spawn_link_audio_feed(audio, &sender, cfg.audio_track)
            } else {
                Arc::new(AtomicBool::new(false))
            };
            let _ = shared.events.try_send(EngineEvent::Info(format!(
                "Ferrous Link \"{}\" ready on port {}",
                cfg.name, sender.port
            )));
            Some(ActiveLink {
                cfg: cfg.clone(),
                sender,
                _encoder_lease: encoder_lease,
                fps: fps.max(1),
                canvas_fps: v.fps.max(1),
                last_due: u64::MAX,
                audio_stop,
            })
        }
        Err(e) => {
            let _ = shared.events.try_send(EngineEvent::Error(format!(
                "Ferrous Link \"{}\" failed: {e}",
                cfg.name
            )));
            None
        }
    }
}

/// The fields the engine owns that a [`ferrous_link::sender::SenderConfig`] cannot carry: the target
/// scene/source (the push path and the GPU-encoder choice are built from it), the mixer track
/// subscription, and the resolved frame rate the cadence uses. A change to any of them restarts the
/// Link; everything else is the sender's own diff.
fn link_rebuild_reason(
    link: &ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    fps: u32,
) -> Option<&'static str> {
    if link.cfg.target != cfg.target {
        return Some(
            "the target scene/source is fixed when the Link starts (and decides whether the GPU \
             encoder can be used)",
        );
    }
    if link.cfg.audio_track != cfg.audio_track {
        return Some("the mixer track subscription is created when the Link starts");
    }
    if link.fps != fps.max(1) {
        return Some(
            "the resolved frame rate changed; the receiver's frame period comes from the Hello",
        );
    }
    None
}

/// Applies a new settings value to one **running** Link (AUDIT-LINK-FULL L14).
///
/// `None` means it was absorbed in place: the sender keeps every receiver connected (quality and
/// audio are hot), and the engine's own per-frame bookkeeping is updated. `Some(reason)` means this
/// Link must be stopped and started again; `reason` names the first field that cannot change under
/// live receivers and is what the caller logs.
fn apply_link_settings(
    link: &mut ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> Option<String> {
    let fps = link_fps(cfg, v);
    if let Some(reason) = link_rebuild_reason(link, cfg, fps) {
        return Some(reason.to_string());
    }
    // Start from what the live sender is actually running (the engine chose `external_stream` for a
    // GPU-encoded Hardware link) and overlay only the settings fields.
    let mut next = link.sender.config();
    next.name = cfg.name.clone();
    next.codec = cfg.codec.clone();
    let (width, height) = link_size(cfg, v);
    next.width = width;
    next.height = height;
    next.fps = fps;
    next.port = cfg.port;
    next.pin = cfg.pin.clone();
    next.audio = cfg.audio;
    next.ffmpeg = ffmpeg.to_path_buf();
    let report = link.sender.apply(&next);
    if report.needs_rebuild() {
        return Some(report.summary());
    }
    link.cfg = cfg.clone();
    link.fps = fps.max(1);
    link.canvas_fps = v.fps.max(1);
    // The cadence changed meaning: push on the next frame rather than waiting for a due tick that may
    // already have passed.
    link.last_due = u64::MAX;
    None
}

/// The engine half of a hot audio on/off (L14): the sender's gate is already updated by
/// [`apply_link_settings`], but a feed has to exist for anything to arrive. Off stops the pump; on
/// starts a subscription to the same track (`audio_track` itself is a rebuild).
fn hot_apply_link_audio(
    audio: &AudioEngine,
    link: &mut ActiveLink,
    cfg: &ferrous_core::LinkOutputSettings,
    was_audio: bool,
) {
    if was_audio == cfg.audio {
        return;
    }
    if cfg.audio {
        link.audio_stop = spawn_link_audio_feed(audio, &link.sender, cfg.audio_track);
    } else {
        link.audio_stop.store(true, Ordering::Relaxed);
        // A fresh flag so a later enable starts clean; the old feed only watches the old one.
        link.audio_stop = Arc::new(AtomicBool::new(true));
    }
}

/// Starts/stops Ferrous Link outputs to match the settings.
///
/// A settings apply pairs each configured Link with the sender that was running it and calls
/// [`ferrous_link::sender::LinkSender::apply`]: a quality or audio change is absorbed in place and
/// **no receiver reconnects**. Only a Link whose diff names a session fact (codec, size, fps, port,
/// PIN, name, encoder source) or an engine-owned field ([`link_rebuild_reason`]) is stopped and
/// started again. `force_restart` keeps the old behaviour for a replaced render/audio pipeline: every
/// sender is rebuilt on the new one.
fn sync_links(shared: &Shared, audio: &AudioEngine, settings: &Settings, force_restart: bool) {
    let ffmpeg = ferrous_encode::ffmpeg::locate(&settings.ffmpeg_path);
    let enabled: Vec<&ferrous_core::LinkOutputSettings> =
        settings.links.iter().filter(|l| l.enabled).collect();
    // Take the running senders out of the shared list (the render thread must not hold it while a
    // start waits for it). Old links that no configured Link claims are stopped below.
    let mut old = std::mem::take(&mut *shared.links.lock()).into_iter();
    let mut slots: Vec<Option<ActiveLink>> = (0..enabled.len()).map(|_| None).collect();
    let mut to_stop: Vec<ActiveLink> = Vec::new();
    let mut to_start: Vec<(usize, ferrous_core::LinkOutputSettings)> = Vec::new();
    for (i, cfg) in enabled.iter().enumerate() {
        let Some(mut link) = old.next() else {
            to_start.push((i, (*cfg).clone()));
            continue;
        };
        let reason = if force_restart {
            Some("the render/audio pipeline was replaced".to_string())
        } else {
            let was_audio = link.cfg.audio;
            let reason = apply_link_settings(&mut link, cfg, &settings.video, &ffmpeg);
            if reason.is_none() {
                hot_apply_link_audio(audio, &mut link, cfg, was_audio);
            }
            reason
        };
        match reason {
            None => slots[i] = Some(link),
            Some(reason) => {
                // The sender logged any of its own fields (a codec change, and so on); this names the
                // Link and covers the fields only the engine can see (target, track, resolved fps).
                log::warn!(
                    "Ferrous Link \"{}\": restarting the sender ({reason}), so its receivers reconnect",
                    cfg.name
                );
                to_stop.push(link);
                to_start.push((i, (*cfg).clone()));
            }
        }
    }
    // A Link that was removed or disabled is stopped too.
    to_stop.extend(old);
    // Stop and start outside the lock: a stop waits for the audio feed (up to 500 ms) and a start may
    // wait for the render thread.
    stop_links(to_stop);
    for (i, cfg) in to_start {
        if let Some(link) = start_active_link(shared, audio, &settings.video, &ffmpeg, &cfg) {
            slots[i] = Some(link);
        }
    }
    *shared.links.lock() = slots.into_iter().flatten().collect();
}

/// After a device rebuild: restarts the Link senders whose encoder ran in process (their session died
/// with the old device) on the same settings and port, leaving FFmpeg-encoded links alone. The new
/// sender asks the render thread for a session on the new compositor, so a CPU fallback degrades to
/// the FFmpeg encoder exactly as a Link started on the CPU compositor does. Returns how many links
/// were restarted.
fn restart_gpu_links(
    shared: &Shared,
    audio: &AudioEngine,
    v: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) -> usize {
    let gpu: Vec<ActiveLink> = {
        let mut links = shared.links.lock();
        let (gpu, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut *links)
            .into_iter()
            .partition(|l| l._encoder_lease.is_some());
        *links = keep;
        gpu
    };
    if gpu.is_empty() {
        return 0;
    }
    let cfgs: Vec<_> = gpu.iter().map(|l| l.cfg.clone()).collect();
    stop_links(gpu);
    let started: Vec<ActiveLink> = cfgs
        .iter()
        .filter_map(|cfg| start_active_link(shared, audio, v, ffmpeg, cfg))
        .collect();
    let n = started.len();
    shared.links.lock().extend(started);
    n
}

/// Runs [`restart_gpu_links`] on a helper thread (it waits for the render thread, which called this).
/// One at a time: a second rebuild while one runs makes it go round once more.
fn spawn_link_restart(
    shared: &Arc<Shared>,
    audio: &Arc<AudioEngine>,
    video: &ferrous_core::VideoSettings,
    ffmpeg: &Path,
) {
    if shared.links_busy.swap(true, Ordering::AcqRel) {
        shared.links_again.store(true, Ordering::Release);
        return;
    }
    let (shared_t, audio, video, ffmpeg) = (
        shared.clone(),
        audio.clone(),
        video.clone(),
        ffmpeg.to_path_buf(),
    );
    let spawned = thread::Builder::new()
        .name("link-restart".into())
        .spawn(move || {
            loop {
                if restart_gpu_links(&shared_t, &audio, &video, &ffmpeg) > 0 {
                    shared_t.link_keyframe_due.store(true, Ordering::Relaxed);
                }
                if !shared_t.links_again.swap(false, Ordering::AcqRel) {
                    break;
                }
            }
            shared_t.links_busy.store(false, Ordering::Release);
        });
    if let Err(e) = spawned {
        shared.links_busy.store(false, Ordering::Release);
        log::warn!("link restart thread: {e}");
    }
}

/// Which encoders ended on their own while a Link was using them.
///
/// The first time may be the graphics card being reset, so the Link simply starts again. Twice in
/// a minute means this encoder does not work here: Links then use FFmpeg until the app restarts.
#[derive(Default)]
struct LinkEncoderFailures(HashMap<String, (Instant, bool)>);

impl LinkEncoderFailures {
    const SOON: Duration = Duration::from_secs(60);

    /// Notes a failure; `true` when the encoder is now given up on.
    fn note(&mut self, encoder: &str, now: Instant) -> bool {
        let entry = self.0.get_mut(encoder);
        let off = entry.is_some_and(|(at, off)| {
            *off |= now.duration_since(*at) < Self::SOON;
            *at = now;
            *off
        });
        self.0.insert(encoder.to_owned(), (now, off));
        off
    }

    fn given_up(&self, encoder: &str) -> bool {
        self.0.get(encoder).is_some_and(|(_, off)| *off)
    }
}

/// Finds Links whose in-process encoder ended although nobody stopped it, and notes it. `true` when
/// there was one, so the Links on such encoders have to be started again.
fn note_dead_link_encoders(shared: &Shared, now: Instant) -> bool {
    let dead: Vec<(String, String)> = shared
        .links
        .lock()
        .iter()
        .filter(|l| {
            l._encoder_lease.as_ref().is_some_and(|lease| {
                let ended =
                    lease.done.load(Ordering::Acquire) && !lease.stop.load(Ordering::Relaxed);
                // Marked as stopped, so it is noted once however long the restart takes.
                lease.stop.store(
                    ended || lease.stop.load(Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                ended
            })
        })
        .filter_map(|l| match &l.cfg.codec {
            ferrous_core::LinkCodec::Hardware { encoder, .. } => {
                Some((l.cfg.name.trim().to_owned(), encoder.clone()))
            }
            _ => None,
        })
        .collect();
    for (name, encoder) in &dead {
        let off = shared.link_encoder_failures.lock().note(encoder, now);
        log::warn!(
            "Ferrous Link \"{name}\": the built-in {encoder} encoder stopped; starting it again{}",
            if off { " with FFmpeg" } else { "" }
        );
        if off {
            let _ = shared.events.try_send(EngineEvent::Info(format!(
                "Ferrous Link \"{name}\" now encodes with FFmpeg: the built-in encoder stopped twice"
            )));
        }
    }
    !dead.is_empty()
}

/// Notices when a game leaves the encoders so little of the graphics card that pictures go missing.
#[derive(Default)]
struct StarvedWatch {
    skipped: u64,
    since: Option<Instant>,
    /// Checks in a row that were bad.
    bad: u32,
    said: Option<Instant>,
}

impl StarvedWatch {
    const EVERY: Duration = Duration::from_secs(5);
    const AGAIN: Duration = Duration::from_secs(15 * 60);

    /// `skipped` is the running total. `true` when it is time to tell the user: more than one
    /// picture in twenty missing for ten seconds, and not told within the last quarter of an hour.
    fn step(&mut self, skipped: u64, fps: u32, now: Instant) -> bool {
        let Some(since) = self.since else {
            (self.since, self.skipped) = (Some(now), skipped);
            return false;
        };
        let secs = now.duration_since(since);
        if secs < Self::EVERY {
            return false;
        }
        // A session that ended takes its count with it.
        let missing = skipped.saturating_sub(self.skipped) as f32 / secs.as_secs_f32();
        (self.since, self.skipped) = (Some(now), skipped);
        self.bad = if missing > fps as f32 / 20.0 {
            self.bad + 1
        } else {
            0
        };
        let tell = self.bad >= 2 && self.said.is_none_or(|at| now - at >= Self::AGAIN);
        if tell {
            self.said = Some(now);
        }
        tell
    }
}

/// What to say then. The setting is only worth naming while it is off.
fn starved_message(goes_first: bool) -> String {
    let fix = if goes_first {
        "Limit your game's frame rate to leave some room."
    } else {
        "In Settings, Video, turn on \"Let Ferrous Studio go first on the graphics card\", or limit \
         your game's frame rate."
    };
    format!("Your video is skipping pictures: a game is using the whole graphics card. {fix}")
}

/// Starts a link's sender. A Hardware link of the program picture with an NVIDIA encoder is fed by an
/// in-process GPU encoder straight from the canvas (no read-back, no FFmpeg on this PC), the way
/// recording is; anything else, or any failure starting that, uses the FFmpeg encoder.
fn start_link_sender(
    shared: &Shared,
    mut sc: ferrous_link::sender::SenderConfig,
    cfg: &ferrous_core::LinkOutputSettings,
    v: &ferrous_core::VideoSettings,
) -> anyhow::Result<(ferrous_link::LinkSender, Option<EncoderLease>)> {
    use ferrous_render::ferrous_nvenc::{Codec, Config, Rate, TargetProfile};
    let gpu = match &cfg.codec {
        ferrous_core::LinkCodec::Hardware {
            encoder,
            bitrate_kbps,
            preset,
        } if v.zero_copy_encoding
            && v.renderer != ferrous_core::RendererMode::Cpu
            && matches!(cfg.target, ferrous_core::LinkSourceTarget::Program)
            && sc.fps == v.fps
            && !shared.link_encoder_failures.lock().given_up(encoder) =>
        {
            let codec = match encoder.as_str() {
                "h264_nvenc" => Some(Codec::H264),
                "hevc_nvenc" => Some(Codec::Hevc),
                _ => None,
            };
            codec.map(|codec| {
                Config {
                    codec,
                    input: (v.base_width, v.base_height),
                    output: (sc.width & !1, sc.height & !1),
                    fps: sc.fps.max(1),
                    // Variable bitrate around the target.
                    rate: Rate::Vbr((*bitrate_kbps).max(1000)),
                    // p6: cleaner detail at the same bitrate; NVENC runs on its own engine, so the
                    // game's frame rate is unaffected.
                    preset: (*preset).clamp(1, 7),
                    // A keyframe every 2 s: fewer bitrate pulses; a new receiver waits at most 2 s
                    // to join.
                    keyframe_interval_frames: sc.fps.max(1) * 2,
                    // A link is live: each frame leaves as soon as it is encoded.
                    lookahead: false,
                    multipass: false,
                    bframes: 0,
                    b_ref: false,
                }
                .with_profile(TargetProfile::Live, 0)
            })
        }
        _ => None,
    };
    if let Some(config) = gpu {
        sc.external_stream = true;
        let sender = ferrous_link::LinkSender::start(sc.clone())?;
        let input = sender.stream_input().expect("external stream requested");
        let kind = if config.codec == Codec::Hevc {
            ferrous_output::es_mux::EsKind::Hevc
        } else {
            ferrous_output::es_mux::EsKind::H264
        };
        let mut mux = ferrous_output::es_mux::EsMux::new(kind, config.fps, config.output);
        let sink: DrainSink = Box::new(move |p| {
            let data = p.data();
            let mut buf = Vec::with_capacity(data.len() + data.len() / 180 * 8 + 1024);
            mux.frame(data, p.pts, p.dts, p.keyframe, &mut buf);
            match input.send_timeout(buf, Duration::from_millis(500)) {
                Ok(()) => true,
                // A stalled receiver; it rejoins at a keyframe.
                Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => true,
                Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => false,
            }
        });
        let options = ferrous_render::EncoderGroupOptions::new(true)
            .with_queue_capacity(8)
            .with_overflow(ferrous_render::ferrous_nvenc::share::OverflowPolicy::DropOldest);
        let (reply, rx) = crossbeam_channel::bounded(1);
        shared.encoder_requests.lock().push(EncoderRequest {
            vertical: false,
            config,
            options,
            cancel: StartCancel::new(),
            reply,
        });
        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok((attachment, _epoch))) => {
                log::info!(
                    "Ferrous Link \"{}\": encoding on the GPU inside Ferrous Studio (zero copy, {} consumer(s) on the session)",
                    cfg.name,
                    attachment.session_consumers
                );
                let (stop, done) =
                    spawn_packet_drain(attachment, sink, cfg.name.clone(), DropWatch::default());
                // The lease travels with the link: dropping the ActiveLink detaches this consumer.
                return Ok((
                    sender,
                    Some(EncoderLease {
                        kind: EncoderKind::Link,
                        stop,
                        done,
                    }),
                ));
            }
            Ok(Err(e)) => log::warn!(
                "Ferrous Link \"{}\": GPU encoder not used ({e}); using FFmpeg",
                cfg.name
            ),
            Err(_) => log::warn!(
                "Ferrous Link \"{}\": GPU encoder didn't start in time; using FFmpeg",
                cfg.name
            ),
        }
        // Free the port before starting again on the FFmpeg path.
        drop(sender);
        sc.external_stream = false;
    }
    Ok((ferrous_link::LinkSender::start(sc)?, None))
}

struct ActiveTransition {
    from: ferrous_core::Scene,
    /// The outgoing scene's index in the collection, for the state readout.
    from_index: usize,
    cfg: ferrous_core::Transition,
    /// The rendered frame the switch happened on; progress is `render_frame - start_frame` over
    /// `duration_frames` (drawn frames, not wall clock and not missed deadlines).
    start_frame: u64,
    duration_frames: u32,
    stinger: Option<StingerClip>,
}

/// Has the picture a luma wipe follows made before the transition that needs it: working one out, or
/// reading one from a file, takes longer than a frame.
#[derive(Default)]
struct WipeMaps {
    made: Vec<(String, Option<PathBuf>, (u32, u32))>,
}

impl WipeMaps {
    fn want(&mut self, scenes: &SceneCollection, size: (u32, u32)) {
        let used = scenes.scenes.iter().filter_map(|s| s.transition.as_ref());
        let mut all = Vec::new();
        for t in used.chain([&scenes.transition]) {
            if let ferrous_core::TransitionKind::Luma { wipe, image, .. } = &t.kind {
                let key = (wipe.clone(), image.clone(), size);
                if !all.contains(&key) {
                    all.push(key);
                }
            }
        }
        let new: Vec<_> = all
            .iter()
            .filter(|k| !self.made.contains(k))
            .cloned()
            .collect();
        self.made = all;
        if new.is_empty() {
            return;
        }
        let _ = thread::Builder::new().name("wipes".into()).spawn(move || {
            for (wipe, image, (w, h)) in new {
                ferrous_render::transitions::luma_map(&wipe, image.as_deref(), w, h);
            }
        });
    }
}

/// The video of a stinger or a matte. It is opened and closed on threads of its own: opening a file
/// asks Windows or FFmpeg about it, and either way round it can take longer than a frame.
struct StingerClip {
    source: Option<Box<dyn Source>>,
    opening: Option<Receiver<Box<dyn Source>>>,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    since: Instant,
}

impl StingerClip {
    /// How long the outgoing scene waits for the first picture before the transition runs without it.
    const PATIENCE: Duration = Duration::from_millis(1500);

    fn open(
        path: &Path,
        ffmpeg: &Path,
        fps: u32,
        channel: Option<Arc<ferrous_audio::AudioChannel>>,
    ) -> Self {
        let audio: Option<ferrous_capture::AudioSink> = channel.clone().map(|c| {
            let sink: ferrous_capture::AudioSink = Arc::new(move |samples: &[f32]| c.push(samples));
            sink
        });
        let (tx, rx) = crossbeam_channel::bounded(1);
        let config = SourceConfig::Media {
            input: path.display().to_string(),
            looping: false,
            hw_decode: true,
        };
        let ctx = ferrous_capture::SourceContext {
            ffmpeg: ffmpeg.to_path_buf(),
            audio,
            item_id: 0,
            fps,
            notice: None,
        };
        let spawned = thread::Builder::new()
            .name("stinger".into())
            .spawn(
                move || match ferrous_capture::create_source(&config, &ctx) {
                    // The transition may be over by now: the source is then closed here.
                    Ok(source) => drop(tx.send(source)),
                    Err(e) => log::warn!("stinger: {e}"),
                },
            );
        if let Err(e) = &spawned {
            log::warn!("stinger: {e}");
        }
        Self {
            source: None,
            opening: spawned.is_ok().then_some(rx),
            channel,
            since: Instant::now(),
        }
    }

    fn latest_frame(&mut self) -> Option<VideoFrame> {
        if let Some(rx) = &self.opening {
            match rx.try_recv() {
                Ok(source) => {
                    self.source = Some(source);
                    self.opening = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.opening = None,
            }
        }
        self.source.as_mut()?.latest_frame()
    }

    /// Nothing to show yet, but there will be.
    fn waiting(&mut self) -> bool {
        self.latest_frame().is_none()
            && (self.opening.is_some() || self.source.as_ref().is_some_and(|s| s.is_alive()))
            && self.since.elapsed() < Self::PATIENCE
    }
}

impl Drop for StingerClip {
    fn drop(&mut self) {
        if let Some(source) = self.source.take() {
            let channel = self.channel.take();
            let from = channel.as_ref().map_or(0.0, |c| c.volume());
            // If no thread can be had the closure is dropped here, and the source with it.
            let _ = thread::Builder::new()
                .name("stinger-stop".into())
                .spawn(move || {
                    // A sound longer than the transition fades instead of being cut off.
                    if let Some(ch) = channel {
                        for step in (0..10).rev() {
                            ch.set_volume(from * step as f32 / 10.0);
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                    drop(source);
                });
        }
    }
}

/// A frame waiting for its source's video filters.
struct FilterJob<'a> {
    slot: usize,
    id: u64,
    frame: VideoFrame,
    filters: &'a ferrous_core::filters::VideoFilters,
    /// Run on the item's A/B chain (FILTERS-AB's staged filters) instead of its applied chain. The
    /// two chains have separate LUT caches and share one background-removal model.
    preview: bool,
}

/// Runs each job's filter chain. With several filtered sources in a scene the
/// chains run side by side (each source has its own state), instead of one
/// after another on the render thread. Returns `(slot, filtered frame)`.
fn run_filters(
    cache: &mut HashMap<u64, CachedSource>,
    jobs: Vec<FilterJob<'_>>,
) -> Vec<(usize, VideoFrame)> {
    use rayon::prelude::*;
    fn one(
        c: &mut CachedSource,
        frame: VideoFrame,
        filters: &ferrous_core::filters::VideoFilters,
        preview: bool,
    ) -> VideoFrame {
        let t = Instant::now();
        let chain = if preview {
            &mut c.filters_preview
        } else {
            &mut c.filters
        };
        let (out, err) = chain.apply(frame, filters);
        if !preview {
            // The item's reported filter error is its applied chain's: a staged chain that cannot
            // load a LUT is the pane's business, not the document's.
            c.filter_error = err;
        }
        c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
        out
    }
    if jobs.len() < 2 {
        return jobs
            .into_iter()
            .filter_map(|j| {
                cache
                    .get_mut(&j.id)
                    .map(|c| (j.slot, one(c, j.frame, j.filters, j.preview)))
            })
            .collect();
    }
    let mut refs: HashMap<u64, &mut CachedSource> = cache
        .iter_mut()
        .filter(|(id, _)| jobs.iter().any(|j| j.id == **id))
        .map(|(k, v)| (*k, v))
        .collect();
    let work: Vec<_> = jobs
        .into_iter()
        .filter_map(|j| {
            refs.remove(&j.id)
                .map(|c| (j.slot, c, j.frame, j.filters, j.preview))
        })
        .collect();
    work.into_par_iter()
        .map(|(slot, c, frame, filters, preview)| (slot, one(c, frame, filters, preview)))
        .collect()
}

/// How deep nested scenes may draw, as the number of nested compositions under the top-level
/// scene: levels 1..=[`MAX_NESTING`]+1 are drawn, so a chain of five scenes shows its whole
/// picture and a sixth scene draws nothing. A deeper (or cyclic) path is reported once by
/// [`NestWarnings`] instead of silently becoming an empty layer.
const MAX_NESTING: usize = 4;

/// The nested-scene walk's one-off diagnostics.
///
/// `compose_nested` runs every frame, so a truncation is remembered by its path and reported once
/// (as an engine event and a log line) instead of 60 times a second. The render loop clears the set
/// when the collection changes, so a user who reintroduces a deep path is told again.
#[derive(Default)]
struct NestWarnings {
    events: Option<Sender<EngineEvent>>,
    reported: HashSet<String>,
}

impl NestWarnings {
    fn with_events(events: Sender<EngineEvent>) -> Self {
        Self {
            events: Some(events),
            reported: HashSet::new(),
        }
    }

    /// Reports a path that the depth cap cut, unless it was already reported.
    ///
    /// `depth` is the composition depth the target would have had; `path` is the scene names from
    /// the top-level scene to `from` (`target` is appended here).
    fn truncated(&mut self, from: &str, target: &str, depth: usize, path: &[&str]) {
        let mut chain = String::new();
        for name in path.iter().chain(std::iter::once(&target)) {
            if !chain.is_empty() {
                chain.push_str(" -> ");
            }
            chain.push_str(name);
        }
        if !self.reported.insert(chain.clone()) {
            return;
        }
        let message = format!(
            "scene \"{from}\" nests \"{target}\" at nesting depth {depth}, past the limit of \
             {MAX_NESTING} nested scenes: that layer draws nothing (path: {chain})"
        );
        log::warn!("{message}");
        if let Some(events) = &self.events {
            let _ = events.try_send(EngineEvent::Error(format!("Nested scenes: {message}")));
        }
    }
}

/// The CPU fallback for a transition: the existing two-compose + CPU blend. Chosen per frame (not
/// once at start), so a compositor that fell back to the CPU mid-transition still gets a picture.
///
/// The GPU path in `compose_transition` is preferred whenever the compositor is on the GPU; this
/// function is what runs on the CPU compositor and when the mix pipeline could not be made.
#[allow(clippy::too_many_arguments)]
fn blend_transition_cpu(
    kind: &ferrous_core::TransitionKind,
    from: &VideoFrame,
    to: &VideoFrame,
    p: f32,
    elapsed_ms: u64,
    stinger: &mut Option<StingerClip>,
    compositor: &mut Renderer,
    base: (u32, u32),
) -> VideoFrame {
    match kind {
        ferrous_core::TransitionKind::Stinger { cut_point_ms, .. } => {
            let under = if elapsed_ms < u64::from(*cut_point_ms) {
                from
            } else {
                to
            };
            match stinger.as_mut().and_then(|s| s.latest_frame()) {
                Some(sf) => {
                    let tf = ferrous_core::Transform::fit_to(sf.width, sf.height, base.0, base.1)
                        .scaled(base, compositor.size());
                    compositor.compose(&[
                        Layer {
                            frame: under,
                            transform: ferrous_core::Transform::default(),
                            filters: &[],
                        },
                        Layer {
                            frame: &sf,
                            transform: tf,
                            filters: &[],
                        },
                    ])
                }
                None => under.clone(),
            }
        }
        ferrous_core::TransitionKind::Matte { layout, invert, .. } => {
            match stinger.as_mut().and_then(|s| s.latest_frame()) {
                Some(sf) => {
                    let (picture, matte) = ferrous_render::transitions::split_matte(&sf, *layout);
                    let mixed = ferrous_render::transitions::matte_mix(from, to, &matte, *invert);
                    match picture {
                        Some(pic) => {
                            let tf = ferrous_core::Transform::fit_to(
                                pic.width, pic.height, base.0, base.1,
                            )
                            .scaled(base, compositor.size());
                            compositor.compose(&[
                                Layer {
                                    frame: &mixed,
                                    transform: ferrous_core::Transform::default(),
                                    filters: &[],
                                },
                                Layer {
                                    frame: &pic,
                                    transform: tf,
                                    filters: &[],
                                },
                            ])
                        }
                        None => mixed,
                    }
                }
                // Until the video's first frame arrives, hold the outgoing scene.
                None => from.clone(),
            }
        }
        kind => ferrous_render::transitions::apply(kind, from, to, p),
    }
}

/// One scene's layers, gathered (sampled, filtered, planned) but not composed. The frames live in
/// the struct, so [`Self::layers`] can hand the compositor a borrow of all of them.
struct SceneLayers {
    slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )>,
    /// The item each slot came from, in the same order (per-source cost attribution).
    ids: Vec<u64>,
    /// Per slot: sprites drawn over that slot's layer (the cursor overlay), in slot order.
    sprites: Vec<Vec<ferrous_render::Sprite>>,
}

/// The transform that puts `drawn`, a picture of the whole `canvas` made at another size, where `t`
/// puts one made at the canvas's own size.
fn whole_canvas(
    mut t: ferrous_core::Transform,
    canvas: (u32, u32),
    drawn: (u32, u32),
) -> ferrous_core::Transform {
    if drawn == canvas || drawn.0 == 0 || drawn.1 == 0 {
        return t;
    }
    let (x, y) = (
        canvas.0 as f32 / drawn.0 as f32,
        canvas.1 as f32 / drawn.1 as f32,
    );
    t.scale_x *= x;
    t.scale_y *= y;
    let [l, top, right, bottom] = t.crop;
    let cut = |v: u32, by: f32| (v as f32 / by).round() as u32;
    t.crop = [cut(l, x), cut(top, y), cut(right, x), cut(bottom, y)];
    t
}

/// Whether a nested scene can be drawn in place: its sources go straight onto the outer canvas and
/// the picture comes out the same as composing the inner scene on its own first.
///
/// That holds when the outer item only moves and scales it evenly (no crop, turn, flip, filter,
/// opacity or blending mode of its own), every inner source blends normally (blending into a
/// transparent picture first is only the same for "over"), and nothing shows that the inner scene's
/// edge would have cut off. The last is always so for a scene that fills the canvas, which is how
/// they are mostly used. `inner_canvas` is the inner scene's own space, `outer` the canvas `placed`
/// is in.
#[allow(clippy::too_many_arguments)]
fn draws_in_place(
    inner: &ferrous_core::Scene,
    all: &SceneCollection,
    cache: &HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
    placed: &ferrous_core::Transform,
    inner_canvas: (u32, u32),
    outer: (u32, u32),
    depth: usize,
) -> bool {
    let plain = placed.crop == [0; 4]
        && placed.opacity >= 1.0
        && !placed.is_rotated()
        && !placed.flip_x
        && !placed.flip_y
        && placed.blend == ferrous_core::BlendMode::default()
        && placed.scale_x > 0.0
        && (placed.scale_x - placed.scale_y).abs() < 1e-5
        && !item.video_filters.iter().any(|f| f.enabled);
    if !plain || depth >= MAX_NESTING {
        return false;
    }
    let (iw, ih) = (inner_canvas.0 as f32, inner_canvas.1 as f32);
    // Half a pixel of rounding hides nothing anybody can see.
    let slack = 0.5;
    let fills = placed.x <= slack
        && placed.y <= slack
        && placed.x + iw * placed.scale_x >= outer.0 as f32 - slack
        && placed.y + ih * placed.scale_y >= outer.1 as f32 - slack;
    inner.walk().all(|(i, group)| {
        let hidden = !i.visible
            && cache
                .get(&i.id)
                .is_none_or(|c| i.hide_transition.is_none() || c.shown.is_none());
        if hidden {
            return true;
        }
        if i.transform.blend != ferrous_core::BlendMode::default() {
            return false;
        }
        let t = if group.grouped {
            group.map.apply(&i.transform)
        } else {
            i.transform
        };
        if let SourceConfig::Scene { name } = &i.source {
            // Its own picture would be made on the CPU: no gain, and a second edge to respect.
            let Some(next) = all.scenes.iter().find(|s| s.name == *name) else {
                return true;
            };
            return *name != inner.name
                && i.show_transition.is_none()
                && i.hide_transition.is_none()
                && draws_in_place(
                    next,
                    all,
                    cache,
                    i,
                    &t,
                    inner_canvas,
                    inner_canvas,
                    depth + 1,
                );
        }
        if fills {
            return true;
        }
        // The size is known from the last picture; before the first one, take the safe way. A
        // show or hide animation may move it over the edge.
        let Some((w, h)) = cache.get(&i.id).map(|c| c.size).filter(|s| s.0 > 0) else {
            return false;
        };
        if i.show_transition.is_some() || i.hide_transition.is_some() {
            return false;
        }
        let (l, top, right, bottom) = t.bounds(w, h);
        l >= -slack && top >= -slack && right <= iw + slack && bottom <= ih + slack
    })
}

impl SceneLayers {
    /// The layers were gathered on their own and now follow `by` others.
    fn shift_sprites(&mut self, by: usize) {
        for s in self.sprites.iter_mut().flatten() {
            s.after += by;
        }
    }

    fn layers(&self) -> Vec<Layer<'_>> {
        self.slots
            .iter()
            .map(|(frame, transform, plan)| Layer {
                frame,
                transform: *transform,
                filters: plan,
            })
            .collect()
    }

    /// Every slot's sprites flattened, each already naming the layer it draws after.
    fn sprites(&self) -> Vec<ferrous_render::Sprite> {
        self.sprites.iter().flatten().cloned().collect()
    }
}

/// Composes a scene by gathering its layers and handing them to the compositor.
#[allow(clippy::too_many_arguments)]
fn compose_nested<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> VideoFrame {
    let gathered = scene_layers(
        scene, all, cache, compositor, depth, path, warnings, None, overrides,
    );
    let layers = gathered.layers();
    if depth > 0 {
        compositor.compose_transparent(&layers)
    } else {
        let sprites = gathered.sprites();
        let out = compositor.compose_timed_sprites(&layers, &sprites);
        attribute(cache, &gathered.ids, &out);
        out.frame
    }
}

/// FILTERS-AB: one item in the scene is planned from the *staged* chain — the one the filters pane
/// is editing — instead of the applied document, using the item's second filter chain.
///
/// That second chain is not a second model: it plans against the applied chain's background-removal
/// model (one worker, one mask per item) and keeps its own LUT cache, so the program and the pane
/// never alternate one cache between two files.
struct PreviewOverride<'a> {
    /// The item the pane is comparing (it is the only filtered item in the one-item scene).
    item_id: u64,
    /// The staged chain. Empty on the original side: A is the item with no plan at all.
    filters: &'a ferrous_core::filters::VideoFilters,
    /// What the plan came out as. An omitted step (a LUT that did not load, a model without a mask
    /// yet) is a stale picture for the caller, not a silent one.
    plan: Vec<ferrous_render::filters::GpuFilter>,
    /// The plan's own error, when it had one.
    note: Option<String>,
}

/// Samples, filters and plans one scene's visible items without composing them. Split from
/// [`compose_nested`] so a caller can hand the same layers to another target (studio mode's preview
/// ring, or FILTERS-AB's one-item picture) instead of the compositor's next frame.
#[allow(clippy::too_many_arguments)]
fn scene_layers<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    preview: Option<&mut PreviewOverride<'_>>,
    overrides: &ferrous_render::TransformOverrides,
) -> SceneLayers {
    scene_layers_at(
        scene, all, cache, compositor, depth, path, warnings, preview, overrides, None,
    )
}

/// [`scene_layers`] for a scene drawn in place inside another one: `place` maps this scene's space
/// to the outer canvas (see [`draws_in_place`]).
#[allow(clippy::too_many_arguments)]
fn scene_layers_at<'a>(
    scene: &'a ferrous_core::Scene,
    all: Option<&'a SceneCollection>,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    depth: usize,
    path: &mut Vec<&'a str>,
    warnings: &mut NestWarnings,
    mut preview: Option<&mut PreviewOverride<'_>>,
    overrides: &ferrous_render::TransformOverrides,
    place: Option<GroupMap>,
) -> SceneLayers {
    path.push(scene.name.as_str());
    // One slot per drawn item, in order; filtered frames are dropped into
    // their slots once every chain has run.
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut sprite_sets: Vec<Vec<ferrous_render::Sprite>> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    // Groups expand in place into their members (a scene without one iterates `items` as is).
    for (item, group) in scene.walk() {
        // Shown or hidden with a transition: still drawn while it plays, with its animated transform.
        let Some(transform) = presence(cache, item) else {
            continue;
        };
        // A canvas gesture in progress draws where the pointer is: the shell's transient override
        // replaces the item's own transform (the scene is untouched until the gesture commits).
        let transform = overrides
            .get(ferrous_render::CanvasTarget::Program, item.id)
            .unwrap_or(transform);
        // A member sits inside its group(s): position and uniform scale compose exactly, so this is
        // the same layer as an item placed there by hand. No pass, texture or copy is added.
        let transform = if group.grouped {
            group.map.apply(&transform)
        } else {
            transform
        };
        // Inside another scene: where that one puts it.
        let transform = place.map_or(transform, |p| p.apply(&transform));
        let placed = transform;
        // Item layouts are authored on the base canvas. When P0-6 composes below base, move the
        // placement into the smaller space; crop/rotation/opacity/blend stay untouched.
        let transform = compositor.scale_transform(transform);
        // FILTERS-AB: this item's chain is the staged one when the pane asks for it.
        let mut staged = match preview.as_mut() {
            Some(p) if p.item_id == item.id => Some(&mut **p),
            _ => None,
        };
        let filters: &ferrous_core::filters::VideoFilters =
            staged.as_ref().map_or(&item.video_filters, |p| p.filters);
        if let (SourceConfig::Scene { name }, Some(all)) = (&item.source, all) {
            let inner = all.scenes.iter().find(|s| s.name == *name);
            if let Some(inner) = inner.filter(|_| depth < MAX_NESTING && *name != scene.name) {
                // This scene's own space, which an inner scene shares.
                let canvas = compositor.nested_size();
                // Within a scene that is itself drawn in place, the whole chain was checked already.
                if staged.is_none()
                    && (place.is_some()
                        || draws_in_place(inner, all, cache, item, &placed, canvas, canvas, depth))
                {
                    // As OBS does it: the inner scene's sources are drawn right here, on the GPU,
                    // with no picture of their own in between.
                    let map = GroupMap {
                        x: placed.x,
                        y: placed.y,
                        scale: placed.scale_x,
                    };
                    let mut gathered = scene_layers_at(
                        inner,
                        Some(all),
                        cache,
                        compositor,
                        depth + 1,
                        path,
                        warnings,
                        None,
                        overrides,
                        Some(map),
                    );
                    if let Some(c) = cache.get_mut(&item.id) {
                        c.size = canvas;
                        c.filter_error = None;
                    }
                    gathered.shift_sprites(slots.len());
                    slots.append(&mut gathered.slots);
                    sprite_sets.append(&mut gathered.sprites);
                    ids.append(&mut gathered.ids);
                    continue;
                }
                let f = compose_nested(
                    inner,
                    Some(all),
                    cache,
                    compositor,
                    depth + 1,
                    path,
                    warnings,
                    overrides,
                );
                // Drawn at the size this canvas is composed at, which can be below the size the
                // scene is laid out on: it still fills the same place.
                let transform = whole_canvas(transform, canvas, (f.width, f.height));
                if let Some(c) = cache.get_mut(&item.id) {
                    c.size = canvas;
                }
                // A nested scene is composed on the CPU (see `compose_transparent`), so its own
                // filter chain runs here, exactly like a normal layer on the CPU compositor. It
                // adds no GPU pass, which `GPU-BUDGET.md` requires.
                if filters.iter().any(|f| f.enabled) {
                    jobs.push(FilterJob {
                        slot: slots.len(),
                        id: item.id,
                        frame: f.to_bgra(),
                        filters,
                        preview: staged.is_some(),
                    });
                } else if let Some(c) = cache.get_mut(&item.id) {
                    c.filter_error = None;
                }
                slots.push((f, transform, Vec::new()));
                sprite_sets.push(Vec::new());
                ids.push(item.id);
            } else if inner.is_some() && depth >= MAX_NESTING && *name != scene.name {
                // The cap cut this layer: say so once per path instead of drawing nothing silently.
                warnings.truncated(scene.name.as_str(), name, depth + 1, path);
            }
            continue;
        }
        let t = Instant::now();
        // A nested scene that cannot be drawn in place composes on the CPU, so only the top level
        // and what is drawn straight into it may take GPU-resident frames.
        let gpu = (depth == 0 || place.is_some())
            && (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
            && gpu_resident_ok(filters);
        let mut latest = item_frame_with(cache, item, gpu);
        if latest
            .as_ref()
            .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
        {
            latest = item_frame_with(cache, item, false);
        }
        if let Some(c) = cache.get_mut(&item.id) {
            if let Some(f) = latest {
                // An auto-sized browser's frame is smaller than its page: report and draw it at
                // the page's own size, so hit-testing, transitions and the picture all agree
                // with what the viewer saw before the capture was shrunk.
                let native = auto_browser_native(item, all);
                c.size = native.unwrap_or((f.width, f.height));
                let mut plan = Vec::new();
                if filters.iter().any(|f| f.enabled) {
                    // On the GPU the filters run as passes over the layer's texture; a chain with a
                    // plugin (CPU only), or the CPU compositor, filters the frame here instead.
                    let planned = if compositor.is_gpu() {
                        match staged.as_mut() {
                            Some(p) => {
                                let planned = c.filters_preview.plan(&f, filters);
                                if let Some((steps, err)) = &planned {
                                    p.plan.extend(steps.iter().cloned());
                                    p.note = err.clone();
                                }
                                planned
                            }
                            None => c.filters.plan(&f, filters),
                        }
                    } else {
                        None
                    };
                    match planned {
                        Some((p, err)) => {
                            if staged.is_none() {
                                c.filter_error = err;
                            }
                            plan = p;
                        }
                        None => jobs.push(FilterJob {
                            slot: slots.len(),
                            id: item.id,
                            frame: f.to_bgra(),
                            filters,
                            preview: staged.is_some(),
                        }),
                    }
                } else if staged.is_none() {
                    c.filter_error = None;
                }
                // The pointer is an overlay the compositor draws, not part of the captured picture:
                // it is read on the capture's pointer-only ticks too, so it keeps moving on a
                // static desktop. Only sources that do not bake it in (DXGI) return one.
                let cursor_sprites = cursor_sprite(c, &f, &transform, slots.len())
                    .into_iter()
                    .collect::<Vec<_>>();
                let draw_t = transform_for_frame(item, &f, all, transform);
                slots.push((f, draw_t, plan));
                sprite_sets.push(cursor_sprites);
                ids.push(item.id);
            }
            c.acc.0 += t.elapsed().as_secs_f32() * 1000.0;
            c.acc.3 = true;
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    path.pop();
    SceneLayers {
        slots,
        ids,
        sprites: sprite_sets,
    }
}

/// Builds a source's cursor sprite for one composition, or `None` for a source that bakes the
/// cursor in (WGC) or has no visible pointer.
///
/// The image is rebuilt only when the capture hands over a different shape (it `Arc`s one image
/// per shape), so a moving cursor reuses the same frame and therefore the same compositor texture.
#[cfg(windows)]
fn cursor_sprite(
    c: &mut CachedSource,
    frame: &VideoFrame,
    transform: &ferrous_core::Transform,
    after: usize,
) -> Option<ferrous_render::Sprite> {
    let overlay = c.source.as_ref()?.cursor_overlay()?;
    let placement = cursor_transform(transform, (frame.width, frame.height), &overlay)?;
    let image = overlay.image;
    let reuse = c
        .cursor
        .as_ref()
        .is_some_and(|(cached, _)| std::sync::Arc::ptr_eq(cached, &image));
    if !reuse {
        if image.width == 0 || image.height == 0 {
            return None;
        }
        c.cursor = Some((
            image.clone(),
            VideoFrame::new(image.width, image.height, image.pixels.clone()),
        ));
    }
    let (_, cursor) = c.cursor.as_ref()?;
    Some(ferrous_render::Sprite {
        after,
        frame: cursor.clone(),
        transform: placement,
        invert: image.invert,
    })
}

/// No capture off Windows hands over a cursor.
#[cfg(not(windows))]
fn cursor_sprite(
    _: &mut CachedSource,
    _: &VideoFrame,
    _: &ferrous_core::Transform,
    _: usize,
) -> Option<ferrous_render::Sprite> {
    None
}

/// Where a cursor overlay lands on the canvas for a source at `transform`, or `None` when it is
/// outside the source's visible (cropped) area.
///
/// `overlay.position` is the hotspot in desktop pixels and `overlay.origin` the capture's top-left,
/// both physical. The image is clipped to the source's crop (so a pointer half off a cropped source
/// shows only its visible part), scaled with the source, and — when the source is rotated — rotated
/// about the same centre as the source. The result is an ordinary sprite transform: a small quad
/// over the source's frame, never part of the captured picture.
#[cfg(windows)]
fn cursor_transform(
    transform: &ferrous_core::Transform,
    frame: (u32, u32),
    overlay: &ferrous_capture::CursorOverlay,
) -> Option<ferrous_core::Transform> {
    let image = &overlay.image;
    let iw = i64::from(image.width);
    let ih = i64::from(image.height);
    if iw == 0 || ih == 0 {
        return None;
    }
    let [cl, ct, cr, cb] = transform.crop;
    let src_w = frame.0.saturating_sub(cl + cr);
    let src_h = frame.1.saturating_sub(ct + cb);
    if src_w == 0 || src_h == 0 || transform.scale_x <= 0.0 || transform.scale_y <= 0.0 {
        return None;
    }
    // The image's top-left in source (capture) pixels, then the part of it inside the crop.
    let sx =
        i64::from(overlay.position.0) - i64::from(overlay.origin.0) - i64::from(image.hotspot.0);
    let sy =
        i64::from(overlay.position.1) - i64::from(overlay.origin.1) - i64::from(image.hotspot.1);
    let left = (i64::from(cl) - sx).clamp(0, iw);
    let top = (i64::from(ct) - sy).clamp(0, ih);
    let right = ((sx + iw) - (i64::from(cl) + i64::from(src_w))).clamp(0, iw);
    let bottom = ((sy + ih) - (i64::from(ct) + i64::from(src_h))).clamp(0, ih);
    let vis_w = iw - left - right;
    let vis_h = ih - top - bottom;
    if vis_w <= 0 || vis_h <= 0 {
        return None;
    }
    let t = transform;
    let w = vis_w as f32 * t.scale_x;
    let h = vis_h as f32 * t.scale_y;
    // The pointer keeps its own shape on a flipped source; only its place is mirrored.
    let (mut ox, mut oy) = (
        ((sx + left) as f32 - cl as f32) * t.scale_x,
        ((sy + top) as f32 - ct as f32) * t.scale_y,
    );
    if t.flip_x {
        ox = src_w as f32 * t.scale_x - ox - w;
    }
    if t.flip_y {
        oy = src_h as f32 * t.scale_y - oy - h;
    }
    let (px, py) = (t.x + ox, t.y + oy);
    let (x, y) = if t.is_rotated() {
        // Rotate the sprite's centre about the source box's centre, exactly as the source's own
        // corners rotate; the quad carries the source's rotation about its own centre.
        let (bx, by) = (
            t.x + src_w as f32 * t.scale_x / 2.0,
            t.y + src_h as f32 * t.scale_y / 2.0,
        );
        let (c, s) = t.rotation_cs();
        let dx = px + w / 2.0 - bx;
        let dy = py + h / 2.0 - by;
        (
            bx + dx * c - dy * s - w / 2.0,
            by + dx * s + dy * c - h / 2.0,
        )
    } else {
        (px, py)
    };
    Some(ferrous_core::Transform {
        x,
        y,
        scale_x: t.scale_x,
        scale_y: t.scale_y,
        crop: [left as u32, top as u32, right as u32, bottom as u32],
        opacity: t.opacity,
        rotation: t.rotation,
        flip_x: false,
        flip_y: false,
        // A pointer is pixel art: nearest sampling keeps it crisp when the source is scaled.
        scale_filter: ferrous_core::ScaleFilter::Point,
        blend: ferrous_core::BlendMode::Normal,
    })
}

/// FILTERS-AB: the size of an item's newest frame, for the one-item scene's fit.
///
/// [`CachedSource::size`] is only set by a composition, and the compared item may live in a scene
/// nothing composes (the bench's second scene, an off-air source): the source's own newest frame is
/// then the answer. A clone reads its original's size.
fn item_frame_size(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<(u32, u32)> {
    let id = match &item.source {
        SourceConfig::Clone { source } => *source,
        _ => item.id,
    };
    let c = cache.get_mut(&id)?;
    if c.size.0 > 0 && c.size.1 > 0 {
        return Some(c.size);
    }
    c.source
        .as_mut()
        .and_then(|s| s.latest_frame())
        .map(|f| (f.width, f.height))
        .filter(|(w, h)| *w > 0 && *h > 0)
}

/// Multiview tier (b): the item ids the grid's tiles name, so `sync_sources` keeps their sources
/// running even when their scene is not on air. A scene tile contributes its first drawable item.
fn tile_item_ids(scenes: &SceneCollection, grid: &MultiviewGrid) -> Vec<u64> {
    let mut ids = Vec::with_capacity(grid.tiles.len());
    for tile in &grid.tiles {
        if let Some(item) = tile_item(scenes, &tile.source) {
            ids.push(item.id);
        }
    }
    ids
}

/// Multiview tier (b): the item a tile names: an item by id, or the first drawable item of a scene.
fn tile_item<'a>(
    scenes: &'a SceneCollection,
    source: &MultiviewTileSource,
) -> Option<&'a ferrous_core::SceneItem> {
    match source {
        MultiviewTileSource::Item(id) => scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter())
            .find(|i| i.id == *id),
        MultiviewTileSource::Scene(name) => scenes
            .scenes
            .iter()
            .find(|s| s.name == *name)
            // `walk` expands groups and skips the members of a hidden one, so the first entry is
            // the first item the scene would draw.
            .and_then(|s| s.walk().next().map(|(item, _)| item)),
    }
}

/// Multiview tier (b): a cell's rectangle in the sheet, from its row-major index. The shell derives
/// each tile's uv from the same arithmetic (cell `index`, `columns` per row, tile size).
fn tile_cell(index: u32, columns: u32, rows: u32, tile: (u32, u32)) -> Option<[u32; 4]> {
    if columns == 0 || rows == 0 || index >= columns * rows {
        return None;
    }
    let column = index % columns;
    let row = index / columns;
    Some([column * tile.0, row * tile.1, tile.0, tile.1])
}

/// One tile's gathered picture, kept alive until the sheet is composed.
struct TileGathered {
    index: u32,
    cell: [u32; 4],
    serial: u64,
    layers: SceneLayers,
}

/// What one sheet compose produced.
struct GridOutcome {
    preview: Option<SharedPreview>,
    /// Tiles whose source resolved to a frame (the rest are waiting for one).
    served: u32,
    /// Why a tile is missing, or why nothing composed.
    reason: Option<String>,
}

/// Multiview tier (b): composes one picture per tile at tile size into the sheet ring.
///
/// Every tile is the item it names **alone**, fitted to its cell in the sheet's own pixels (the
/// `compose_filter_ab` shape, widened from one item to N and given a size), so the sheet pass never
/// composes at canvas size and the programme's compose is untouched. A tile whose source has no
/// frame yet is counted out instead of being drawn black-as-if-live.
#[allow(clippy::too_many_arguments)]
fn compose_multiview_grid(
    scenes: &SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    grid: &MultiviewGrid,
    sheet: (u32, u32),
    serials: &mut HashMap<u32, (MultiviewTileSource, u64)>,
    warnings: &mut NestWarnings,
) -> GridOutcome {
    let mut outcome = GridOutcome {
        preview: None,
        served: 0,
        reason: None,
    };
    let columns = grid.columns.max(1);
    let rows = grid.rows.max(1);
    let tile = (sheet.0 / columns, sheet.1 / rows);
    if tile.0 < 16 || tile.1 < 16 {
        outcome.reason = Some(format!(
            "a {}x{} tile picture is too small to compose",
            tile.0, tile.1
        ));
        return outcome;
    }
    let mut gathered: Vec<TileGathered> = Vec::with_capacity(grid.tiles.len());
    // The tile pictures are authored in the sheet's pixels: this is not a base-canvas layout, so
    // `scale_transform` (P0-6) must leave them alone.
    compositor.set_sheet_space(true);
    for request in &grid.tiles {
        let Some(cell) = tile_cell(request.index, columns, rows, tile) else {
            outcome.reason = Some(format!("tile {} has no cell in the grid", request.index));
            continue;
        };
        let Some(item) = tile_item(scenes, &request.source) else {
            outcome.reason = Some(match &request.source {
                MultiviewTileSource::Item(id) => format!("item {id} is not on any scene"),
                MultiviewTileSource::Scene(name) => format!("scene \"{name}\" has no item"),
            });
            continue;
        };
        // A nested scene is composed at canvas size by the engine, which is tier (c)'s shape: it
        // must not leak into the tile path (it would be a canvas compose per tile).
        if matches!(
            item.source,
            SourceConfig::Scene { .. } | SourceConfig::Group
        ) {
            continue;
        }
        let Some((sw, sh)) = item_frame_size(cache, item) else {
            outcome.reason = Some("waiting for the first frame".to_string());
            continue;
        };
        if sw == 0 || sh == 0 {
            continue;
        }
        // The item alone, fitted to its cell: the item's own placement is not the tile's (a tile
        // shows the source, not its position on some scene).
        let (cw, ch) = (tile.0 as f32, tile.1 as f32);
        let (sx, sy) = match request.fit {
            MultiviewFit::Contain => {
                let f = (cw / sw as f32).min(ch / sh as f32);
                (f, f)
            }
            MultiviewFit::Cover => {
                let f = (cw / sw as f32).max(ch / sh as f32);
                (f, f)
            }
            MultiviewFit::Stretch => (cw / sw as f32, ch / sh as f32),
        };
        let mut alone = item.clone();
        alone.visible = true;
        alone.transform = ferrous_core::Transform {
            x: cell[0] as f32 + (cw - sw as f32 * sx) / 2.0,
            y: cell[1] as f32 + (ch - sh as f32 * sy) / 2.0,
            scale_x: sx,
            scale_y: sy,
            ..Default::default()
        };
        let scene = ferrous_core::Scene {
            name: String::new(),
            items: vec![alone],
            vertical: Vec::new(),
            transition: None,
        };
        // Per-tile serial: the caller's serial plus a generation that moves when the tile starts
        // naming a different source, so a swap redraws even if the layers happened to compare equal.
        let entry = serials
            .entry(request.index)
            .or_insert_with(|| (request.source.clone(), 0u64));
        if entry.0 != request.source {
            *entry = (request.source.clone(), entry.1.wrapping_add(1));
        }
        let serial = request.serial.wrapping_add(entry.1);
        let layers = scene_layers(
            &scene,
            Some(scenes),
            cache,
            compositor,
            0,
            &mut Vec::new(),
            warnings,
            None,
            // A tile shows one source by itself: a canvas gesture has nothing to say about it.
            &ferrous_render::TransformOverrides::new(),
        );
        if layers.slots.is_empty() {
            continue;
        }
        gathered.push(TileGathered {
            index: request.index,
            cell,
            serial,
            layers,
        });
    }
    compositor.set_sheet_space(false);
    outcome.served = gathered.len() as u32;
    if gathered.is_empty() {
        return outcome;
    }
    let layers: Vec<Vec<Layer<'_>>> = gathered.iter().map(|t| t.layers.layers()).collect();
    let tiles: Vec<ferrous_render::MultiviewTile<'_>> = gathered
        .iter()
        .zip(&layers)
        .map(|(tile, layers)| ferrous_render::MultiviewTile {
            index: tile.index,
            cell: tile.cell,
            serial: tile.serial,
            layers,
        })
        .collect();
    outcome.preview = compositor.compose_multiview_sheet(&tiles);
    outcome
}

/// FILTERS-AB: composes the requested item **alone** into the preview target — the pane's "before"
/// (no chain) or "after" (the staged chain) picture — and reports whether that picture really is the
/// requested chain's result.
///
/// Route A of `docs/archive/wip/ui-parity/FILTERS-AB.md`: one item, forced visible, scaled to fit the canvas
/// from the top-left (the source-projector shape), into the existing preview ring through the side
/// render. No read-back, no fourth target, nothing on the program's path. The pane scales the ring
/// to fit, so both sides are the same picture at the same scale and position.
///
/// A chain the GPU path cannot plan (a plugin) or a step it had to omit (a LUT that did not load, a
/// background-removal model without a mask yet) makes the status `stale` with the reason: the caller
/// must badge it, never present it as the new chain's result.
fn compose_filter_ab(
    shared: &Shared,
    scenes: &SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    warnings: &mut NestWarnings,
    request: &FilterPreview,
    base: (u32, u32),
) -> FilterPreviewStatus {
    let mut status = FilterPreviewStatus {
        item_id: request.item_id,
        side: request.side,
        serial: request.serial,
        active: true,
        stale: false,
        reason: None,
    };
    let item = scenes
        .scenes
        .iter()
        .flat_map(|s| s.items.iter())
        .find(|i| i.id == request.item_id);
    let Some(item) = item else {
        status.active = false;
        status.stale = true;
        status.reason = Some("the selected source is not on any scene".to_string());
        return status;
    };
    // The frame's size gives the fit that keeps the source's aspect; no frame, nothing to show.
    let size = item_frame_size(cache, item);
    let Some((sw, sh)) = size else {
        status.stale = true;
        status.reason = Some("waiting for the first frame".to_string());
        return status;
    };
    let none: ferrous_core::filters::VideoFilters = Vec::new();
    let chain: &ferrous_core::filters::VideoFilters = match request.side {
        FilterPreviewSide::Original => &none,
        FilterPreviewSide::Filtered => &request.chain,
    };
    // A plugin step only exists on the CPU path. The pane shows the reason instead of a picture
    // that would take the render thread's time every published frame (FILTERS-AB §4.4).
    let runnable = !chain.iter().any(|f| {
        f.enabled && matches!(f.filter, ferrous_core::filters::VideoFilter::Plugin { .. })
    });
    if !runnable {
        status.stale = true;
        status.reason =
            Some("this chain runs on the CPU (a plugin step); no live comparison".to_string());
    }
    let layer_filters: &ferrous_core::filters::VideoFilters = if runnable { chain } else { &none };
    let fit = (base.0 as f32 / sw as f32)
        .min(base.1 as f32 / sh as f32)
        .min(1.0);
    let mut alone = item.clone();
    alone.visible = true;
    alone.transform = ferrous_core::Transform {
        scale_x: fit,
        scale_y: fit,
        ..Default::default()
    };
    let scene = ferrous_core::Scene {
        name: String::new(),
        items: vec![alone],
        vertical: Vec::new(),
        transition: None,
    };
    let mut preview_item = PreviewOverride {
        item_id: request.item_id,
        filters: layer_filters,
        plan: Vec::new(),
        note: None,
    };
    let gathered = scene_layers(
        &scene,
        Some(scenes),
        cache,
        compositor,
        0,
        &mut Vec::new(),
        warnings,
        Some(&mut preview_item),
        // FILTERS-AB's one-item picture is its own target, not a canvas being dragged on.
        &ferrous_render::TransformOverrides::new(),
    );
    let layers = gathered.layers();
    match compositor.compose_to_target_serial(CanvasTarget::Preview, &layers, request.serial) {
        Ok(Some(preview)) => publish_shared_preview(shared, CanvasTarget::Preview, preview),
        Ok(None) => {
            status.active = false;
            status.stale = true;
            status.reason = Some("the preview target has no live ring".to_string());
            return status;
        }
        Err(error) => {
            log::warn!("filters A/B compose failed: {error:#}");
            status.active = false;
            status.stale = true;
            status.reason = Some(format!("the preview compose failed: {error:#}"));
            return status;
        }
    }
    if status.reason.is_some() {
        // A plugin chain: the picture is the item without it, already marked stale above.
        return status;
    }
    if let Some(note) = preview_item.note {
        status.stale = true;
        status.reason = Some(note);
        return status;
    }
    let wants_matte = chain.iter().any(|f| {
        f.enabled
            && matches!(
                f.filter,
                ferrous_core::filters::VideoFilter::BackgroundRemoval { .. }
            )
    });
    let has_matte = preview_item
        .plan
        .iter()
        .any(|step| matches!(step, ferrous_render::filters::GpuFilter::Matte { .. }));
    if wants_matte && !has_matte {
        status.stale = true;
        status.reason = Some(
            "the background-removal model is still loading; A and B are identical for now"
                .to_string(),
        );
    }
    status
}

/// Where to draw an item this frame, or `None` when it's hidden. Tracks when its visibility last
/// changed so its show / hide transition can play (the first sighting never animates).
fn presence(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<ferrous_core::Transform> {
    let plain = item.visible.then_some(item.transform);
    let Some(c) = cache.get_mut(&item.id) else {
        return plain;
    };
    let since = match c.shown {
        Some((v, at)) if v == item.visible => at,
        prev => {
            let at = if prev.is_none() {
                Instant::now() - Duration::from_secs(3600)
            } else {
                Instant::now()
            };
            c.shown = Some((item.visible, at));
            at
        }
    };
    let Some(tr) = (if item.visible {
        item.show_transition
    } else {
        item.hide_transition
    }) else {
        return plain;
    };
    let p = since.elapsed().as_secs_f32() * 1000.0 / tr.ms.max(1) as f32;
    if p >= 1.0 {
        return plain;
    }
    let shown = if item.visible { p } else { 1.0 - p };
    Some(tr.apply(&item.transform, shown, c.size))
}

/// An item's newest raw frame. A clone reads its original's frame; cloning a
/// clone (or yourself) shows nothing, which also rules out cycles.
#[cfg(test)]
fn item_frame(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
) -> Option<VideoFrame> {
    item_frame_with(cache, item, false)
}

/// Whether the GPU compositor can run all of an item's filters without the picture on the CPU
/// (plugins and background removal read pixels, so they need CPU frames).
fn gpu_resident_ok(filters: &ferrous_core::filters::VideoFilters) -> bool {
    use ferrous_core::filters::VideoFilter;
    !filters.iter().any(|f| {
        f.enabled
            && matches!(
                f.filter,
                VideoFilter::Plugin { .. } | VideoFilter::BackgroundRemoval { .. }
            )
    })
}

/// [`item_frame`], preferring a frame that lives only on the GPU when `gpu` is set and the source has one.
fn item_frame_with(
    cache: &mut HashMap<u64, CachedSource>,
    item: &ferrous_core::SceneItem,
    gpu: bool,
) -> Option<VideoFrame> {
    let id = match &item.source {
        SourceConfig::Clone { source } => {
            if *source == item.id || matches!(cache.get(source)?.config, SourceConfig::Clone { .. })
            {
                return None;
            }
            *source
        }
        _ => item.id,
    };
    let src = cache.get_mut(&id)?.source.as_mut()?;
    if gpu {
        if let Some(f) = src.latest_gpu_frame() {
            return Some(f);
        }
    }
    src.latest_frame()
}

/// Whether any cached source produced a new picture since the last call, or cannot say.
///
/// This is the cheap half of the static gate: a source that reuses its frame buffer on an unchanged
/// picture (`frame_serial` unchanged) does not force a compose. A source that cannot answer returns
/// `None`, which is treated as changed every frame — conservative, never a frozen picture.
fn sources_new_picture(cache: &mut HashMap<u64, CachedSource>) -> bool {
    let mut changed = false;
    for c in cache.values_mut() {
        // Only a source on screen can change the picture. A hidden one that is kept running (or
        // that cannot tell) must not hold the scene awake; showing it again draws by itself
        // (`visibility_changed`).
        if !c.activity.video {
            continue;
        }
        let (serial, cursor) = {
            let Some(src) = c.source.as_mut() else {
                continue;
            };
            src.poll();
            (src.frame_serial(), cursor_key(&**src))
        };
        if serial.is_none() || serial != c.frame_serial {
            changed = true;
            c.frame_serial = serial;
        }
        if cursor != c.cursor_key {
            changed = true;
            c.cursor_key = cursor;
        }
    }
    changed
}

fn cursor_key(src: &dyn ferrous_capture::Source) -> Option<(i32, i32, i32, i32, usize)> {
    #[cfg(windows)]
    {
        src.cursor_overlay().map(|o| {
            (
                o.position.0,
                o.position.1,
                o.origin.0,
                o.origin.1,
                Arc::as_ptr(&o.image) as usize,
            )
        })
    }
    #[cfg(not(windows))]
    {
        let _ = src;
        None
    }
}

/// Whether any item in the collection is inside a show/hide transition. Those animate by time, not
/// by a source frame, so the static gate must keep composing while one runs.
fn presence_animating(scenes: &SceneCollection, cache: &HashMap<u64, CachedSource>) -> bool {
    scenes
        .scenes
        .iter()
        .flat_map(|scene| scene.items.iter())
        .any(|item| {
            let Some(c) = cache.get(&item.id) else {
                return false;
            };
            let Some((visible, at)) = c.shown else {
                return false;
            };
            if visible != item.visible {
                return true;
            }
            let transition = if item.visible {
                item.show_transition
            } else {
                item.hide_transition
            };
            transition.is_some_and(|tr| at.elapsed().as_millis() < u128::from(tr.ms))
        })
}

/// Whether a source on screen has a filter whose result changes while the source's own picture does
/// not: a scroll moves by time, a background mask arrives after the picture it belongs to, and a
/// plugin may do anything. The still-scene gate must keep composing for them.
fn filters_animating(scenes: &SceneCollection, cache: &HashMap<u64, CachedSource>) -> bool {
    use ferrous_core::filters::VideoFilter;
    scenes
        .scenes
        .iter()
        .flat_map(|scene| scene.items.iter())
        .filter(|item| cache.get(&item.id).is_some_and(|c| c.activity.video))
        .flat_map(|item| item.video_filters.iter())
        .any(|f| {
            f.enabled
                && match &f.filter {
                    VideoFilter::Scroll { speed_x, speed_y } => *speed_x != 0.0 || *speed_y != 0.0,
                    VideoFilter::BackgroundRemoval { .. } | VideoFilter::Plugin { .. } => true,
                    VideoFilter::ChromaKey { .. }
                    | VideoFilter::ColorCorrection { .. }
                    | VideoFilter::Lut { .. } => false,
                }
        })
}

/// Adds a composition's per-layer costs to each item's frame accumulator.
fn attribute(cache: &mut HashMap<u64, CachedSource>, ids: &[u64], out: &ferrous_render::Composed) {
    for (i, id) in ids.iter().enumerate() {
        if let Some(c) = cache.get_mut(id) {
            c.acc.1 += out.cpu_ms.get(i).copied().unwrap_or(0.0);
            c.acc.2 += out.gpu_ms.get(i).copied().unwrap_or(0.0);
        }
    }
}

/// Composes a scene on the vertical canvas using its vertical layout.
#[allow(clippy::too_many_arguments)]
fn compose_vertical<'a>(
    scene: &'a ferrous_core::Scene,
    all: &'a SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    canvas: (u32, u32),
    main: (u32, u32),
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> VideoFrame {
    let gathered = vertical_layers(
        scene, all, cache, compositor, canvas, main, warnings, overrides,
    );
    let out = compositor.compose_timed_sprites(&gathered.layers(), &gathered.sprites());
    attribute(cache, &gathered.ids, &out);
    out.frame
}

/// The layers of a scene's vertical layout, without composing them (a transition mixes two sets).
#[allow(clippy::too_many_arguments)]
fn vertical_layers<'a>(
    scene: &'a ferrous_core::Scene,
    all: &'a SceneCollection,
    cache: &mut HashMap<u64, CachedSource>,
    compositor: &mut Renderer,
    canvas: (u32, u32),
    main: (u32, u32),
    warnings: &mut NestWarnings,
    overrides: &ferrous_render::TransformOverrides,
) -> SceneLayers {
    // An inner scene is the wide picture it is everywhere else, not one cut to this canvas.
    compositor.set_nested_size(main);
    // The vertical scene is a scene the user sees as the top level, so it starts the nesting path.
    let mut path = vec![scene.name.as_str()];
    let mut slots: Vec<(
        VideoFrame,
        ferrous_core::Transform,
        Vec<ferrous_render::filters::GpuFilter>,
    )> = Vec::new();
    let mut ids: Vec<u64> = Vec::new();
    let mut sprite_sets: Vec<Vec<ferrous_render::Sprite>> = Vec::new();
    let mut jobs: Vec<FilterJob<'_>> = Vec::new();
    for (item, group) in scene.walk() {
        let nested = matches!(item.source, SourceConfig::Scene { .. });
        if let SourceConfig::Scene { name } = &item.source {
            let (t, visible) = scene.vertical_layout_in(item, &group, canvas, main);
            let t = overrides
                .get(ferrous_render::CanvasTarget::Vertical, item.id)
                .unwrap_or(t);
            let inner = all
                .scenes
                .iter()
                .find(|s| s.name == *name && s.name != scene.name);
            if let Some(inner) = inner.filter(|inner| {
                visible && draws_in_place(inner, all, cache, item, &t, main, canvas, 0)
            }) {
                let map = GroupMap {
                    x: t.x,
                    y: t.y,
                    scale: t.scale_x,
                };
                let mut gathered = scene_layers_at(
                    inner,
                    Some(all),
                    cache,
                    compositor,
                    1,
                    &mut path,
                    warnings,
                    None,
                    &ferrous_render::TransformOverrides::new(),
                    Some(map),
                );
                if let Some(c) = cache.get_mut(&item.id) {
                    c.size = main;
                    c.filter_error = None;
                }
                gathered.shift_sprites(slots.len());
                slots.append(&mut gathered.slots);
                sprite_sets.append(&mut gathered.sprites);
                ids.append(&mut gathered.ids);
                continue;
            }
        }
        let frame = if let SourceConfig::Scene { name } = &item.source {
            all.scenes
                .iter()
                .find(|s| s.name == *name && s.name != scene.name)
                .map(|inner| {
                    compose_nested(
                        inner,
                        Some(all),
                        cache,
                        compositor,
                        1,
                        &mut path,
                        warnings,
                        overrides,
                    )
                })
        } else {
            let gpu = (compositor.takes_gpu_frames() || compositor.takes_nv12_frames())
                && gpu_resident_ok(&item.video_filters);
            let mut f = item_frame_with(cache, item, gpu);
            if f.as_ref()
                .is_some_and(|f| f.is_gpu_only() && !compositor.accepts_gpu_frame(f))
            {
                f = item_frame_with(cache, item, false);
            }
            f
        };
        let Some(f) = frame else { continue };
        // The size the UI hit-tests with and OBS-imported layouts resolve against. The main canvas
        // records it too, but it isn't composed while only the vertical canvas is on screen.
        // Auto-sized browser frames are smaller than the page, so report the page's size.
        let native = auto_browser_native(item, Some(all));
        if let Some(c) = cache.get_mut(&item.id) {
            c.size = if nested {
                main
            } else {
                native.unwrap_or((f.width, f.height))
            };
        }
        let (t, visible) = scene.vertical_layout_in(item, &group, canvas, main);
        if visible {
            // A gesture on the vertical pane carries its own canvas: the override is expressed in
            // this canvas's space, so it replaces the resolved vertical placement (and only for an
            // item the vertical layout draws at all — an override never makes a hidden one appear).
            let t = overrides
                .get(ferrous_render::CanvasTarget::Vertical, item.id)
                .unwrap_or(t);
            // The canvas may be composed smaller than it is laid out.
            let t = compositor.scale_transform(t);
            let t = if nested {
                whole_canvas(t, main, (f.width, f.height))
            } else {
                t
            };
            let mut plan = Vec::new();
            if item.video_filters.iter().any(|f| f.enabled) {
                // A nested scene's frame was composed on the CPU and is filtered on the CPU too,
                // like its main-canvas counterpart; that keeps the vertical path's GPU passes flat.
                let planned = if compositor.is_gpu() && !nested {
                    cache.get_mut(&item.id).and_then(|c| {
                        c.filters
                            .plan(&f, &item.video_filters)
                            .map(|(p, err)| (c, p, err))
                    })
                } else {
                    None
                };
                match planned {
                    Some((c, p, err)) => {
                        c.filter_error = err;
                        plan = p;
                    }
                    None => jobs.push(FilterJob {
                        slot: slots.len(),
                        id: item.id,
                        frame: f.to_bgra(),
                        filters: &item.video_filters,
                        preview: false,
                    }),
                }
            } else if let Some(c) = cache.get_mut(&item.id) {
                c.filter_error = None;
            }
            let cursor = cache
                .get_mut(&item.id)
                .and_then(|c| cursor_sprite(c, &f, &t, slots.len()))
                .into_iter()
                .collect::<Vec<_>>();
            let draw_t = transform_for_frame(item, &f, Some(all), t);
            slots.push((f, draw_t, plan));
            sprite_sets.push(cursor);
            ids.push(item.id);
        }
    }
    for (slot, out) in run_filters(cache, jobs) {
        slots[slot].0 = out;
    }
    SceneLayers {
        slots,
        ids,
        sprites: sprite_sets,
    }
}

/// Turns a source's own notice into an engine event. The channel is bounded and `try_send` never
/// waits, so a chatty source can't hold up the render thread.
fn notice_sink(events: &Sender<EngineEvent>) -> ferrous_capture::NoticeSink {
    let events = events.clone();
    Arc::new(move |n: ferrous_capture::SourceNotice| {
        let _ = events.try_send(match n {
            ferrous_capture::SourceNotice::Info(m) => EngineEvent::Info(m),
            ferrous_capture::SourceNotice::Error(m) => EngineEvent::Error(m),
        });
    })
}

struct SourceEnv {
    fps: u32,
    ffmpeg: PathBuf,
    mixer: Arc<Mixer>,
    /// Where a source's own notices (a restarted plugin host) go, as engine events.
    events: Sender<EngineEvent>,
    /// Scene items the UI asked to retry; drained here, on the render thread.
    retry: Arc<Mutex<HashSet<u64>>>,
    /// Running Link receivers by scene item id, so the UI thread can read their quality window.
    link_receivers: Arc<Mutex<LinkReceivers>>,
    /// The program canvas (base resolution), for resolving vertical layouts.
    canvas: (u32, u32),
    /// The vertical canvas, when one is configured.
    vertical_canvas: Option<(u32, u32)>,
}

/// The page size an auto-sized browser item is laid out at (its configured viewport), following a
/// Source Clone to the original item.
fn auto_browser_native(
    item: &ferrous_core::SceneItem,
    all: Option<&SceneCollection>,
) -> Option<(u32, u32)> {
    let source = match &item.source {
        SourceConfig::Clone { source } => {
            &all?
                .scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == *source)?
                .source
        }
        source => source,
    };
    match source {
        SourceConfig::Browser {
            width,
            height,
            auto_size: true,
            ..
        } => Some(((*width).clamp(16, 3840), (*height).clamp(16, 2160))),
        _ => None,
    }
}

/// The transform to hand the compositor for `frame`. An auto-sized browser captures fewer pixels
/// than its page's viewport, so scale and crop are mapped back into the page's own pixels: the
/// picture lands exactly where the full-size capture did.
fn transform_for_frame(
    item: &ferrous_core::SceneItem,
    frame: &VideoFrame,
    all: Option<&SceneCollection>,
    t: ferrous_core::Transform,
) -> ferrous_core::Transform {
    let Some((nw, nh)) = auto_browser_native(item, all) else {
        return t;
    };
    if frame.width == 0
        || frame.height == 0
        || (frame.width, frame.height) == (nw.max(1), nh.max(1))
    {
        return t;
    }
    let (kx, ky) = (
        nw as f32 / frame.width as f32,
        nh as f32 / frame.height as f32,
    );
    // The item's crop is in page pixels; the frame has fewer, so map it down too.
    let crop = [
        (t.crop[0] as f32 / kx).round() as u32,
        (t.crop[1] as f32 / ky).round() as u32,
        (t.crop[2] as f32 / kx).round() as u32,
        (t.crop[3] as f32 / ky).round() as u32,
    ];
    ferrous_core::Transform {
        scale_x: t.scale_x * kx,
        scale_y: t.scale_y * ky,
        crop,
        ..t
    }
}

/// The scale a browser item is shown at: the larger of its program and vertical placements.
fn shown_scale(
    item: &ferrous_core::SceneItem,
    group: &ferrous_core::GroupState,
    scene: &ferrous_core::Scene,
    env: &SourceEnv,
) -> (f32, f32) {
    // A grouped item sits inside its group(s): their uniform scale multiplies its own.
    let t = if group.grouped {
        group.map.apply(&item.transform)
    } else {
        item.transform
    };
    let mut scale = (t.scale_x, t.scale_y);
    if let Some(vc) = env.vertical_canvas {
        let (vt, _) = scene.vertical_layout_in(item, group, vc, env.canvas);
        scale.0 = scale.0.max(vt.scale_x);
        scale.1 = scale.1.max(vt.scale_y);
    }
    scale
}

/// The capture size for every auto-sized browser, keyed by its item id. A Source Clone shares the
/// original's capture, so the largest placement of any clone (and of the original) decides it: a
/// big clone must not end up upscaling a capture sized for a small original.
fn auto_capture_sizes(scenes: &SceneCollection, env: &SourceEnv) -> HashMap<u64, (u32, u32)> {
    let mut max_scale: HashMap<u64, (f32, f32)> = HashMap::new();
    let mut native: HashMap<u64, (u32, u32)> = HashMap::new();
    for scene in &scenes.scenes {
        for (item, group) in scene.walk() {
            let (id, source) = match &item.source {
                SourceConfig::Clone { source } => {
                    let Some(original) = scenes
                        .scenes
                        .iter()
                        .flat_map(|s| &s.items)
                        .find(|i| i.id == *source)
                    else {
                        continue;
                    };
                    if !matches!(
                        original.source,
                        SourceConfig::Browser {
                            auto_size: true,
                            ..
                        }
                    ) {
                        continue;
                    }
                    (*source, &original.source)
                }
                source @ SourceConfig::Browser {
                    auto_size: true, ..
                } => (item.id, source),
                _ => continue,
            };
            let SourceConfig::Browser { width, height, .. } = source else {
                continue;
            };
            native.insert(id, ((*width).clamp(16, 3840), (*height).clamp(16, 2160)));
            let scale = shown_scale(item, &group, scene, env);
            let e = max_scale.entry(id).or_insert((0.0, 0.0));
            e.0 = e.0.max(scale.0);
            e.1 = e.1.max(scale.1);
        }
    }
    native
        .into_iter()
        .map(|(id, size)| {
            let scale = max_scale.get(&id).copied().unwrap_or((1.0, 1.0));
            (id, ferrous_core::scene::browser_capture_size(size, scale))
        })
        .collect()
}

/// Starts a source, auto-sizing browsers through their live capture handle.
fn start_config_source(
    config: &SourceConfig,
    ctx: &ferrous_capture::SourceContext,
    auto_capture: Option<(u32, u32)>,
) -> StartResult {
    if let SourceConfig::Browser {
        url,
        width,
        height,
        fps,
        css,
        auto_size: true,
    } = config
    {
        let fps = if ctx.fps > 0 {
            (*fps).min(ctx.fps)
        } else {
            *fps
        };
        let capture = auto_capture.unwrap_or((*width, *height));
        let (source, size) = ferrous_capture::browser::BrowserSource::start_auto(
            url,
            (*width, *height),
            capture,
            fps,
            css,
        )?;
        return Ok(LaunchedSource {
            source: Box::new(source.on_canvas(ctx.fps)),
            capture: Some(size),
        });
    }
    Ok(LaunchedSource {
        source: ferrous_capture::create_source(config, ctx)?,
        capture: None,
    })
}

/// Finds the scene item `query` names (by id or case-insensitive name) and the running receiver
/// published for it.
#[cfg(test)]
fn resolve_link_receiver<'a>(
    scenes: &'a SceneCollection,
    receivers: &LinkReceivers,
    query: &str,
) -> Result<(&'a ferrous_core::SceneItem, Arc<dyn LinkQualitySource>), LinkQualityError> {
    let query = query.trim();
    let by_id = query.parse::<u64>().ok();
    let item = scenes
        .scenes
        .iter()
        .flat_map(|scene| &scene.items)
        .find(|item| by_id.is_some_and(|id| item.id == id) || item.name.eq_ignore_ascii_case(query))
        .ok_or_else(|| LinkQualityError::UnknownSource(query.to_string()))?;
    if !matches!(item.source, SourceConfig::LinkReceiver { .. }) {
        return Err(LinkQualityError::NotALinkReceiver(item.name.clone()));
    }
    let stats = receivers
        .get(&item.id)
        .cloned()
        .ok_or_else(|| LinkQualityError::NotRunning(item.name.clone()))?;
    Ok((item, stats))
}

/// One Link receiver's snapshot for the UI: the item identity plus the live state and the quality
/// window right now.
fn link_receiver_quality_of(
    item: &ferrous_core::SceneItem,
    stats: &dyn LinkQualitySource,
) -> LinkReceiverQuality {
    LinkReceiverQuality {
        id: item.id,
        name: item.name.clone(),
        sender: match &item.source {
            SourceConfig::LinkReceiver { sender, .. } => sender.clone(),
            _ => String::new(),
        },
        state: stats.state(),
        quality: stats.quality(),
    }
}

/// Publishes (or clears) the receiver handle for one scene item after a source sync pass. Holding a
/// source's stats keeps no source it doesn't already own alive: `ReceiverStats` is an `Arc` the
/// receiver shares with its thread, and a cleared entry is dropped here.
fn publish_link_receiver(env: &SourceEnv, id: u64, source: Option<&dyn Source>) {
    let stats = source.and_then(Source::link_receiver_stats);
    let mut receivers = env.link_receivers.lock();
    match stats {
        Some(stats) => {
            let stats: Arc<dyn LinkQualitySource> = stats;
            receivers.insert(id, stats);
        }
        None => {
            receivers.remove(&id);
        }
    }
}

/// Compatibility wrapper for tests: a caller that does not distinguish audio-only visibility treats
/// every shown item as video (the pre-finding-5 behaviour). The render loop calls
/// [`sync_sources_with_video`] with the precise set.
#[cfg(test)]
fn sync_sources(
    cache: &mut HashMap<u64, CachedSource>,
    scenes: &SceneCollection,
    env: &SourceEnv,
    shown: &HashSet<u64>,
) -> bool {
    sync_sources_with_video(cache, scenes, env, shown, shown)
}

/// Creates, recreates and drops sources so the cache matches every item in
/// every scene. Sources stay warm across scene switches, like OBS.
fn sync_sources_with_video(
    cache: &mut HashMap<u64, CachedSource>,
    scenes: &SceneCollection,
    env: &SourceEnv,
    shown: &HashSet<u64>,
    video: &HashSet<u64>,
) -> bool {
    let mut resumed = false;
    // A retry the UI asked for: the source restarts itself (a plugin host that gave up), so the
    // engine neither drops nor recreates it and the held picture survives.
    let retry: Vec<u64> = env.retry.lock().drain().collect();
    for id in retry {
        if let Some(s) = cache.get_mut(&id).and_then(|c| c.source.as_mut()) {
            if s.retry() {
                log::info!("source {id}: retry requested");
            }
        }
    }
    // What the groups above a member do to its fader and mute (empty when there are no groups).
    let group_audio = scenes.group_audio();
    let mut wanted: HashMap<u64, &ferrous_core::SceneItem> = HashMap::new();
    for scene in &scenes.scenes {
        for item in &scene.items {
            wanted.insert(item.id, item);
        }
    }
    // Sources (and filter chains) can take hundreds of milliseconds to drop; do it off the render
    // thread, like failed outputs.
    let mut retired_sources: Vec<Box<dyn Source>> = Vec::new();
    let mut retired_entries: Vec<CachedSource> = Vec::new();
    let auto_sizes = auto_capture_sizes(scenes, env);
    let gone: Vec<u64> = cache
        .keys()
        .filter(|id| !wanted.contains_key(id))
        .copied()
        .collect();
    for id in gone {
        if let Some(c) = cache.remove(&id) {
            env.link_receivers.lock().remove(&id);
            retired_entries.push(c);
        }
    }
    for (id, item) in wanted {
        let config = &item.source;
        let auto_capture = auto_sizes.get(&id).copied();
        let entry = cache.entry(id).or_insert_with(|| {
            let filters = ferrous_render::filters::VideoFilterChain::default();
            // FILTERS-AB: the A/B chain is a second chain on this item (its own LUT cache, so the
            // two plans never alternate a single one-entry cache), and it shares the applied
            // chain's background-removal model: one ONNX worker per item, never two.
            let mut filters_preview = ferrous_render::filters::VideoFilterChain::default();
            filters_preview.set_matte_share(filters.matte_share());
            CachedSource {
                config: config.clone(),
                source: None,
                capture: None,
                last_attempt: Instant::now() - Duration::from_secs(60),
                error: None,
                size: (0, 0),
                audio: None,
                audio_applied: None,
                filters,
                filters_preview,
                filter_error: None,
                perf: SourcePerf::default(),
                acc: (0.0, 0.0, 0.0, false),
                idle_since: None,
                starting: None,
                shown: None,
                #[cfg(windows)]
                cursor: None,
                frame_serial: None,
                cursor_key: None,
                activity: ferrous_capture::SourceActivity::VISIBLE,
            }
        });
        // Sources nobody can see stop after a grace period (and don't start). A monitored source
        // is needed even off-canvas: monitoring is what keeps it audible (and OBS keeps such a
        // source active too), so it must not sleep after `IDLE_GRACE`.
        let needed = item.keep_running
            || shown.contains(&id)
            || item.audio_monitor != 0
            || matches!(
                config,
                SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group
            );
        let sleeping = if needed {
            entry.idle_since = None;
            false
        } else {
            let since = *entry.idle_since.get_or_insert_with(Instant::now);
            since.elapsed() >= IDLE_GRACE
        };
        // What this item's video/audio needs, before any start: a source created below is told the
        // current state at the end of this pass (AUDIT-CAPTURE finding 5).
        let activity = source_activity(item, video.contains(&id), shown.contains(&id));
        if sleeping {
            entry.starting = None;
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                log::debug!("source {id} ({}) idle, stopped", item.name);
                retired_sources.push(s);
            }
            // Release the mixer channel too: otherwise its filters keep processing silence forever.
            entry.audio = None;
            entry.audio_applied = None;
            entry.config = config.clone();
            env.link_receivers.lock().remove(&id);
            continue;
        }
        if entry.config != *config {
            // Some sources (OBS plugins, browser pages) take new settings without a restart.
            let updated = entry.source.as_mut().is_some_and(|s| s.update(config));
            entry.config = config.clone();
            if !updated {
                entry.capture = None;
                if let Some(s) = entry.source.take() {
                    retired_sources.push(s);
                }
                entry.starting = None;
                entry.last_attempt = Instant::now() - Duration::from_secs(60);
            }
        }
        let dead = entry.source.as_ref().is_some_and(|s| !s.is_alive());
        if dead {
            entry.capture = None;
            if let Some(s) = entry.source.take() {
                retired_sources.push(s);
            }
        }
        // The item was resized (or the vertical layout changed): take the new capture size while
        // the page keeps running, its layout and state untouched.
        if let (Some(size), Some(capture)) = (auto_capture, &entry.capture) {
            capture.set(size.0, size.1);
        }
        if matches!(
            config,
            SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group
        ) {
            continue; // composed by the engine itself (a group draws nothing of its own)
        }
        // A plugin the background scan hasn't published yet is *pending*, not broken: leave the
        // source alone for a frame (the scan publishes as it loads, so this normally lasts no
        // longer than the first few frames) instead of failing with "isn't installed".
        if let SourceConfig::Plugin { plugin, .. } = config {
            if ferrous_plugins::awaiting(plugin) {
                continue;
            }
        }
        // A start on a helper thread: take its result once it's there.
        if let Some(p) = &entry.starting {
            match p.rx.try_recv() {
                Ok(res) => {
                    let p = entry.starting.take().expect("checked above");
                    if p.config == *config {
                        finish_start(entry, item, res, p.channel, &env.events);
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
                Err(crossbeam_channel::TryRecvError::Disconnected) => entry.starting = None,
            }
        }
        // Not yet seen: wait to be shown rather than starting it.
        if entry.source.is_none()
            && entry.starting.is_none()
            && needed
            && entry.last_attempt.elapsed() >= Duration::from_secs(2)
        {
            entry.last_attempt = Instant::now();
            let has_audio = may_have_audio(config);
            let channel = has_audio.then(|| {
                env.mixer
                    .source_channel(&format!("source-{id}"), &item.name)
            });
            let sink: Option<ferrous_capture::AudioSink> = channel.clone().map(|c| {
                let f: ferrous_capture::AudioSink =
                    Arc::new(move |samples: &[f32]| c.push(samples));
                f
            });
            let ctx = ferrous_capture::SourceContext {
                ffmpeg: env.ffmpeg.clone(),
                audio: sink,
                item_id: id,
                fps: env.fps,
                notice: Some(notice_sink(&env.events)),
            };
            if starts_instantly(config) {
                let res = start_config_source(config, &ctx, auto_capture);
                finish_start(entry, item, res, channel, &env.events);
            } else {
                let (tx, rx) = crossbeam_channel::bounded::<StartResult>(1);
                let cfg = config.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("start source {id}"))
                    .spawn(move || {
                        // Nobody waiting any more: the source is dropped here.
                        let _ = tx.send(start_config_source(&cfg, &ctx, auto_capture));
                    });
                match spawned {
                    Ok(_) => {
                        entry.starting = Some(PendingStart {
                            config: config.clone(),
                            channel,
                            rx,
                        })
                    }
                    Err(e) => finish_start(entry, item, Err(e.into()), channel, &env.events),
                }
            }
        }
        if entry.activity != activity {
            let previous = entry.activity;
            entry.activity = activity;
            if activity.video && !previous.video {
                // A video resume must compose once even if the source's own serial would not move
                // (a source that had no frame to publish while hidden).
                resumed = true;
            }
        }
        if let Some(s) = entry.source.as_mut() {
            s.set_activity(activity);
        }
        if let Some(ch) = &entry.audio {
            ch.filters.lock().set(&item.audio_filters);
            // Apply the item's audio block only when it changed since the last pass: a channel-only
            // edit then sticks, while a collection reload/import/undo still reaches the channel.
            let block = AudioBlock::of(item).through_groups(group_audio.get(&id));
            if entry.audio_applied != Some(block) {
                block.apply(ch);
                entry.audio_applied = Some(block);
            }
            if *ch.name.lock() != item.name {
                *ch.name.lock() = item.name.clone();
            }
        }
        // A running link receiver's quality is published for the UI thread; any other source (and a
        // link receiver that stopped) clears its entry.
        publish_link_receiver(env, id, entry.source.as_deref());
    }
    if !retired_sources.is_empty() || !retired_entries.is_empty() {
        let _ = std::thread::Builder::new()
            .name("source-stop".into())
            .spawn(move || {
                // Filter chains and sources may join threads or kill helper processes.
                drop(retired_entries);
                for s in retired_sources {
                    drop(s);
                }
            });
    }
    resumed
}

/// Puts a newly started source (or its error) in place.
fn finish_start(
    entry: &mut CachedSource,
    item: &ferrous_core::SceneItem,
    res: StartResult,
    channel: Option<Arc<ferrous_audio::AudioChannel>>,
    events: &Sender<EngineEvent>,
) {
    match res {
        Ok(started) => {
            entry.source = Some(started.source);
            entry.capture = started.capture;
            entry.error = None;
            if let Some(ch) = &channel {
                ch.set_volume(item.audio_volume);
                ch.set_muted(item.audio_muted);
            }
            entry.audio = channel;
            // A (re)started source re-applies the whole item block on the next pass, not just the
            // volume/mute set here (which avoids a full-volume blip before that pass).
            entry.audio_applied = None;
        }
        Err(e) => {
            let text = e.to_string();
            // Only a change of text is reported: the 2 s retry of a missing device must not raise
            // one event per attempt. The text stays `ferrous_source_info`'s, prefixed with the
            // source name so a toast says which one. Plugin hosts already report "attempt N/5"
            // through their own notice channel, so a failing plugin is not duplicated here.
            if entry.error.as_deref() != Some(text.as_str()) {
                log::warn!("source {}: {e}", item.id);
                let plugin = matches!(
                    item.source,
                    ferrous_core::SourceConfig::Plugin { .. }
                        | ferrous_core::SourceConfig::ObsPlugin { .. }
                );
                if !plugin {
                    let _ = events.try_send(EngineEvent::Error(format!("{}: {text}", item.name)));
                }
            }
            entry.error = Some(text);
        }
    }
}

/// The failure an output recorded, with the existing class taxonomy, and a fallback message when
/// FFmpeg exited without saying anything.
fn output_failure(out: &Output, fallback: &str) -> ferrous_output::OutputFailure {
    out.failure().unwrap_or(ferrous_output::OutputFailure {
        class: ferrous_output::FailureClass::Unknown,
        message: out.stats.error().unwrap_or_else(|| fallback.to_string()),
    })
}

fn output_kind_label(kind: OutputKind) -> &'static str {
    match kind {
        OutputKind::Record => "Recording",
        OutputKind::Replay => "Replay buffer",
        OutputKind::ReplayVertical => "Vertical replay buffer",
    }
}

/// E12: the stop report after a successful join describes the file the user actually has — the
/// `… (joined)` file — instead of the last recovered segment.
///
/// Only the *file totals* change: `bytes_written`, `frames_written` and `elapsed` come from the
/// joined file (its size on disk, the summed video packets a `-c copy` keeps, and the media length).
/// `status`, `error` and E4's `packets_dropped`/`gap_note` keep their meaning: they describe how the
/// recording ended, and a stop that failed or lost packets still says so.
///
/// The per-segment view is not lost: every original segment is left on disk unchanged (the join
/// never modifies them), and the join event names how many there were. This report deliberately
/// does not sum the segments' reports — only the last segment's report is stored, so the joined
/// totals are the honest figure, and the segment files are the per-segment record.
fn joined_stop_report(
    last_segment: &StopReport,
    joined: &ferrous_output::JoinOutcome,
) -> StopReport {
    StopReport {
        bytes_written: joined.bytes,
        frames_written: joined.frames,
        elapsed: Duration::from_secs_f64(joined.duration_secs),
        ..last_segment.clone()
    }
}

/// Writes the joined totals into the stored terminal report (the main recording, or the vertical
/// companion). Returns the updated report when one was stored, so the caller can re-emit the
/// terminal event; `None` means the output failed for good before a final stop (no report to fix).
fn apply_joined_totals(
    outputs: &Mutex<Outputs>,
    vertical: bool,
    joined: &ferrous_output::JoinOutcome,
) -> Option<StopReport> {
    let mut o = outputs.lock();
    let slot = if vertical {
        &mut o.record_vertical_last_stop
    } else {
        &mut o.record_last_stop
    };
    let updated = slot.as_ref().map(|last| joined_stop_report(last, joined));
    if let Some(report) = &updated {
        *slot = Some(report.clone());
    }
    updated
}

/// Joins a finished recording's recovered segments into `… (joined).mkv` (the M3 follow-up).
///
/// Runs on a helper thread only: it probes whole files and copies them with FFmpeg's concat
/// demuxer, so it must never touch the render thread. Progress and completion are events; every
/// original segment is left exactly as it was, and a failed join leaves them as the answer.
///
/// On success the stored `last_stop` is rewritten to describe the joined file (E12) and the terminal
/// event is re-emitted, so a shell that polls after the join shows the joined bytes/frames rather
/// than the last segment's.
fn join_finished_recording(shared: &Shared, target: RecordJoinTarget) {
    let events = &shared.events;
    if !target.enabled {
        return;
    }
    let segments = ferrous_output::recording_segments(&target.base);
    if segments.len() < 2 {
        return; // a normal stop: one segment, nothing to join
    }
    let output = ferrous_output::joined_recording_path(&target.base);
    let _ = events.try_send(EngineEvent::Info(format!(
        "Joining {} recording segments into {}…",
        segments.len(),
        output.display()
    )));
    let mut reported = 0u8;
    let mut progress = |percent: u8| {
        if percent >= 100 || percent >= reported.saturating_add(10) {
            reported = percent;
            let _ = events.try_send(EngineEvent::Info(format!(
                "Joining recovered recording: {percent}%"
            )));
        }
    };
    match ferrous_output::join_recording_segments(&target.ffmpeg, &target.base, &mut progress) {
        Ok(Some(joined)) => {
            // The file the user has is the joined one: replace the stored report's totals and
            // re-emit its terminal event when the stop itself was clean (E12).
            if let Some(report) = apply_joined_totals(&shared.outputs, false, &joined) {
                if report.is_ok() {
                    let _ = events.try_send(saved_event(
                        format!("Recording saved: {}", joined.output.display()),
                        &report,
                    ));
                }
            }
            let _ = events.try_send(EngineEvent::Info(format!(
                "Recording joined: {} ({} segments, {} frames, {}) — the stop report now describes \
                 this file; the originals were kept",
                joined.output.display(),
                joined.segments.len(),
                joined.frames,
                joined.bytes
            )));
        }
        Ok(None) => {}
        Err(error) => {
            let _ = events.try_send(EngineEvent::Error(format!(
                "Recording join failed: {error}"
            )));
        }
    }
    // The vertical companion is joined too: a recovered pair should end as one 9:16 file, not as a
    // joined main beside two vertical segments. The list is derived from the main segments (see
    // `vertical_segments`), so the configured vertical path only says whether one existed.
    if target.vertical_base.is_some() {
        let mut reported = 0u8;
        let mut progress = |percent: u8| {
            if percent >= 100 || percent >= reported.saturating_add(20) {
                reported = percent;
                let _ = events.try_send(EngineEvent::Info(format!(
                    "Joining recovered vertical recording: {percent}%"
                )));
            }
        };
        match ferrous_output::join_vertical_segments(&target.ffmpeg, &target.base, &mut progress) {
            Ok(Some(joined)) => {
                if let Some(report) = apply_joined_totals(&shared.outputs, true, &joined) {
                    if report.is_ok() {
                        let _ = events.try_send(saved_event(
                            format!("Vertical recording saved: {}", joined.output.display()),
                            &report,
                        ));
                    }
                }
                let _ = events.try_send(EngineEvent::Info(format!(
                    "Vertical recording joined: {} ({} segments, {} frames, {}) — the stop report \
                     now describes this file; the originals were kept",
                    joined.output.display(),
                    joined.segments.len(),
                    joined.frames,
                    joined.bytes
                )));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = events.try_send(EngineEvent::Error(format!(
                    "Vertical recording join failed: {error}"
                )));
            }
        }
    }
}

/// Decides whether a failed record/replay output gets a bounded restart, and sends the one event
/// that explains the decision. `previous` is the recovery the failed output came from, when it was
/// itself a restart (attempts then continue and the replay generation advances).
fn plan_recovery(
    shared: &Shared,
    previous: Option<OutputRecovery>,
    kind: OutputKind,
    cfg: OutputConfig,
    failure: ferrous_output::OutputFailure,
    now: Instant,
) -> Option<OutputRecovery> {
    let label = output_kind_label(kind);
    // A device rebuild is not the output's fault: restart now, as a fresh streak.
    let rebuilt = rebuild_caused(&failure.message);
    // A recovered output that survived its healthy window starts a fresh streak.
    let prior = previous.filter(|p| p.healthy_at.is_none_or(|t| now < t));
    let attempts = if rebuilt {
        0
    } else {
        prior.as_ref().map_or(0, |p| p.attempts)
    };
    if !rebuilt && !ferrous_output::is_recoverable(&failure) {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped ({}): {} - not restarting",
            failure.class, failure.message
        )));
        return None;
    }
    // The GPU's concurrent-session limit is a configuration failure wearing a device error's
    // clothes (`ferrous_output` classifies the driver's "out of memory (10)" as `device`). Retrying
    // opens another session that fails the same way, one, two, four and eight seconds apart, while
    // the cause is simply that something else already holds the sessions. Name the cause and the fix
    // and stop (E6).
    if let Some(hint) = permanent_refusal(&failure, rebuilt) {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped: the GPU's NVENC session limit is reached - {hint} - not restarting"
        )));
        return None;
    }
    if !rebuilt && attempts >= ferrous_output::MAX_OUTPUT_RECOVERIES {
        let _ = shared.events.try_send(EngineEvent::Error(format!(
            "{label} stopped ({}): {} — gave up after {attempts} recovery attempts",
            failure.class, failure.message
        )));
        return None;
    }
    let delay = if rebuilt {
        Duration::ZERO
    } else {
        ferrous_output::recovery_delay(attempts + 1)
    };
    let _ = shared.events.try_send(EngineEvent::Error(format!(
        "{label} stopped ({}): {} — restarting in {:.0} s (attempt {}/{})",
        failure.class,
        failure.message,
        delay.as_secs_f64(),
        attempts + 1,
        ferrous_output::MAX_OUTPUT_RECOVERIES
    )));
    Some(OutputRecovery {
        cfg,
        // The generation the failed output used was 1 for the original buffer; the restart writes
        // into the next one.
        generation: prior.as_ref().map_or(2, |p| p.generation + 1),
        attempts,
        at: now + delay,
        starting: false,
        healthy_at: None,
        failure,
    })
}

/// Notices outputs that stopped and schedules reconnects. Runs on the render thread, so it only looks
/// at state: starting FFmpeg (and, for zero-copy, asking this very thread for a GPU encoder) happens on
/// a helper thread, and the outputs lock is never held while something starts.
fn supervise(shared: &Arc<Shared>, audio: &Arc<AudioEngine>) {
    // A Save queued during a replay restart: run it once the new ring has filled, or give it up.
    let step = take_due_replay_save(&mut shared.outputs.lock(), Instant::now());
    match step {
        QueuedSaveStep::Wait => {}
        QueuedSaveStep::Run(queued, dir, vdir) => (queued.run)(dir, vdir),
        QueuedSaveStep::Cancel(queued) => {
            (queued.cancel)("the replay buffer did not produce a clip after restarting".into())
        }
    }
    let mut starts: Vec<Restart> = Vec::new();
    // Failed outputs are stopped off the render thread: dropping one waits for its FFmpeg
    // process/threads (up to the 15 s stop grace), which would freeze every output and the UI.
    let mut retired: Vec<Retired> = Vec::new();
    let now = Instant::now();
    {
        let mut o = shared.outputs.lock();
        // Extra destinations: report drops and reconnect (up to MAX_RECONNECTS).
        for e in o.extras.iter_mut() {
            if e.output.as_ref().is_some_and(|out| !out.is_running()) {
                let out = e.output.take().unwrap();
                let err = out
                    .stats
                    .error()
                    .unwrap_or_else(|| "connection closed".into());
                let _ = shared.events.try_send(EngineEvent::Error(format!(
                    "{} disconnected: {err}",
                    e.name
                )));
                let rebuilt = rebuild_caused(&err);
                if rebuilt {
                    e.attempts = 0;
                }
                e.retry_at = Some(
                    now + if rebuilt {
                        Duration::ZERO
                    } else {
                        RECONNECT_DELAY
                    },
                );
                retired.push(Retired { out, dir: None });
            }
            if e.output.is_none() && !e.starting && e.retry_at.is_some_and(|t| now >= t) {
                e.attempts += 1;
                e.starting = true;
                starts.push(Restart::Extra {
                    name: e.name.clone(),
                    vertical: e.vertical,
                    cfg: e.cfg.clone(),
                    attempt: e.attempts,
                });
            }
        }
        o.extras
            .retain(|e| e.output.is_some() || e.retry_at.is_some() || e.starting);
        // Replay (main and vertical): a ring is rebuilt from scratch in a new generation directory,
        // so no segment is ever appended to, overwritten or reused.
        if o.replay_vertical
            .as_ref()
            .is_some_and(|(r, _)| !r.is_running())
        {
            let (r, dir) = o.replay_vertical.take().unwrap();
            let failure = output_failure(&r, "FFmpeg exited");
            let previous = o.replay_vertical_retry.take();
            o.replay_vertical_retry = match o.replay_vertical_cfg.take() {
                Some(cfg) => plan_recovery(
                    shared,
                    previous,
                    OutputKind::ReplayVertical,
                    cfg,
                    failure,
                    now,
                ),
                None => {
                    let _ = shared.events.try_send(EngineEvent::Error(
                        "Vertical replay buffer stopped: its configuration is unavailable".into(),
                    ));
                    None
                }
            };
            retired.push(Retired {
                out: r,
                dir: Some(dir),
            });
        }
        if o.replay.as_ref().is_some_and(|(r, _)| !r.is_running()) {
            let (r, dir) = o.replay.take().unwrap();
            let failure = output_failure(&r, "FFmpeg exited");
            let previous = o.replay_retry.take();
            o.replay_retry = match o.replay_cfg.take() {
                Some(cfg) => plan_recovery(shared, previous, OutputKind::Replay, cfg, failure, now),
                None => {
                    let _ = shared.events.try_send(EngineEvent::Error(
                        "Replay buffer stopped: its configuration is unavailable".into(),
                    ));
                    None
                }
            };
            retired.push(Retired {
                out: r,
                dir: Some(dir),
            });
        }
        // Vertical recording companion: unlike every other output above, no bounded restart of its
        // own (`Outputs::record_vertical`'s doc comment) — a failure here is dropped and warned
        // about, and must never touch `record_retry` below (req #3: "a failure of the vertical file
        // must not kill the main recording").
        if o.record_vertical.as_ref().is_some_and(|r| !r.is_running()) {
            let v = o.record_vertical.take().unwrap();
            let _ = o.record_vertical_path.take();
            let failure = output_failure(&v, "FFmpeg exited");
            let _ = shared.events.try_send(EngineEvent::Error(format!(
                "Vertical recording stopped ({}): {}; the main recording continues",
                failure.class, failure.message
            )));
            retired.push(Retired { out: v, dir: None });
        }
        // Recording: the same bounded restart, but each attempt is a **new** segment next to the
        // failed file (which stays exactly as it was).
        if o.record.as_ref().is_some_and(|r| !r.is_running()) {
            let rec = o.record.take().unwrap();
            let failure = output_failure(&rec, "FFmpeg exited");
            let previous = o.record_retry.take();
            o.record_retry = match o.record_cfg.take() {
                Some(cfg) => plan_recovery(shared, previous, OutputKind::Record, cfg, failure, now),
                None => {
                    let _ = shared.events.try_send(EngineEvent::Error(
                        "Recording stopped: its configuration is unavailable".into(),
                    ));
                    None
                }
            };
            if o.record_retry.is_none() {
                // It stopped for good (non-recoverable or out of attempts): no path to report, but
                // the segments that were written are joined now, on a helper thread.
                o.record_path = None;
                if let Some(join) = o.record_base.take() {
                    let shared = Arc::clone(shared);
                    let _ = thread::Builder::new()
                        .name("recording-join".into())
                        .spawn(move || join_finished_recording(&shared, join));
                }
            }
            // Whether the main recording is recovering or done, its vertical companion cannot keep
            // going on its own: it would write a file with no main counterpart, and a restart
            // starts a fresh pair (`Restart::Record` restarts both). Stop and finalise it here,
            // off the render thread.
            if let Some(v) = o.record_vertical.take() {
                let v_path = o.record_vertical_path.take();
                let events = shared.events.clone();
                let _ = thread::Builder::new()
                    .name("vertical-record-stop".into())
                    .spawn(move || {
                        let result = v.stop();
                        match &result {
                            Ok(()) => {
                                let p = v_path.map(|p| p.display().to_string()).unwrap_or_default();
                                let _ = events.try_send(EngineEvent::Info(format!(
                                    "Vertical recording saved: {p}"
                                )));
                            }
                            Err(e) => {
                                let _ = events.try_send(EngineEvent::Error(format!(
                                    "Vertical recording failed to finalise: {e}"
                                )));
                            }
                        }
                    });
            }
            retired.push(Retired {
                out: rec,
                dir: None,
            });
        }
        if o.stream.as_ref().is_some_and(|s| !s.is_running()) {
            let stream = o.stream.take().unwrap();
            let err = stream
                .stats
                .error()
                .unwrap_or_else(|| "connection closed".into());
            let _ = shared
                .events
                .try_send(EngineEvent::Error(format!("Stream disconnected: {err}")));
            retired.push(Retired {
                out: stream,
                dir: None,
            });
            let cfg = shared.stream_config.lock().clone();
            let rebuilt = rebuild_caused(&err);
            let delay = if rebuilt {
                Duration::ZERO
            } else {
                RECONNECT_DELAY
            };
            match (cfg, o.stream_retry.as_mut()) {
                // Died again during a reconnect's probation: keep counting (a device rebuild is not
                // counted: it starts a fresh streak).
                (Some(_), Some(r)) => {
                    r.at = now + delay;
                    if rebuilt {
                        r.attempts = 0;
                    }
                }
                (Some(config), None) => {
                    o.stream_retry = Some(StreamRetry {
                        config,
                        attempts: 0,
                        at: now + delay,
                        starting: false,
                    })
                }
                (None, _) => o.stream_retry = None,
            }
        }
        // A record/replay restart on its backoff schedule (1/2/4/8 s). The attempt itself runs on
        // the helper thread below, like a stream reconnect.
        if o.record.is_none() {
            if let Some(r) = o.record_retry.as_mut() {
                if !r.starting && now >= r.at {
                    r.attempts += 1;
                    r.starting = true;
                    starts.push(Restart::Record {
                        cfg: r.cfg.clone(),
                        attempt: r.attempts,
                    });
                }
            }
        } else if o
            .record_retry
            .as_ref()
            .is_some_and(|r| r.healthy_at.is_some_and(|t| now >= t))
        {
            // The recovered recording survived its probation: a later failure starts at 1 s again.
            o.record_retry = None;
            let _ = shared.events.try_send(EngineEvent::Info(
                "Recording is stable again after recovering".into(),
            ));
        }
        // Replay restarts (main, then vertical), same backoff as record.
        for vertical in [false, true] {
            let (slot_empty, retry) = if vertical {
                (o.replay_vertical.is_none(), &mut o.replay_vertical_retry)
            } else {
                (o.replay.is_none(), &mut o.replay_retry)
            };
            if slot_empty {
                if let Some(r) = retry.as_mut() {
                    if !r.starting && now >= r.at {
                        r.attempts += 1;
                        r.starting = true;
                        starts.push(Restart::Replay {
                            cfg: r.cfg.clone(),
                            generation: r.generation,
                            vertical,
                            attempt: r.attempts,
                        });
                    }
                }
            } else if retry
                .as_ref()
                .is_some_and(|r| r.healthy_at.is_some_and(|t| now >= t))
            {
                *retry = None;
                let _ = shared.events.try_send(EngineEvent::Info(
                    "Replay buffer is stable again after recovering".into(),
                ));
            }
        }
        if o.stream.is_none() {
            if let Some(retry) = o.stream_retry.as_mut() {
                if !retry.starting && now >= retry.at {
                    retry.attempts += 1;
                    retry.starting = true;
                    starts.push(Restart::Stream {
                        cfg: retry.config.clone(),
                        attempt: retry.attempts,
                    });
                }
            }
        } else if let Some(r) = &o.stream_retry {
            // Reconnected stream has been stable past its probation window.
            if !r.starting && now >= r.at {
                o.stream_retry = None;
                let _ = shared
                    .events
                    .try_send(EngineEvent::Info("Stream reconnected".into()));
            }
        }
    }
    if !retired.is_empty() {
        for retired in retired {
            // Dropping waits for FFmpeg/threads; do it away from the render loop. A replay
            // directory is removed only after its FFmpeg has exited.
            let _ = thread::Builder::new()
                .name("output-stop".into())
                .spawn(move || {
                    let Retired { out, dir } = retired;
                    drop(out);
                    if let Some(dir) = dir {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                });
        }
    }
    if starts.is_empty() {
        return;
    }
    let (shared, audio) = (shared.clone(), audio.clone());
    let spawned = thread::Builder::new()
        .name("reconnect".into())
        .spawn(move || {
            for s in starts {
                restart(&shared, &audio, s);
            }
        });
    if let Err(e) = spawned {
        log::warn!("reconnect thread: {e}");
    }
}

/// A reconnect to run off the render thread (see [`supervise`]).
enum Restart {
    Stream {
        cfg: OutputConfig,
        attempt: u32,
    },
    Extra {
        name: String,
        vertical: bool,
        cfg: OutputConfig,
        attempt: u32,
    },
    Record {
        cfg: OutputConfig,
        attempt: u32,
    },
    Replay {
        cfg: OutputConfig,
        generation: u32,
        vertical: bool,
        attempt: u32,
    },
}

/// How long a recovered output must survive before its next failure starts the backoff at 1 s.
const RECOVERY_PROBATION: Duration = Duration::from_secs(30);

/// What an in-process encoder output records as its failure when a GPU device rebuild killed the session it
/// was fed from (M2 stage 3). M3 restarts it like any other failure; the prefix is how the supervisor
/// tells a rebuild from a crash.
const REBUILD_FAILURE: &str = "GPU device rebuilt";

/// The longest stretch of picture an FFmpeg-process output is given from its last frame while the
/// compositor is being rebuilt. Past it the output simply has no video for the rest of the gap.
const MAX_REPEAT: Duration = Duration::from_secs(5);

/// A failure caused by a device rebuild, not by the output: it restarts at once (the device it needs
/// is live again) and does not use up the output's bounded restart attempts, because the rebuilds
/// themselves are already bounded by `RebuildPolicy`.
fn rebuild_caused(message: &str) -> bool {
    message.starts_with(REBUILD_FAILURE)
}

/// A failure retrying cannot fix: the GPU's concurrent NVENC-session limit (E6).
///
/// Returns the user-facing hint when `message` is that failure, so a start, a recovery plan and a
/// reconnect all say the same thing: the driver allows only so many encoders at once, so close one
/// or run one output path. `ferrous_output` classifies the driver's text as a device failure, which
/// is why every retry decision has to ask this first.
fn capacity_refusal(message: &str) -> Option<&'static str> {
    ferrous_render::ferrous_nvenc::is_session_limit_message(message)
        .then_some(ferrous_render::ferrous_nvenc::SESSION_LIMIT_HINT)
}

/// Whether a failure must not be retried at all, with the reason to show the user (E6).
///
/// A device rebuild overrides everything: the session did not fail, the device went away and the
/// output will be restarted on the new one. Otherwise the concurrent-session limit is the one
/// failure whose retry is guaranteed to fail the same way, so it stops here.
fn permanent_refusal(
    failure: &ferrous_output::OutputFailure,
    rebuilt: bool,
) -> Option<&'static str> {
    if rebuilt {
        return None;
    }
    capacity_refusal(&failure.message)
}

/// Fails every output whose picture comes from an in-process encoder session: the session was on the
/// device that is gone, so the output is dead even though its FFmpeg muxer still runs. Failing it with
/// class `Device` hands it to the M3 supervisor, which retires it (its segment is finalised, never
/// touched again) and restarts it as a new segment/generation, attached to the new compositor, with
/// an IDR requested at its first packet. FFmpeg-process outputs are not touched: they are fed pictures,
/// not sessions. Returns how many were failed.
fn fail_encoded_outputs(shared: &Shared) -> u32 {
    let why = format!("{REBUILD_FAILURE}: device lost, the encoder session went with it");
    let mut failed = 0;
    {
        let o = shared.outputs.lock();
        let all = o
            .record
            .iter()
            .chain(o.stream.iter())
            .chain(o.replay.iter().map(|(r, _)| r))
            .chain(o.replay_vertical.iter().map(|(r, _)| r))
            .chain(o.extras.iter().filter_map(|e| e.output.as_ref()));
        for out in all {
            if out.encoded() && out.is_running() {
                out.stats
                    .fail_classified(ferrous_output::FailureClass::Device, &why);
                failed += 1;
            }
        }
    }
    // Every shared session died with its compositor; the drain threads behind these leases have ended.
    shared.encoder_leases.lock().clear();
    failed
}

/// How many copies of the last picture cover `gap` at `fps`: the frames the loop did not produce,
/// bounded by [`MAX_REPEAT`].
fn frames_to_repeat(gap: Duration, fps: u32) -> u32 {
    let fps = f64::from(fps.max(1));
    let missing = (gap.as_secs_f64() * fps).round() as i64 - 1;
    let cap = (MAX_REPEAT.as_secs_f64() * fps).round() as i64;
    missing.clamp(0, cap) as u32
}

/// Gives every FFmpeg-process output `count` copies of the last published picture (see
/// [`ferrous_output::Output::repeat_frame`]). Outputs fed by an in-process encoder ignore it.
fn repeat_last_frames(
    shared: &Shared,
    program: Option<&VideoFrame>,
    vertical: Option<&VideoFrame>,
    count: u32,
) {
    if count == 0 {
        return;
    }
    let o = shared.outputs.lock();
    let program_outputs = o
        .record
        .iter()
        .chain(o.stream.iter())
        .chain(o.replay.iter().map(|(r, _)| r))
        .chain(
            o.extras
                .iter()
                .filter(|e| !e.vertical)
                .filter_map(|e| e.output.as_ref()),
        );
    if let Some(frame) = program {
        for out in program_outputs {
            out.repeat_frame(frame, count);
        }
    }
    if let Some(frame) = vertical {
        let vertical_outputs = o.replay_vertical.iter().map(|(r, _)| r).chain(
            o.extras
                .iter()
                .filter(|e| e.vertical)
                .filter_map(|e| e.output.as_ref()),
        );
        for out in vertical_outputs {
            out.repeat_frame(frame, count);
        }
    }
}

fn restart(shared: &Shared, audio: &AudioEngine, r: Restart) {
    match r {
        Restart::Stream { cfg, attempt } => {
            // The usual start, zero-copy GPU encoding included (it used to fall back to FFmpeg here).
            // A reconnect is not cancellable: a stop discards the result below instead.
            let vertical = shared.outputs.lock().stream_primary_vertical;
            let started = start_output_on(shared, audio, cfg, vertical, &StartCancel::new());
            let mut o = shared.outputs.lock();
            let Some(retry) = o.stream_retry.as_mut() else {
                return; // stopped meanwhile: a new output is dropped here
            };
            retry.starting = false;
            match started {
                Ok(out) if o.stream.is_none() => {
                    // A restarting zero-copy stream is a new muxer fed by a session that may be
                    // mid-GOP (it can share the encoder with a recording): ask for an IDR now
                    // rather than waiting for the natural one. An FFmpeg-process output starts a
                    // fresh encoder, so its first picture is an IDR already.
                    let _ = force_restart_idr(&out);
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "Reconnecting (attempt {attempt})…"
                    )));
                    o.stream = Some(out);
                    // Stay in retry mode until it has survived a while.
                    if let Some(r) = o.stream_retry.as_mut() {
                        r.at = Instant::now() + Duration::from_secs(30);
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if let Some(hint) = capacity_refusal(&format!("{e:#}")) {
                        o.stream_retry = None;
                        let _ = shared.events.try_send(EngineEvent::Error(format!(
                            "Stream not restarted: the GPU's NVENC session limit is reached \
                             - {hint} - not restarting"
                        )));
                        return;
                    }
                    let _ = shared
                        .events
                        .try_send(EngineEvent::Error(format!("Reconnect failed: {e}")));
                    if let Some(r) = o.stream_retry.as_mut() {
                        r.at = Instant::now() + RECONNECT_DELAY;
                    }
                }
            }
            if attempt >= MAX_RECONNECTS && o.stream.is_none() {
                o.stream_retry = None;
                let _ = shared
                    .events
                    .try_send(EngineEvent::Error("Gave up reconnecting".into()));
            }
        }
        Restart::Extra {
            name,
            vertical,
            cfg,
            attempt,
        } => {
            let started = start_output_on(shared, audio, cfg, vertical, &StartCancel::new());
            let mut o = shared.outputs.lock();
            let Some(e) = o.extras.iter_mut().find(|e| e.name == name && e.starting) else {
                return; // stopped meanwhile
            };
            e.starting = false;
            match started {
                Ok(out) => {
                    let _ = force_restart_idr(&out);
                    e.output = Some(out);
                    e.retry_at = None;
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "{name}: reconnecting (attempt {attempt})…"
                    )));
                }
                Err(err) => {
                    if let Some(hint) = capacity_refusal(&format!("{err:#}")) {
                        e.retry_at = None;
                        let _ = shared.events.try_send(EngineEvent::Error(format!(
                            "{name}: not reconnecting: the GPU's NVENC session limit is reached \
                             - {hint}"
                        )));
                        return;
                    }
                    if attempt < MAX_RECONNECTS {
                        e.retry_at = Some(Instant::now() + RECONNECT_DELAY);
                    } else {
                        e.retry_at = None;
                        let _ = shared.events.try_send(EngineEvent::Error(format!(
                            "{name}: gave up reconnecting: {err}"
                        )));
                    }
                }
            }
        }
        Restart::Record { cfg, attempt } => {
            // The configured (original) target, kept for the next failure's name.
            let configured = cfg.clone();
            // A new segment beside the failed file: derived from the configured target, never from
            // the file being written, and `recovered_recording_path` skips anything already there.
            let Target::File { path, format } = &cfg.target else {
                return;
            };
            let path = ferrous_output::recovered_recording_path(path);
            let cfg = OutputConfig {
                target: Target::File {
                    path: path.clone(),
                    format: *format,
                },
                ..cfg
            };
            // The companion's settings, kept from the start: a recovery restarts the pair, not just
            // the main file. A main that silently continues without its vertical twin looks like
            // success and is not.
            let (vertical_cfg, vertical_primary) = {
                let o = shared.outputs.lock();
                (o.record_vertical_cfg.clone(), o.record_primary_vertical)
            };
            let started =
                start_output_on(shared, audio, cfg, vertical_primary, &StartCancel::new());
            let mut o = shared.outputs.lock();
            let record_free = o.record.is_none();
            let Some(retry) = o.record_retry.as_mut() else {
                return; // stopped meanwhile: a new output is dropped here
            };
            retry.starting = false;
            let mut recovered = false;
            match started {
                Ok(out) if record_free => {
                    let _ = force_restart_idr(&out);
                    let class = retry.failure.class;
                    retry.healthy_at = Some(Instant::now() + RECOVERY_PROBATION);
                    o.record = Some(out);
                    o.record_path = Some(path.clone());
                    o.record_cfg = Some(configured);
                    recovered = true;
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "Recording recovered ({class}) as {} (attempt {attempt}/{})",
                        path.display(),
                        ferrous_output::MAX_OUTPUT_RECOVERIES
                    )));
                }
                Ok(_) => {}
                Err(e) => {
                    if let Some(hint) = capacity_refusal(&format!("{e:#}")) {
                        o.record_retry = None;
                        let _ = shared.events.try_send(EngineEvent::Error(format!(
                            "Recording not recovered: the GPU's NVENC session limit is reached \
                             - {hint} - not restarting"
                        )));
                        return;
                    }
                    let _ = shared.events.try_send(EngineEvent::Error(format!(
                        "Recording recovery failed (attempt {attempt}/{}): {e}",
                        ferrous_output::MAX_OUTPUT_RECOVERIES
                    )));
                    if attempt >= ferrous_output::MAX_OUTPUT_RECOVERIES {
                        o.record_retry = None;
                    } else if let Some(r) = o.record_retry.as_mut() {
                        r.at = Instant::now() + ferrous_output::recovery_delay(attempt + 1);
                    }
                }
            }
            drop(o);
            // Bring the vertical companion back beside the recovered main segment. Same settings
            // (kept at start), the `-vertical` name derived from the recovered base, so the pair is
            // consistent again; if it cannot start, say so instead of leaving half a pair running.
            if recovered {
                if let Some(vcfg) = vertical_cfg {
                    let vpath = ferrous_output::vertical_recording_path(&path);
                    let vcfg = OutputConfig {
                        target: Target::File {
                            path: vpath.clone(),
                            format: *format,
                        },
                        ..vcfg
                    };
                    match start_output_on(shared, audio, vcfg, true, &StartCancel::new()) {
                        Ok(vout) => {
                            let mut o = shared.outputs.lock();
                            // The user may have stopped while it started: do not leave an orphan.
                            if o.record.is_some() {
                                o.record_vertical = Some(vout);
                                o.record_vertical_path = Some(vpath.clone());
                                let _ = shared.events.try_send(EngineEvent::Info(format!(
                                    "Vertical recording recovered as {} (attempt {attempt}/{})",
                                    vpath.display(),
                                    ferrous_output::MAX_OUTPUT_RECOVERIES
                                )));
                            } else {
                                drop(o);
                                let _ = vout.stop();
                            }
                        }
                        Err(e) => {
                            let _ = shared.events.try_send(EngineEvent::Error(format!(
                                "Vertical recording did not recover ({e:#}); the main recording \
                                 continues without it"
                            )));
                        }
                    }
                }
            }
        }
        Restart::Replay {
            cfg,
            generation,
            vertical,
            attempt,
        } => {
            // The configured (original) target, kept for the next restart's generation directory.
            let configured = cfg.clone();
            // A fresh generation directory: the failed ring's segments are left for their output's
            // drop thread to remove, and the new buffer starts empty (it is a ring, so a new
            // segment is inherent).
            let Target::Replay {
                dir,
                segment_secs,
                count,
            } = &cfg.target
            else {
                return;
            };
            let dir = ferrous_output::replay_generation_dir(dir, generation);
            if let Err(e) = std::fs::create_dir_all(&dir) {
                // Without a writable directory there is nothing to retry: report once and stop.
                let mut o = shared.outputs.lock();
                if vertical {
                    o.replay_vertical_retry = None;
                } else {
                    o.replay_retry = None;
                }
                let _ = shared.events.try_send(EngineEvent::Error(format!(
                    "Replay buffer stopped: {e} — not restarting"
                )));
                return;
            }
            let cfg = OutputConfig {
                target: Target::Replay {
                    dir: dir.clone(),
                    segment_secs: *segment_secs,
                    count: *count,
                },
                ..cfg
            };
            let started = if vertical {
                start_output_on(shared, audio, cfg, true, &StartCancel::new())
            } else {
                start_output(shared, audio, cfg, &StartCancel::new())
            };
            let mut o = shared.outputs.lock();
            let retry = if vertical {
                o.replay_vertical_retry.as_mut()
            } else {
                o.replay_retry.as_mut()
            };
            let Some(retry) = retry else {
                return; // stopped meanwhile
            };
            retry.starting = false;
            match started {
                Ok(out) => {
                    let _ = force_restart_idr(&out);
                    let class = retry.failure.class;
                    retry.generation = generation;
                    retry.healthy_at = Some(Instant::now() + RECOVERY_PROBATION);
                    if vertical {
                        o.replay_vertical = Some((out, dir));
                        o.replay_vertical_cfg = Some(configured);
                    } else {
                        o.replay = Some((out, dir));
                        o.replay_cfg = Some(configured);
                    }
                    let _ = shared.events.try_send(EngineEvent::Info(format!(
                        "Replay buffer restarted ({class}); the ring was cleared and starts again (attempt {attempt}/{})",
                        ferrous_output::MAX_OUTPUT_RECOVERIES
                    )));
                }
                Err(e) => {
                    if let Some(hint) = capacity_refusal(&format!("{e:#}")) {
                        if vertical {
                            o.replay_vertical_retry = None;
                        } else {
                            o.replay_retry = None;
                        }
                        let _ = shared.events.try_send(EngineEvent::Error(format!(
                            "Replay buffer not restarted: the GPU's NVENC session limit is reached \
                             - {hint} - not restarting"
                        )));
                        return;
                    }
                    let _ = shared.events.try_send(EngineEvent::Error(format!(
                        "Replay buffer restart failed (attempt {attempt}/{}): {e}",
                        ferrous_output::MAX_OUTPUT_RECOVERIES
                    )));
                    if attempt >= ferrous_output::MAX_OUTPUT_RECOVERIES {
                        if vertical {
                            o.replay_vertical_retry = None;
                        } else {
                            o.replay_retry = None;
                        }
                    } else {
                        retry.at = Instant::now() + ferrous_output::recovery_delay(attempt + 1);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod stinger_clip_tests {
    use super::*;

    /// A two-second clip made by FFmpeg, or `None` where there is no FFmpeg.
    fn clip(name: &str) -> Option<(PathBuf, PathBuf)> {
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        let path = std::env::temp_dir().join(format!("{name}-{}.mkv", std::process::id()));
        let made = ferrous_encode::ffmpeg::command(&ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc=s=320x180:r=30:d=2")
            .args(["-c:v", "ffv1"])
            .arg(&path)
            .status()
            .is_ok_and(|s| s.success());
        made.then_some((ffmpeg, path))
    }

    /// Opening and closing a clip never holds up the thread that draws, and the transition waits
    /// for the first picture instead of running past it.
    #[test]
    fn a_clip_opens_and_closes_off_the_render_thread() {
        let Some((ffmpeg, path)) = clip("ferrous-stinger") else {
            eprintln!("no FFmpeg here: skipped");
            return;
        };
        let asked = Instant::now();
        let mut c = StingerClip::open(&path, &ffmpeg, 60, None);
        let open = asked.elapsed();
        assert!(c.waiting(), "nothing can have been decoded yet");
        let mut frames = 0;
        while c.waiting() {
            frames += 1;
            thread::sleep(Duration::from_millis(5));
        }
        let first = asked.elapsed();
        assert!(c.latest_frame().is_some() || first >= StingerClip::PATIENCE);
        let closing = Instant::now();
        drop(c);
        let close = closing.elapsed();
        eprintln!("open {open:?}, first picture {first:?} ({frames} looks), close {close:?}");
        assert!(open < Duration::from_millis(50), "{open:?}");
        assert!(close < Duration::from_millis(50), "{close:?}");
        let _ = std::fs::remove_file(path);
    }

    /// A file that is not there must not hold the outgoing scene for the whole patience.
    #[test]
    fn a_missing_clip_is_given_up_on() {
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        let mut c = StingerClip::open(Path::new("/no/such/clip.webm"), &ffmpeg, 60, None);
        let asked = Instant::now();
        while c.waiting() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(asked.elapsed() <= StingerClip::PATIENCE + Duration::from_millis(200));
        assert!(c.latest_frame().is_none());
    }

    /// What the render loop used to wait for: opening and closing in one go.
    #[test]
    #[ignore = "benchmark: prints how long a clip holds up its caller"]
    fn opening_inline_cost() {
        let Some((ffmpeg, path)) = clip("ferrous-stinger-inline") else {
            return;
        };
        let config = SourceConfig::Media {
            input: path.display().to_string(),
            looping: false,
            hw_decode: true,
        };
        let ctx = ferrous_capture::SourceContext {
            ffmpeg,
            audio: None,
            item_id: 0,
            fps: 60,
            notice: None,
        };
        for _ in 0..4 {
            let t = Instant::now();
            let source = ferrous_capture::create_source(&config, &ctx).unwrap();
            let open = t.elapsed();
            thread::sleep(Duration::from_millis(400));
            let t = Instant::now();
            drop(source);
            println!("inline: open {open:?}, close {:?}", t.elapsed());
        }
    }
}

#[cfg(test)]
mod preview_target_gate_tests {
    use super::preview_target_due;

    #[test]
    fn an_unheld_preview_target_does_not_compose() {
        // Ready, due, already published for this generation, nobody holds it: no work.
        assert!(!preview_target_due(true, false, true, true));
    }

    #[test]
    fn a_held_preview_target_composes_on_its_due_ticks_only() {
        assert!(preview_target_due(true, true, true, true));
        assert!(!preview_target_due(true, true, true, false));
    }

    #[test]
    fn a_generation_gets_one_frame_so_a_pane_can_acquire_it() {
        // Held or not, an unpublished generation gets a frame (otherwise nobody could ever hold it).
        assert!(preview_target_due(true, false, false, true));
    }

    #[test]
    fn no_ring_means_no_compose() {
        assert!(!preview_target_due(false, true, false, true));
        assert!(!preview_target_due(false, true, true, true));
    }

    /// The vertical shared target publishes under the same rule as the studio preview target: the
    /// first frame of a generation is published so a consumer can acquire the ring, then only a
    /// held target publishes, and only on its due ticks.
    #[test]
    fn an_unheld_vertical_target_publishes_only_the_first_frame_of_a_generation() {
        assert!(
            preview_target_due(true, false, false, true),
            "the first frame of a generation is published even while nobody holds it"
        );
        assert!(
            !preview_target_due(true, false, true, true),
            "a withheld vertical target publishes nothing after that first frame"
        );
        assert!(
            preview_target_due(true, true, true, true),
            "held: publishes"
        );
        assert!(
            !preview_target_due(true, true, true, false),
            "held: still rate-gated"
        );
        assert!(
            !preview_target_due(false, false, false, true),
            "no vertical ring, no publication"
        );
    }
}

/// R1 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: the program ring's rate gate must gate the
/// *composition* when the ring is the program picture's only consumer, and must never gate it away
/// from any other consumer. The counters it feeds are R11's honest `composes skipped` / `published`
/// / `gated` triple.
#[cfg(test)]
mod program_ring_gate_tests {
    use super::{
        ring_frame, ring_is_the_only_main_reason, RingFrame, RingInputs, MAIN_REASONS,
        MAIN_REASON_RING,
    };

    fn only(index: usize) -> [bool; MAIN_REASONS.len()] {
        let mut reasons = [false; MAIN_REASONS.len()];
        reasons[index] = true;
        reasons
    }

    /// A requested, live ring on a 60 Hz loop with the given rate, alone on the canvas.
    fn loop_run(fps: u32, frames: u32) -> (u32, u32, u32, u32) {
        let mut published = 0;
        let mut gated = 0;
        let mut skipped = 0;
        let mut composed = 0;
        for frame in 0..frames {
            // `target_due`'s rule: `frame.is_multiple_of(fps.div_ceil(max_fps))`.
            let due = frame.is_multiple_of(60u32.div_ceil(fps));
            let f = ring_frame(RingInputs {
                due,
                live: true,
                requested: true,
                ring_is_the_only_reason: true,
                can_reuse_last: true,
            });
            published += u32::from(f.published);
            gated += u32::from(f.gated);
            skipped += u32::from(f.skip_compose);
            composed += u32::from(!f.skip_compose);
        }
        (published, gated, skipped, composed)
    }

    #[test]
    fn the_ring_slot_is_the_one_the_list_names() {
        // The helper indexes MAIN_REASONS; a reordered list must not silently move the gate.
        assert_eq!(MAIN_REASONS[MAIN_REASON_RING], "program ring request");
    }

    #[test]
    fn a_ring_only_frame_reuses_its_picture() {
        assert!(ring_is_the_only_main_reason(only(MAIN_REASON_RING)));
    }

    #[test]
    fn every_other_reason_keeps_the_compose() {
        for (i, name) in MAIN_REASONS.iter().enumerate() {
            if i != MAIN_REASON_RING {
                assert!(
                    !ring_is_the_only_main_reason(only(i)),
                    "{name} alone must still compose"
                );
            }
        }
        assert!(!ring_is_the_only_main_reason([false; MAIN_REASONS.len()]));
    }

    #[test]
    fn the_ring_plus_any_consumer_keeps_the_compose() {
        // The shape that must never regress: a 30 fps ring and an output (or a Link, the camera,
        // studio mode, a transition, an encoder, an extra output, a read-back) on the same frame.
        for (i, name) in MAIN_REASONS.iter().enumerate() {
            if i == MAIN_REASON_RING {
                continue;
            }
            let mut reasons = only(MAIN_REASON_RING);
            reasons[i] = true;
            assert!(
                !ring_is_the_only_main_reason(reasons),
                "the ring with {name} must still compose every frame"
            );
        }
    }

    /// R1's measurement, as arithmetic the code itself runs: a 30 fps program ring on a 60 Hz loop
    /// composes **30 of 60 frames**, publishes 30, suppresses 30, and skips exactly the suppressed
    /// ones. That is the ratio the bench row has to show (`compose passes/frame` 0.50).
    #[test]
    fn a_30_fps_ring_in_a_60_hz_loop_composes_30_frames() {
        let (published, gated, skipped, composed) = loop_run(30, 60);
        assert_eq!(
            (published, gated, skipped, composed),
            (30, 30, 30, 30),
            "published / gated / skipped / composed"
        );
        assert_eq!(
            composed as f32 / published as f32,
            1.0,
            "one compose per published frame"
        );
        assert_eq!(
            composed as f32 / 60.0,
            0.5,
            "compose passes/frame is the ring rate over the loop rate"
        );
    }

    /// At the loop's own rate the gate is always due: every frame publishes and composes, nothing is
    /// gated. This is the `light` baseline the 30 fps row is compared against.
    #[test]
    fn a_60_fps_ring_composes_every_frame() {
        assert_eq!(loop_run(60, 60), (60, 0, 0, 60));
    }

    /// A live transition or an attached encoder in the reason list keeps every frame composed even
    /// on the ring's not-due frames: the ring's publication is still suppressed, but the picture is
    /// needed by somebody else (brief 7.9). `compose skips` must stay 0 and `ring gated` must not.
    #[test]
    fn a_transition_or_an_encoder_keeps_every_frame_while_the_ring_is_gated() {
        for name in ["scene transition", "GPU encoder", "Ferrous Link output"] {
            let i = MAIN_REASONS
                .iter()
                .position(|r| *r == name)
                .expect("the reason exists");
            let mut reasons = only(MAIN_REASON_RING);
            reasons[i] = true;
            let (mut gated, mut skipped, mut composed) = (0, 0, 0);
            for frame in 0..60u32 {
                let f = ring_frame(RingInputs {
                    due: frame % 2 == 0,
                    live: true,
                    requested: true,
                    ring_is_the_only_reason: ring_is_the_only_main_reason(reasons),
                    can_reuse_last: true,
                });
                gated += u32::from(f.gated);
                skipped += u32::from(f.skip_compose);
                composed += u32::from(!f.skip_compose);
            }
            assert_eq!(skipped, 0, "{name}: no compose may be skipped");
            assert_eq!(composed, 60, "{name}: every frame composes");
            assert_eq!(gated, 30, "{name}: the ring is still gated to its rate");
        }
    }

    /// Nothing requested: no publication, no gate, no skip. An idle canvas composes nothing and the
    /// counters stay zero, so a still app cannot look busy in the pipe line.
    #[test]
    fn an_idle_loop_counts_nothing() {
        assert_eq!(
            ring_frame(RingInputs::default()),
            RingFrame::default(),
            "no request: no publish, no gate, no skip"
        );
        // Requested but not live yet (the first frames of a generation): still no skip.
        let f = ring_frame(RingInputs {
            due: false,
            live: false,
            requested: true,
            ring_is_the_only_reason: true,
            can_reuse_last: true,
        });
        assert!(f.gated && !f.published && !f.skip_compose);
    }

    /// The reused picture must be the canvas's own size: after a resize there is nothing to reuse,
    /// so the frame composes even though the ring is alone and not due.
    #[test]
    fn a_resize_keeps_the_compose_until_a_picture_matches() {
        let f = ring_frame(RingInputs {
            due: false,
            live: true,
            requested: true,
            ring_is_the_only_reason: true,
            can_reuse_last: false,
        });
        assert!(f.gated && !f.published && !f.skip_compose);
    }
}

/// The output mode's mapping at the engine boundary: which canvas a primary start reads, whether
/// the companion is written, and what keeps the main canvas composing. These are the rules the
/// start paths and the render loop share, so they are tested away from a live FFmpeg.
#[cfg(test)]
mod output_mode_tests {
    use super::{main_reasons, primary_plan, MainDemand, MAIN_REASONS, VERTICAL_OFF};
    use ferrous_core::{OutputMode, Settings};

    fn vertical_settings(mode: OutputMode) -> Settings {
        let mut s = Settings {
            output: mode,
            ..Settings::default()
        };
        s.video.vertical = Some((1080, 1920));
        s
    }

    #[test]
    fn the_mode_maps_the_primary_canvas_for_a_stream_and_a_recording() {
        let s = vertical_settings(OutputMode::Landscape);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(stream.base, (1920, 1080));
        assert_eq!(stream.output, (1920, 1080));
        assert!(!stream.vertical, "landscape primary reads the main canvas");
        assert_eq!(stream.companion, None);

        let s = vertical_settings(OutputMode::Vertical);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(
            stream.base,
            (1080, 1920),
            "the vertical canvas is the primary"
        );
        assert_eq!(stream.output, (1080, 1920));
        assert!(stream.vertical, "the vertical renderer feeds it");
        assert_eq!(stream.companion, None, "the primary *is* the vertical file");

        let s = vertical_settings(OutputMode::Both);
        let stream = primary_plan(&s, None).unwrap();
        assert_eq!(stream.base, (1920, 1080));
        assert_eq!(stream.output, (1920, 1080));
        assert!(!stream.vertical);
        assert_eq!(stream.companion, Some((1080, 1920)));

        // A recording's explicit size still wins over the mode's output size; the canvas follows.
        let mut s = vertical_settings(OutputMode::Vertical);
        s.record.output_size = Some((1440, 2560));
        let record = primary_plan(&s, s.record.output_size).unwrap();
        assert_eq!(record.base, (1080, 1920));
        assert_eq!(record.output, (1440, 2560));
        assert!(record.vertical);
    }

    #[test]
    fn both_writes_the_companion_and_opens_two_sessions() {
        let s = vertical_settings(OutputMode::Both);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.companion.is_some(), "Both writes the companion");
        assert_eq!(s.output_sessions(), 2);
        // Without a vertical canvas there is nothing to compose a companion from.
        let mut s = vertical_settings(OutputMode::Both);
        s.video.vertical = None;
        let plan = primary_plan(&s, None).unwrap();
        assert_eq!(plan.companion, None);
        assert!(!plan.vertical, "Both's primary is still landscape");
    }

    #[test]
    fn vertical_writes_one_file_and_no_companion() {
        let s = vertical_settings(OutputMode::Vertical);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.vertical);
        assert_eq!(plan.companion, None, "no second vertical file");
        assert_eq!(s.output_sessions(), 1);
    }

    /// A vertical primary without a vertical canvas is the destination path's refusal, word for word.
    #[test]
    fn a_vertical_primary_without_the_vertical_canvas_is_refused_clearly() {
        let s = Settings {
            output: OutputMode::Vertical,
            ..Settings::default()
        };
        assert!(s.video.vertical.is_none());
        let e = primary_plan(&s, None).unwrap_err();
        assert_eq!(e.to_string(), VERTICAL_OFF);
        assert!(e
            .to_string()
            .contains("turn on the vertical canvas in Settings > Video"));
    }

    /// A vertical-only session adds no main-canvas reason: no preview, no ring, and the record and
    /// stream read the vertical renderer (the flag comes straight from the start plan). A landscape
    /// session does.
    #[test]
    fn a_vertical_only_session_needs_no_main_canvas() {
        let s = vertical_settings(OutputMode::Vertical);
        let plan = primary_plan(&s, None).unwrap();
        assert!(plan.vertical);
        let only_vertical = MainDemand {
            recording_on_main: !plan.vertical,
            streaming_on_main: !plan.vertical,
            ..MainDemand::default()
        };
        assert_eq!(main_reasons(only_vertical), [false; MAIN_REASONS.len()]);

        let s = vertical_settings(OutputMode::Landscape);
        let plan = primary_plan(&s, None).unwrap();
        assert!(!plan.vertical);
        let landscape = MainDemand {
            recording_on_main: !plan.vertical,
            streaming_on_main: !plan.vertical,
            ..MainDemand::default()
        };
        let reasons = main_reasons(landscape);
        assert!(reasons[2], "a landscape primary keeps the main canvas on");

        // Every other consumer still keeps it on, as before.
        let others = MainDemand {
            replay: true,
            vcam: true,
            studio: true,
            link: true,
            transition: true,
            encoding: true,
            landscape_extra: true,
            ..MainDemand::default()
        };
        let reasons = main_reasons(others);
        assert_eq!(reasons.iter().filter(|r| **r).count(), 7);
    }

    /// The legacy `record.vertical_too` no longer has an effect: a Landscape profile that still has
    /// it set (before its v2 migration, or hand-edited) writes one file and no companion.
    #[test]
    fn the_legacy_vertical_too_field_does_not_add_a_companion() {
        let mut s = vertical_settings(OutputMode::Landscape);
        s.record.vertical_too = true;
        let plan = primary_plan(&s, None).unwrap();
        assert!(!plan.vertical);
        assert_eq!(
            plan.companion, None,
            "the mode decides, not the legacy field"
        );
    }
}

/// R7 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: which video settings need a new GPU device, and
/// which only need new textures on the device the old render loop hands over.
#[cfg(test)]
mod settings_change_tests {
    use super::{
        publish_video, read_video, step_video, vertical_size, video_actions, video_apply,
        video_change_path, VideoActions, VideoApply, VideoChange, VideoStep,
    };
    use ferrous_core::{ConversionMode, RendererMode, VideoSettings};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn base() -> VideoSettings {
        VideoSettings::default()
    }

    #[test]
    fn nothing_changed_restarts_nothing() {
        assert_eq!(video_change_path(&base(), &base()), VideoChange::Same);
    }

    #[test]
    fn a_backend_or_device_owner_change_rebuilds_the_device() {
        let old = base();
        let mut new = old.clone();
        new.renderer = RendererMode::Cpu;
        assert_eq!(
            video_change_path(&old, &new),
            VideoChange::Rebuild,
            "the renderer mode picks the backend (and therefore the device)"
        );
        let mut new = old.clone();
        new.gpu_preview = !old.gpu_preview;
        assert_eq!(
            video_change_path(&old, &new),
            VideoChange::Rebuild,
            "gpu_preview decides whether the device is the window's"
        );
    }

    #[test]
    fn every_other_video_field_reuses_the_device() {
        // The exact cheap-path field list (R7). A new field added to `VideoSettings` must be
        // classified here deliberately: the last arm fails until it is.
        type Change = fn(&mut VideoSettings);
        let changes: [(&str, Change); 10] = [
            ("base_width", |v| v.base_width += 2),
            ("base_height", |v| v.base_height += 2),
            ("output_width", |v| v.output_width += 2),
            ("output_height", |v| v.output_height += 2),
            ("fps", |v| v.fps += 1),
            ("vertical", |v| v.vertical = Some((1080, 1920))),
            ("conversion", |v| v.conversion = ConversionMode::Ferrous),
            ("zero_copy_encoding", |v| {
                v.zero_copy_encoding = !v.zero_copy_encoding
            }),
            ("gpu_priority", |v| v.gpu_priority = !v.gpu_priority),
            ("gpu_link_frames", |v| {
                v.gpu_link_frames = !v.gpu_link_frames
            }),
        ];
        let old = base();
        for (name, change) in changes {
            let mut new = old.clone();
            change(&mut new);
            assert_ne!(new, old, "{name}: the change did not apply");
            assert_eq!(
                video_change_path(&old, &new),
                VideoChange::Reconfigure,
                "{name} must reuse the device"
            );
        }
    }

    /// R7 follow-up: the pure diff names exactly the loop steps a change needs.
    #[test]
    fn the_video_diff_names_exactly_the_steps_to_take() {
        let old = base();
        let none = video_actions(&old, &old);
        assert_eq!(none, VideoActions::default(), "neither: no step at all");
        assert!(!none.any());

        let mut faster = old.clone();
        faster.fps = 120;
        assert_eq!(
            video_actions(&old, &faster),
            VideoActions {
                fps: true,
                ..Default::default()
            },
            "fps only moves the clock"
        );

        let mut bigger = old.clone();
        bigger.base_width += 2;
        assert_eq!(
            video_actions(&old, &bigger),
            VideoActions {
                canvas: true,
                ..Default::default()
            },
            "a canvas change resizes the program canvas only"
        );

        let mut both = bigger.clone();
        both.fps = 30;
        assert_eq!(
            video_actions(&old, &both),
            VideoActions {
                fps: true,
                canvas: true,
                ..Default::default()
            },
            "both: two steps, one frame boundary"
        );

        // The vertical canvas, including its even rounding: 1921 and 1920 rows are one canvas.
        let mut odd = old.clone();
        odd.vertical = Some((1080, 1921));
        assert!(video_actions(&old, &odd).vertical);
        let mut even = old.clone();
        even.vertical = Some((1080, 1920));
        assert!(
            !video_actions(&odd, &even).vertical,
            "an odd row rounds down to the same renderer"
        );
        assert_eq!(vertical_size(Some((1080, 1921))), Some((1080, 1920)));
        assert!(
            !video_actions(&old, &even).canvas,
            "the program canvas is untouched"
        );

        // Not loop state: outputs carry their own size, and conversion/zero-copy are read by the
        // output that starts next. Changing them in the snapshot alone does nothing.
        let mut outputs = old.clone();
        outputs.output_width += 2;
        outputs.output_height += 2;
        outputs.conversion = ConversionMode::Ferrous;
        outputs.zero_copy_encoding = !old.zero_copy_encoding;
        assert_eq!(video_actions(&old, &outputs), VideoActions::default());

        // Priority is a one-way call: only turning it on is an action.
        let mut off = old.clone();
        off.gpu_priority = false;
        let mut on = off.clone();
        on.gpu_priority = true;
        assert!(video_actions(&off, &on).gpu_priority);
        assert!(
            !video_actions(&on, &off).gpu_priority,
            "there is no call that lowers it again"
        );

        let mut links = old.clone();
        links.gpu_link_frames = !old.gpu_link_frames;
        assert!(video_actions(&old, &links).link_frames);
    }

    /// R7 follow-up, mechanism: a published snapshot is applied once, even though the loop reads
    /// the slot every frame, and the generation is what decides it.
    #[test]
    fn a_generation_bump_is_applied_once() {
        let slot = Mutex::new(Arc::new(base()));
        let generation = AtomicU64::new(1);
        let (mut applied, mut applied_generation) = read_video(&slot, &generation);
        assert_eq!(applied_generation, 1);
        assert_eq!(applied.fps, base().fps);

        let mut faster = base();
        faster.fps = 30;
        publish_video(&slot, &generation, faster);
        assert_eq!(generation.load(Ordering::Acquire), 2);

        let (mut diffs, mut applied_steps) = (0u32, 0u32);
        for _ in 0..5 {
            let wanted = read_video(&slot, &generation);
            match step_video(&mut applied, &mut applied_generation, wanted, |old, new| {
                diffs += 1;
                Ok(video_actions(old, new))
            }) {
                VideoStep::Applied(actions) => {
                    assert!(actions.fps, "the only diff is the clock");
                    applied_steps += 1;
                }
                VideoStep::Idle => {}
                VideoStep::Deferred(why) => panic!("nothing refuses here: {why}"),
            }
        }
        assert_eq!(diffs, 1, "the bump is diffed exactly once");
        assert_eq!(applied_steps, 1);
        assert_eq!(applied_generation, 2);
        assert_eq!(applied.fps, 30, "the applied snapshot is the published one");
    }

    /// R7 follow-up: a resize the compositor refuses (a ring or an in-process encoder owns the
    /// canvas) applies nothing at all and is retried — it never half-moves the loop.
    #[test]
    fn a_refused_canvas_resize_defers_and_is_retried() {
        let slot = Mutex::new(Arc::new(base()));
        let generation = AtomicU64::new(1);
        let (mut applied, mut applied_generation) = read_video(&slot, &generation);

        let mut bigger = base();
        bigger.base_width = 2560;
        bigger.base_height = 1440;
        publish_video(&slot, &generation, bigger);

        // The compositor's answer while a ring is attached (`GpuCompositor::reconfigure`).
        let refused = step_video(
            &mut applied,
            &mut applied_generation,
            read_video(&slot, &generation),
            |_old, _new| {
                anyhow::bail!("a shared preview ring is attached");
            },
        );
        assert!(
            matches!(refused, VideoStep::Deferred(_)),
            "a ring-attached resize is a deferral, not an apply: {refused:?}"
        );
        assert_eq!(
            (applied.base_width, applied.base_height),
            (1920, 1080),
            "nothing moved while the output owns the canvas"
        );
        assert_eq!(applied_generation, 1, "the same generation is retried");

        // Next frame, ring gone: the identical generation now applies, once.
        let retried = step_video(
            &mut applied,
            &mut applied_generation,
            read_video(&slot, &generation),
            |old, new| Ok(video_actions(old, new)),
        );
        match retried {
            VideoStep::Applied(actions) => assert!(actions.canvas),
            other => panic!("the retry must apply the deferred resize: {other:?}"),
        }
        assert_eq!((applied.base_width, applied.base_height), (2560, 1440));
        assert_eq!(applied_generation, 2);
    }

    /// R7 follow-up: the device/owner fields keep the restart path; everything else applies in the
    /// running loop, and the A/B switch restores today's restart.
    #[test]
    fn a_renderer_or_gpu_preview_change_still_restarts() {
        let old = base();
        let mut cpu = old.clone();
        cpu.renderer = RendererMode::Cpu;
        let mut preview = old.clone();
        preview.gpu_preview = !old.gpu_preview;
        for (name, new) in [("renderer", cpu), ("gpu_preview", preview)] {
            assert_eq!(
                video_change_path(&old, &new),
                VideoChange::Rebuild,
                "{name}"
            );
            assert_eq!(
                video_apply(video_change_path(&old, &new), false, true),
                VideoApply::Restart,
                "{name} picks the device or its owner: it must re-spawn the loop"
            );
        }

        let mut faster = old.clone();
        faster.fps = 30;
        let path = video_change_path(&old, &faster);
        assert_eq!(
            video_apply(path, false, true),
            VideoApply::InPlace,
            "an fps change is applied by the running loop"
        );
        assert_eq!(
            video_apply(path, false, false),
            VideoApply::Restart,
            "FERROUS_NO_LOOP_RESTART=0 restores the restart arm of the measurement"
        );

        // Audio devices still restart, and so does an audio change that accompanies a video one.
        assert_eq!(
            video_apply(VideoChange::Same, true, true),
            VideoApply::Restart
        );
        assert_eq!(video_apply(path, true, true), VideoApply::Restart);
        assert_eq!(
            video_apply(VideoChange::Same, false, true),
            VideoApply::Nothing
        );
    }
}

/// Multiview tier (b): the grid's own arithmetic and its independence from the programme's path.
#[cfg(test)]
mod multiview_grid_tests {
    use super::{
        tile_cell, tile_item, MultiviewFit, MultiviewGrid, MultiviewTileRequest,
        MultiviewTileSource, SceneCollection, SourceConfig,
    };

    fn grid(tiles: Vec<MultiviewTileRequest>) -> MultiviewGrid {
        MultiviewGrid {
            tile_width: 480,
            tile_height: 0,
            columns: 3,
            rows: 3,
            max_fps: 30,
            consumers: 1,
            tiles,
        }
    }

    #[test]
    fn the_sheet_is_the_tile_grid_at_the_canvas_aspect() {
        let g = grid(Vec::new());
        // 480 wide on a 1080p canvas: 480x270 tiles, 3x3 -> a 1440x810 sheet (16:9, like the canvas).
        assert_eq!(g.sheet_size((1920, 1080)), Some((1440, 810)));
        assert_eq!(g.sheet_size((1280, 720)), Some((1440, 810)));
        // A 4K base derives from its own aspect: still 16:9, so the same tile height.
        assert_eq!(g.sheet_size((3840, 2160)), Some((1440, 810)));
        // The tile size is the design's rule: canvas_width / 4 for a 1080p canvas.
        assert_eq!(g.tile_width, 1920 / 4);
        // An odd tile width is rounded down to an even one (a BGRA row and 4:2:0 divide evenly).
        let mut odd = grid(Vec::new());
        odd.tile_width = 481;
        assert_eq!(odd.sheet_size((1920, 1080)).map(|s| s.0), Some(1440));
        // No usable grid: no sheet, so nothing is allocated.
        let mut empty = grid(Vec::new());
        empty.columns = 0;
        assert_eq!(empty.sheet_size((1920, 1080)), None);
        let mut tiny = grid(Vec::new());
        tiny.tile_width = 8;
        assert_eq!(tiny.sheet_size((1920, 1080)), None);
    }

    #[test]
    fn a_cell_is_its_row_major_slot_in_the_sheet() {
        let tile = (480, 270);
        assert_eq!(tile_cell(0, 3, 3, tile), Some([0, 0, 480, 270]));
        assert_eq!(tile_cell(1, 3, 3, tile), Some([480, 0, 480, 270]));
        assert_eq!(tile_cell(2, 3, 3, tile), Some([960, 0, 480, 270]));
        assert_eq!(tile_cell(3, 3, 3, tile), Some([0, 270, 480, 270]));
        assert_eq!(tile_cell(8, 3, 3, tile), Some([960, 540, 480, 270]));
        // Cells outside the grid have no rectangle: the shell draws the schematic there instead.
        assert_eq!(tile_cell(9, 3, 3, tile), None);
        assert_eq!(tile_cell(0, 0, 3, tile), None);
    }

    #[test]
    fn a_tile_names_an_item_or_a_scenes_first_item() {
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let program = scenes.scenes.len();
        scenes.scenes.push(ferrous_core::Scene::new("Program"));
        let item = scenes.add_item_to(
            program,
            "Game",
            SourceConfig::TestPattern {
                width: 320,
                height: 180,
            },
        );
        let second = scenes.scenes.len();
        scenes.scenes.push(ferrous_core::Scene::new("Tile B"));
        let other = scenes.add_item_to(
            second,
            "Cam",
            SourceConfig::TestPattern {
                width: 640,
                height: 360,
            },
        );
        let source = MultiviewTileSource::Item(item);
        assert_eq!(
            tile_item(&scenes, &source).map(|i| i.id),
            Some(item),
            "an item id resolves directly"
        );
        assert_eq!(
            tile_item(&scenes, &MultiviewTileSource::Scene("Tile B".into())).map(|i| i.id),
            Some(other),
            "a scene tile is the scene's first item"
        );
        assert!(
            tile_item(&scenes, &MultiviewTileSource::Scene("Nope".into())).is_none(),
            "a missing scene serves no picture (the panel keeps the schematic there)"
        );
        assert!(tile_item(&scenes, &MultiviewTileSource::Item(0)).is_none());
    }

    #[test]
    fn the_default_fit_is_contain() {
        assert_eq!(MultiviewFit::default(), MultiviewFit::Contain);
    }
}

/// The other half of `HUNT-PRESENT.md` §2 P0: the shell re-points its egui texture only when the
/// published generation changes, so when the pictures stop being *produced* the engine must publish
/// "no preview" — a slot left holding the last texture keeps a dead picture on screen because no new
/// generation is ever compared.
#[cfg(test)]
mod window_preview_clear_tests {
    use std::time::{Duration, Instant};

    use ferrous_core::{RendererMode, SceneCollection, Settings, VideoSettings};

    use super::{Engine, PreviewConfig};

    /// Lends the engine a DX12 device as "the window's" (the real shell does this with eframe's
    /// device). `false` on a machine with no GPU, where the test must skip.
    fn lend_a_window_device() -> bool {
        // A previous test (or a failed one) may have left a loan: start clean so this test's probe
        // creates its own device rather than reusing someone else's.
        ferrous_render::share_window_device(None);
        let (probe, _) = ferrous_render::Renderer::new(320, 180, true);
        let Some(handoff) = probe.device_handoff() else {
            return false;
        };
        ferrous_render::share_window_device(Some((
            handoff.adapter.clone(),
            handoff.device.clone(),
            handoff.queue.clone(),
        )));
        true
    }

    #[allow(clippy::field_reassign_with_default)] // the settings shape the other engine tests use
    fn settings(renderer: RendererMode) -> Settings {
        let mut settings = Settings::default();
        settings.video = VideoSettings {
            base_width: 320,
            base_height: 180,
            output_width: 320,
            output_height: 180,
            fps: 30,
            renderer,
            vertical: None,
            conversion: Default::default(),
            gpu_priority: false,
            zero_copy_encoding: false,
            gpu_preview: true,
            gpu_link_frames: false,
        };
        settings.audio.desktop_enabled = false;
        settings.audio.mic_enabled = false;
        settings
    }

    /// The published generation, once the slot says what `want` asks for (or the last value at the
    /// deadline, so a failure reports what it actually saw).
    fn wait_for_preview(engine: &Engine, want: bool) -> Option<u64> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let got = engine.window_preview();
            if got.is_some() == want {
                return got.map(|p| p.generation);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        engine.window_preview().map(|p| p.generation)
    }

    /// GPU → CPU drops the registration; CPU → GPU publishes a generation the shell has never
    /// registered; stopping the render thread unpublishes again.
    #[test]
    fn a_cpu_switch_unpublishes_the_window_preview_and_a_gpu_switch_publishes_a_new_generation() {
        if !lend_a_window_device() {
            eprintln!("skip window-preview clear test: no DX12 device");
            return;
        }
        let mut engine = Engine::start(settings(RendererMode::Auto), SceneCollection::default());
        engine.set_preview_config(PreviewConfig {
            enabled: true,
            main: true,
            vertical: false,
            max_fps: 0,
            width: 320,
            vertical_width: 180,
        });
        let Some(first) = wait_for_preview(&engine, true) else {
            // No publication means the renderer is not on the lent device (a non-DX12 machine):
            // there is no state to assert, so skip rather than fail on setup.
            drop(engine);
            ferrous_render::share_window_device(None);
            eprintln!("skip window-preview clear test: no window-device publication");
            return;
        };
        let shared = engine.shared.clone();

        // GPU → CPU: `apply_settings` stops and joins the thread that produced the texture, and its
        // exit clears the slot. Nothing publishes a replacement (a CPU compositor has no window
        // texture), so the shell must see "none" and fall back to the uploaded frame.
        engine
            .apply_settings(settings(RendererMode::Cpu))
            .expect("the CPU switch restarts the render thread");
        assert!(
            engine.window_preview().is_none(),
            "a CPU renderer produced no window texture: the last one must not stay published"
        );

        // CPU → GPU: the new compositor takes the lent device again and publishes its own texture
        // under a generation the shell has never registered, so egui re-points.
        engine
            .apply_settings(settings(RendererMode::Auto))
            .expect("the GPU switch restarts the render thread");
        let Some(second) = wait_for_preview(&engine, true) else {
            panic!("the GPU compositor never published a window preview after the switch back");
        };
        assert_ne!(
            first, second,
            "the rebuilt compositor reused a generation the shell had already registered"
        );

        // The render thread stopping is the same statement: nothing may be left published.
        drop(engine);
        assert!(
            shared.window_preview.lock().is_none(),
            "the render thread's exit must unpublish the window previews"
        );
        ferrous_render::share_window_device(None);
    }
}

/// The window hook (`MULTIVIEW-DESIGN.md` 10.7): when the sheet composes, what the engine hands the
/// classic shell, and what it refuses to hand it.
#[cfg(test)]
mod window_multiview_sheet_tests {
    use super::{multiview_sheet_due, window_sheet_slot};

    #[test]
    fn a_displayed_sheet_keeps_publishing_without_a_lease() {
        // (ring ready, a lease held, the shell displays it, it has published, the rate gate is due)
        //
        // This is the egui window: it samples the published slot and never acquires the ring, so
        // "displayed" is its "a window holds it". Without it an open dock would publish one frame
        // and stop, because nobody holds the ring.
        assert!(
            multiview_sheet_due(true, false, true, true, true),
            "an open dock keeps the sheet publishing"
        );
        // A closed/hidden dock says so, and idle stays idle (one frame of a generation is the only
        // exception, so a consumer can acquire a ring it has never been handed).
        assert!(!multiview_sheet_due(true, false, false, true, true));
        assert!(multiview_sheet_due(true, false, false, false, true));
        // The preview target's rules still hold unchanged.
        assert!(
            multiview_sheet_due(true, true, false, true, true),
            "a lease counts"
        );
        assert!(
            !multiview_sheet_due(true, false, true, true, false),
            "the grid's fps gate is still the bound"
        );
        assert!(
            !multiview_sheet_due(false, false, true, true, true),
            "no ring (withdrawn, CPU, or a failed allocation) is no compose"
        );
    }

    #[test]
    fn the_window_sheet_slot_is_empty_without_a_window_or_a_sheet() {
        // No grid request: no picture, whatever the compositor still holds (the withdraw drops it).
        assert!(window_sheet_slot::<u32>(false, Some((7, 11)), 3).is_none());
        // A compositor that does not draw on the window's device hands out nothing at all: the
        // shell has no texture to sample and keeps its programme picture in every tile.
        assert!(window_sheet_slot::<u32>(true, None, 0).is_none());
        // The window's device, after a sheet compose: the published slot and its identity.
        assert_eq!(
            window_sheet_slot(true, Some((7, 11)), 3),
            Some((7, 11, 3)),
            "the slot is (picture, generation, publication serial)"
        );
        // Closing the grid stops it in the same frame: the render loop's next pass sees no request
        // and no compositor texture, so the accessor answers `None` again.
        assert!(window_sheet_slot::<u32>(false, None, 0).is_none());
    }
}

#[cfg(test)]
mod program_studio_penalty_tests {
    use super::{preview_ring_serves_pane, studio_costs_program_readback};

    /// A ring the engine applied, on an adapter that accepted it, with one consumer: the shape the
    /// Qt pane's shared-preview path has while studio mode is on.
    fn ring_live() -> bool {
        preview_ring_serves_pane(true, true, 1)
    }

    #[test]
    fn a_studio_pane_served_by_its_ring_costs_the_program_nothing() {
        // A1: studio on, but the pane is fed by the preview target. The program keeps its pipelined
        // read-back and asks for no BGRA, so the read-back counter stays where it was.
        assert!(ring_live());
        assert!(!studio_costs_program_readback(true, ring_live()));
    }

    #[test]
    fn the_cpu_studio_fallback_keeps_the_program_readback_and_the_stall() {
        // No ring: the CPU compositor, an adapter that refused one, or a shell that never enabled
        // the target. The staging scene is composed on the CPU after the program's picture, so the
        // old penalties stay exactly as they were.
        assert!(studio_costs_program_readback(true, false));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(false, true, 1)
        ));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(true, false, 1)
        ));
        assert!(studio_costs_program_readback(
            true,
            preview_ring_serves_pane(true, true, 0)
        ));
    }

    #[test]
    fn studio_off_never_pays_the_penalty() {
        // Studio off is the unchanged path whatever the preview target is doing.
        assert!(!studio_costs_program_readback(false, false));
        assert!(!studio_costs_program_readback(false, ring_live()));
    }

    #[test]
    fn a_ring_needs_a_consumer_and_adapter_support_to_serve_the_pane() {
        assert!(preview_ring_serves_pane(true, true, 1));
        assert!(
            !preview_ring_serves_pane(true, true, 0),
            "a ring with no consumer is not serving the pane"
        );
        assert!(
            !preview_ring_serves_pane(true, false, 1),
            "the CPU compositor cannot publish a ring"
        );
        assert!(
            !preview_ring_serves_pane(false, true, 1),
            "an unapplied target has no ring"
        );
    }
}

#[cfg(test)]
mod queued_save_tests {
    use super::*;

    fn queued() -> (QueuedReplaySave, Arc<AtomicBool>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        (
            QueuedReplaySave {
                not_before: None,
                give_up_at: None,
                run: Box::new(|_, _| {}),
                cancel: Box::new(move |_| flag.store(true, Ordering::Relaxed)),
            },
            cancelled,
        )
    }

    #[test]
    fn nothing_queued_means_nothing_to_do() {
        let mut o = Outputs::default();
        assert!(matches!(
            take_due_replay_save(&mut o, Instant::now()),
            QueuedSaveStep::Wait
        ));
    }

    #[test]
    fn a_queued_save_is_given_up_when_no_restart_is_pending() {
        let mut o = Outputs::default();
        let (q, cancelled) = queued();
        o.replay_queued_save = Some(q);
        // No ring and no restart pending: the buffer is not coming back.
        match take_due_replay_save(&mut o, Instant::now()) {
            QueuedSaveStep::Cancel(q) => (q.cancel)("gone".into()),
            _ => panic!("expected the save to be cancelled"),
        }
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(o.replay_queued_save.is_none());
    }

    #[test]
    fn the_settle_time_is_a_few_segments_long() {
        assert!(QUEUED_SAVE_SETTLE >= Duration::from_secs(REPLAY_SEGMENT_SECS.into()));
        assert!(QUEUED_SAVE_SETTLE <= Duration::from_secs(10));
    }
}

/// R12: `set_scenes` must not hold the `scenes` write lock (the render loop's once-a-frame read)
/// across the collection's deep work.
#[cfg(test)]
mod scene_swap_tests {
    use super::*;
    use ferrous_core::{Scene, SceneCollection};
    use std::sync::atomic::AtomicU64;

    /// A collection big enough for the deep compare/clone to dominate a swap: `scenes` scenes of
    /// `items` items each, cloned from one real `SceneItem` (strings, source config, filters).
    fn big_collection(scenes: usize, items: usize) -> SceneCollection {
        let mut c = SceneCollection::default();
        let template = c.scenes[0]
            .items
            .first()
            .cloned()
            .expect("the default collection has one item");
        let base = c.scenes[0].clone();
        c.scenes.clear();
        for s in 0..scenes {
            let mut scene = base.clone();
            scene.name = format!("Scene {s}");
            scene.items.clear();
            for i in 0..items {
                let mut item = template.clone();
                item.id = (s * items + i) as u64 + 1;
                item.name = format!("Item {s}/{i}");
                scene.items.push(item);
            }
            c.scenes.push(scene);
        }
        c.current = 0;
        c
    }

    /// The probe is one static, so the tests that swap (and read it) run one at a time.
    fn serial() -> parking_lot::MutexGuard<'static, ()> {
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        LOCK.lock()
    }

    /// The point of R12: the old critical section (compare + clone under the lock) is O(collection);
    /// the new one is the `Arc` swap plus the studio reconcile (here empty). Measured with the same
    /// collection, on this machine, over 21 swaps (the timer's resolution is ~100 ns on Windows, so
    /// a single sample can read 0).
    #[test]
    fn a_scene_swap_holds_the_lock_for_the_swap_not_for_the_clone() {
        let _serial = serial();
        let a = big_collection(300, 20);
        let mut b = a.clone();
        b.scenes.push(Scene::new("Added"));
        b.scenes[0].name = "Renamed".into();
        let slot = Mutex::new(Arc::new(a.clone()));

        // What the old `set_scenes` held the lock for: the deep equality check and the deep clone.
        let old_critical = {
            let t = Instant::now();
            {
                let guard = slot.lock();
                let same = **guard == a;
                let cloned = Arc::new(a.clone());
                drop(cloned);
                drop(guard);
                let _ = same;
            }
            t.elapsed()
        };
        // The same old section for a typical project (a handful of scenes, a few items each): the
        // hold scaled with the collection, which is the point.
        let typical = big_collection(8, 4);
        let typical_old = {
            let slot = Mutex::new(Arc::new(typical.clone()));
            let t = Instant::now();
            {
                let guard = slot.lock();
                let _ = **guard == typical;
                let cloned = Arc::new(typical.clone());
                drop(cloned);
                drop(guard);
            }
            t.elapsed()
        };

        let mut holds = Vec::new();
        for k in 0..21 {
            let next = if k % 2 == 0 { &b } else { &a };
            assert!(install_scenes(&slot, next, |_, _| {}));
            holds.push(Duration::from_nanos(
                LAST_SCENE_SWAP_HOLD_NS.load(Ordering::Relaxed),
            ));
        }
        holds.sort_unstable();
        let median = holds[holds.len() / 2];
        let max = *holds.last().expect("sampled");
        eprintln!(
            "R12 scene swap: old critical section {old_critical:?} at {} scenes x 20 items, {typical_old:?} at 8 x 4; new hold median {median:?}, max {max:?} over 21 swaps",
            a.scenes.len()
        );
        assert!(
            old_critical > Duration::from_micros(50),
            "the fixture must be big enough to measure: {old_critical:?}"
        );
        assert!(
            max * 10 < old_critical,
            "the swap still holds the lock for the deep work: max {max:?} vs old {old_critical:?}"
        );
        assert!(
            max < Duration::from_micros(50),
            "a swap must be far below a frame: {max:?}"
        );
    }

    /// The render loop's read (`shared.scenes.lock().clone()`) must see a whole collection: the old
    /// one or the new one, never a partial or inconsistent one, while swaps land. The writer runs on
    /// its own thread so the reader and the writer really interleave.
    #[test]
    fn a_reader_sees_the_old_or_the_new_collection_never_a_partial_one() {
        let _serial = serial();
        let small = big_collection(2, 1);
        let large = big_collection(50, 3);
        let slot = Arc::new(Mutex::new(Arc::new(small.clone())));
        let stop = Arc::new(AtomicBool::new(false));
        let (writer_slot, writer_stop) = (slot.clone(), stop.clone());
        let writer = std::thread::spawn(move || {
            for k in 0..60 {
                if writer_stop.load(Ordering::Relaxed) {
                    break;
                }
                let next = if k % 2 == 0 { &large } else { &small };
                install_scenes(&writer_slot, next, |_, _| {});
                std::thread::sleep(Duration::from_millis(1));
            }
        });

        // The reader is the render loop's shape: take the lock, clone the `Arc`, check the collection.
        let mut sizes = Vec::new();
        let mut bad = 0usize;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !writer.is_finished() {
            let snapshot = slot.lock().clone();
            let whole = snapshot.scenes.iter().enumerate().all(|(i, s)| {
                s.name == format!("Scene {i}")
                    && s.items.iter().enumerate().all(|(j, item)| {
                        item.name.starts_with(&format!("Item {i}/"))
                            && item.id == (i * s.items.len() + j) as u64 + 1
                    })
            }) && snapshot.current < snapshot.scenes.len();
            if !whole || !(snapshot.scenes.len() == 2 || snapshot.scenes.len() == 50) {
                bad += 1;
            }
            sizes.push(snapshot.scenes.len());
        }
        stop.store(true, Ordering::Relaxed);
        writer.join().expect("writer");
        assert!(
            sizes.len() > 10,
            "the reader must actually run: {}",
            sizes.len()
        );
        assert_eq!(
            bad, 0,
            "the reader saw a partial or inconsistent collection"
        );
        assert!(
            sizes.contains(&2) && sizes.contains(&50),
            "both collections must have been observed: {sizes:?}"
        );
    }

    /// No behaviour change: an equal collection is not republished (same `Arc`, no callback), and a
    /// changed one swaps once and reports the old/new pair the studio reconcile needs.
    #[test]
    fn an_unchanged_collection_is_not_republished_and_a_changed_one_reports_the_pair() {
        let _serial = serial();
        let a = big_collection(3, 2);
        let slot = Mutex::new(Arc::new(a.clone()));
        let before = slot.lock().clone();

        let callbacks: AtomicU64 = AtomicU64::new(0);
        assert!(!install_scenes(&slot, &a, |_, _| {
            callbacks.fetch_add(1, Ordering::Relaxed);
        }));
        assert_eq!(callbacks.load(Ordering::Relaxed), 0);
        assert!(
            Arc::ptr_eq(&slot.lock().clone(), &before),
            "an equal collection must not be re-published"
        );

        let mut b = a.clone();
        b.scenes.push(Scene::new("Added"));
        let mut saw = None;
        assert!(install_scenes(&slot, &b, |old, new| {
            saw = Some((old.scenes.len(), new.scenes.len()));
        }));
        assert_eq!(saw, Some((3, 4)));
        assert_eq!(slot.lock().scenes.len(), 4);
        assert_eq!(
            slot.lock().current,
            0,
            "the collection is published as given"
        );
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;
    use ferrous_core::{SceneCollection, SourceConfig};

    fn color() -> SourceConfig {
        SourceConfig::Color {
            bgra: [1, 2, 3, 255],
            width: 16,
            height: 16,
        }
    }

    /// A `SourceEnv` for source syncing in tests: no event receiver, a private retry set.
    fn test_env() -> SourceEnv {
        let (events, _rx) = crossbeam_channel::bounded(16);
        SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            events,
            retry: Arc::new(Mutex::new(HashSet::new())),
            link_receivers: Arc::new(Mutex::new(HashMap::new())),
            canvas: (1920, 1080),
            vertical_canvas: None,
        }
    }

    /// A: item (visible), hidden item, nested scene B.  B: one item.  C: one item.
    fn collection() -> (SceneCollection, [u64; 5]) {
        let mut c = SceneCollection::default();
        let a = 0;
        let b = c.add_scene("B");
        let cc = c.add_scene("C");
        c.scenes[a].name = "A".into();
        let shown = c.add_item_to(a, "shown", color());
        let hidden = c.add_item_to(a, "hidden", color());
        c.scenes[a]
            .items
            .iter_mut()
            .find(|i| i.id == hidden)
            .unwrap()
            .visible = false;
        let inb = c.add_item_to(b, "inb", color());
        let nest = c.add_item_to(a, "nest", SourceConfig::Scene { name: "B".into() });
        let inc = c.add_item_to(cc, "inc", color());
        let _ = inb;
        (c, [shown, hidden, nest, inb, inc])
    }

    #[test]
    fn only_what_is_on_screen_is_shown() {
        let (c, [shown, hidden, nest, inb, inc]) = collection();
        let s = shown_items(&c, 0, None, None, &[]);
        assert!(
            s.contains(&shown) && s.contains(&nest) && s.contains(&inb),
            "{s:?}"
        );
        assert!(!s.contains(&hidden) && !s.contains(&inc));
        // The studio preview scene and a Link scene target count too.
        let s = shown_items(&c, 0, Some(2), None, &[]);
        assert!(s.contains(&inc));
        let s = shown_items(
            &c,
            0,
            None,
            None,
            &[ferrous_core::LinkSourceTarget::Scene { name: "C".into() }],
        );
        assert!(s.contains(&inc));
        // A scene that nests itself can't loop.
        let mut c2 = c.clone();
        c2.add_item_to(1, "self", SourceConfig::Scene { name: "B".into() });
        let _ = shown_items(&c2, 1, None, None, &[]);
    }

    /// With only the vertical canvas drawn, an item that only the main layout shows (and has no sound)
    /// rests, and one only the vertical layout shows runs; with only the main canvas drawn it is the
    /// other way round. Sources that bring sound follow either layout.
    #[test]
    fn only_the_canvas_being_drawn_decides_what_runs() {
        let mut c = SceneCollection::default();
        let main_only = c.add_item_to(0, "main only", color());
        let vert_only = c.add_item_to(0, "vertical only", color());
        let both = c.add_item_to(0, "both", color());
        let sound = c.add_item_to(
            0,
            "sound",
            SourceConfig::Media {
                input: "x.mp4".into(),
                looping: false,
                hw_decode: false,
            },
        );
        let sc = &mut c.scenes[0];
        for (id, vis) in [
            (main_only, false),
            (vert_only, true),
            (both, true),
            (sound, false),
        ] {
            sc.vertical.push(ferrous_core::scene::VerticalPlacement {
                item_id: id,
                visible: vis,
                transform: Default::default(),
            });
        }
        sc.items
            .iter_mut()
            .find(|i| i.id == vert_only)
            .unwrap()
            .visible = false;
        // Lined up in studio mode it runs, but nobody hears it until it is on air.
        let mut two = c.clone();
        two.scenes.push(ferrous_core::Scene::new("Next"));
        let next = two.add_item_to(1, "Song", two.scenes[0].items[0].source.clone());
        let both_on = CanvasUse::BOTH;
        let runs = shown_items_for(&two, 0, Some(1), None, &[], both_on, None);
        assert!(runs.contains(&next));
        assert!(!heard_items(&two, 0, None, &[], both_on).contains(&next));
        assert!(heard_items(&two, 1, None, &[], both_on).contains(&next));
        two.scenes[1].items[0].audio_monitor = 1;
        assert!(heard_items(&two, 0, None, &[], both_on).contains(&next));

        let run = |use_: CanvasUse| shown_items_for(&c, 0, None, None, &[], use_, None);
        let v = run(CanvasUse {
            main: false,
            vertical: true,
        });
        assert!(
            !v.contains(&main_only)
                && v.contains(&vert_only)
                && v.contains(&both)
                && v.contains(&sound),
            "vertical only: {v:?}"
        );
        let m = run(CanvasUse {
            main: true,
            vertical: false,
        });
        assert!(
            m.contains(&main_only)
                && !m.contains(&vert_only)
                && m.contains(&both)
                && m.contains(&sound),
            "main only: {m:?}"
        );
        let b = run(CanvasUse::BOTH);
        assert!(b.contains(&main_only) && b.contains(&vert_only) && b.contains(&both));
        // Nothing drawn is a real state after the first frame: nothing needs to run.
        let none = CanvasUse::from_frame(false, false);
        assert!(!none.main && !none.vertical);
    }

    /// A filtered source composes to the same picture whether its filters run as GPU passes or on the
    /// CPU (the GPU path is only taken on a real or forced GPU; skipped when there is none).
    #[test]
    fn filtered_sources_compose_the_same_on_gpu_and_cpu() {
        use ferrous_core::filters::{Filter, VideoFilter};
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut gpu, err) = Renderer::new(128, 72, true);
        if err.is_some() || !gpu.is_gpu() {
            eprintln!("no GPU; skipping");
            return;
        }
        let (mut cpu, _) = Renderer::new(128, 72, false);
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        // Static sources, so both renderers see exactly the same frames: a skin-toned card through colour
        // correction, with a green card keyed out on top of it.
        let skin = c.add_item_to(
            0,
            "skin",
            SourceConfig::Color {
                bgra: [120, 150, 220, 255],
                width: 128,
                height: 72,
            },
        );
        let green = c.add_item_to(
            0,
            "green",
            SourceConfig::Color {
                bgra: [30, 200, 40, 255],
                width: 64,
                height: 72,
            },
        );
        for it in c.scenes[0].items.iter_mut() {
            if it.id == skin {
                it.video_filters = vec![Filter {
                    enabled: true,
                    filter: VideoFilter::ColorCorrection {
                        gamma: 0.2,
                        contrast: 0.2,
                        brightness: 0.05,
                        saturation: 0.5,
                        hue_shift: 30.0,
                        opacity: 0.9,
                    },
                }];
            } else if it.id == green {
                it.video_filters = vec![Filter {
                    enabled: true,
                    filter: VideoFilter::ChromaKey {
                        key_rgb: [0, 255, 0],
                        similarity: 400,
                        smoothness: 80,
                        spill: 100,
                    },
                }];
            }
        }
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for it in c.scenes[0].items.clone() {
            for _ in 0..100 {
                if item_frame(&mut cache, &it).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut warnings = NestWarnings::default();
        let mut path = Vec::new();
        let no_overrides = ferrous_render::TransformOverrides::new();
        let a = compose_nested(
            &c.scenes[0],
            Some(&c),
            &mut cache,
            &mut gpu,
            0,
            &mut path,
            &mut warnings,
            &no_overrides,
        );
        path.clear();
        let b = compose_nested(
            &c.scenes[0],
            Some(&c),
            &mut cache,
            &mut cpu,
            0,
            &mut path,
            &mut warnings,
            &no_overrides,
        );
        let worst = a
            .data
            .iter()
            .zip(b.data.iter())
            .map(|(x, y)| (*x as i32 - *y as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 4, "GPU and CPU filtered scenes differ by {worst}");
    }

    #[test]
    fn a_clone_shares_its_originals_picture_and_keeps_it_running() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let orig = c.add_item_to(
            0,
            "cam",
            SourceConfig::TestPattern {
                width: 64,
                height: 36,
            },
        );
        let copy = c.add_item_to(1, "cam (clone)", SourceConfig::Clone { source: orig });
        let again = c.add_item_to(1, "clone of clone", SourceConfig::Clone { source: copy });
        let me = c.add_item_to(1, "self", SourceConfig::Clone { source: 0 });
        c.scenes[1]
            .items
            .iter_mut()
            .find(|i| i.id == me)
            .unwrap()
            .source = SourceConfig::Clone { source: me };

        // Only scene B is on screen, yet the original (in A) must run.
        let on_screen = shown_items(&c, 1, None, None, &[]);
        assert!(on_screen.contains(&orig));

        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(cache[&orig].source.is_some());
        assert!(cache[&copy].source.is_none(), "a clone never captures");

        let item = |id: u64| {
            c.scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == id)
                .unwrap()
                .clone()
        };
        let mut frame = None;
        for _ in 0..100 {
            frame = item_frame(&mut cache, &item(copy));
            if frame.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let f = frame.expect("the clone shows the original's frame");
        assert_eq!((f.width, f.height), (64, 36));
        assert!(
            item_frame(&mut cache, &item(again)).is_none(),
            "a clone of a clone shows nothing"
        );
        assert!(
            item_frame(&mut cache, &item(me)).is_none(),
            "a self-clone shows nothing"
        );
    }

    /// The vertical canvas composed small for its pane shows the same layout as the whole one, with a
    /// nested scene that has to be drawn on its own included.
    #[test]
    fn a_small_vertical_canvas_shows_the_same_layout() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let colour = |bgra, width, height| SourceConfig::Color {
            bgra,
            width,
            height,
        };
        c.add_item_to(0, "back", colour([200, 40, 10, 255], 160, 80));
        c.add_item_to(1, "one", colour([30, 90, 210, 255], 80, 80));
        c.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        // See-through, so it goes through a picture of its own.
        c.scenes[0].items[1].transform.opacity = 0.5;
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for i in c.scenes.iter().flat_map(|s| &s.items) {
            for _ in 0..100 {
                if matches!(i.source, SourceConfig::Scene { .. })
                    || item_frame(&mut cache, i).is_some()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let (canvas, main) = ((80, 160), (160, 80));
        let mut r = Renderer::new(canvas.0, canvas.1, false).0;
        let mut draw = |r: &mut Renderer| {
            compose_vertical(
                &c.scenes[0],
                &c,
                &mut cache,
                r,
                canvas,
                main,
                &mut NestWarnings::default(),
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let whole = draw(&mut r);
        r.set_canvas_size(40, 80).unwrap();
        let small = draw(&mut r);
        assert_eq!((small.width, small.height), (40, 80));
        // Away from the edges, every pixel is the one twice as far along in the whole picture.
        let at = |f: &VideoFrame, x: u32, y: u32| {
            let i = ((y * f.width + x) * 4) as usize;
            [f.data[i], f.data[i + 1], f.data[i + 2]]
        };
        for (x, y) in [(5, 5), (10, 38), (30, 38), (18, 40), (24, 40), (20, 75)] {
            let (a, b) = (at(&small, x, y), at(&whole, x * 2, y * 2));
            let worst = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max();
            assert!(worst <= Some(3), "at {x},{y}: {a:?} against {b:?}");
        }
        assert_ne!(
            at(&small, 10, 40),
            at(&small, 30, 40),
            "the inner scene shows"
        );
    }

    /// A nested scene drawn in place gives the picture composing it on its own first gives, and
    /// anything that would differ goes the old way.
    #[test]
    fn a_nested_scene_drawn_in_place_is_the_same_picture() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let colour = |bgra, width, height| SourceConfig::Color {
            bgra,
            width,
            height,
        };
        c.add_item_to(0, "back", colour([200, 40, 10, 255], 64, 64));
        c.add_item_to(1, "one", colour([30, 90, 210, 255], 40, 32));
        c.add_item_to(1, "two", colour([10, 220, 60, 128], 16, 16));
        c.scenes[1].items[1].transform.x = 32.0;
        c.scenes[1].items[1].transform.y = 24.0;
        c.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        let env = test_env();
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        for i in c.scenes.iter().flat_map(|s| &s.items) {
            for _ in 0..100 {
                if matches!(i.source, SourceConfig::Scene { .. })
                    || item_frame(&mut cache, i).is_some()
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let none = ferrous_render::TransformOverrides::new();
        let mut renderer = Renderer::new(64, 64, false).0;
        let mut check = |c: &SceneCollection, in_place: bool| {
            let whole = compose_nested(
                &c.scenes[0],
                Some(c),
                &mut cache,
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &none,
            );
            let outer = &c.scenes[0].items[1];
            assert_eq!(
                draws_in_place(
                    &c.scenes[1],
                    c,
                    &cache,
                    outer,
                    &outer.transform,
                    (64, 64),
                    (64, 64),
                    0
                ),
                in_place
            );
            let inner = compose_nested(
                &c.scenes[1],
                Some(c),
                &mut cache,
                &mut renderer,
                1,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &none,
            );
            let back = item_frame(&mut cache, &c.scenes[0].items[0]).unwrap();
            let expected = renderer.compose(&[
                Layer {
                    frame: &back,
                    transform: c.scenes[0].items[0].transform,
                    filters: &[],
                },
                Layer {
                    frame: &inner,
                    transform: outer.transform,
                    filters: &[],
                },
            ]);
            let worst = whole
                .data
                .iter()
                .zip(expected.data.iter())
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(2), "differs by {worst:?}");
        };
        check(&c, true);
        // Moved and halved, everything still inside.
        let t = &mut c.scenes[0].items[1].transform;
        (t.x, t.y, t.scale_x, t.scale_y) = (8.0, 4.0, 0.5, 0.5);
        check(&c, true);
        // Half see-through: overlapping sources would show through each other.
        c.scenes[0].items[1].transform.opacity = 0.5;
        check(&c, false);
        c.scenes[0].items[1].transform.opacity = 1.0;
        // A source over the inner scene's edge is cut there.
        c.scenes[1].items[0].transform.x = 40.0;
        check(&c, false);
    }

    /// A nested-scene item's filter chain is the item's own chain, like any other layer: it draws
    /// filtered (it used to be dropped silently), and it matches the same source + filter flattened
    /// into the scene.
    #[test]
    fn a_nested_scene_item_applies_its_own_filters() {
        use ferrous_core::filters::{Filter, VideoFilter};
        let chain = vec![Filter {
            enabled: true,
            filter: VideoFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.2,
                brightness: 0.15,
                saturation: 0.4,
                hue_shift: 25.0,
                opacity: 1.0,
            },
        }];
        let colour = SourceConfig::Color {
            bgra: [30, 90, 210, 255],
            width: 32,
            height: 32,
        };

        // Nested: A holds nested scene B; B holds the colour; the nested item carries the filter.
        let mut nested = SceneCollection::default();
        nested.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        let inner = nested.add_item_to(1, "colour", colour.clone());
        nested.add_item_to(0, "B", SourceConfig::Scene { name: "B".into() });
        nested.scenes[0].items[0].video_filters = chain.clone();

        // Flattened: A holds the same colour with the same filter.
        let mut flat = SceneCollection::default();
        flat.scenes = vec![ferrous_core::Scene::new("A")];
        let flat_item = flat.add_item_to(0, "colour", colour);
        flat.scenes[0].items[0].video_filters = chain;

        let env = test_env();
        let mut ncache = HashMap::new();
        let mut fcache = HashMap::new();
        sync_sources(
            &mut ncache,
            &nested,
            &env,
            &shown_items(&nested, 0, None, None, &[]),
        );
        sync_sources(
            &mut fcache,
            &flat,
            &env,
            &shown_items(&flat, 0, None, None, &[]),
        );
        let wait = |cache: &mut HashMap<u64, CachedSource>, item: &ferrous_core::SceneItem| {
            for _ in 0..100 {
                if item_frame(cache, item).is_some() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(
            wait(
                &mut ncache,
                nested.scenes[1]
                    .items
                    .iter()
                    .find(|i| i.id == inner)
                    .unwrap()
            ),
            "the nested colour produced a frame"
        );
        assert!(
            wait(
                &mut fcache,
                flat.scenes[0]
                    .items
                    .iter()
                    .find(|i| i.id == flat_item)
                    .unwrap()
            ),
            "the flattened colour produced a frame"
        );

        let compose = |c: &SceneCollection, cache: &mut HashMap<u64, CachedSource>| {
            let mut renderer = Renderer::new(32, 32, false).0;
            compose_nested(
                &c.scenes[0],
                Some(c),
                cache,
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut NestWarnings::default(),
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let filtered = compose(&nested, &mut ncache);
        let flattened = compose(&flat, &mut fcache);
        let worst = filtered
            .data
            .iter()
            .zip(flattened.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            worst <= 1,
            "a filtered nested scene differs from the flattened source by {worst}"
        );

        // The same nested scene without the chain must look different: proves it was applied, not
        // dropped (the old behaviour).
        nested.scenes[0].items[0].video_filters.clear();
        let unfiltered = compose(&nested, &mut ncache);
        let changed = filtered
            .data
            .iter()
            .zip(unfiltered.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            changed > 4,
            "the nested item's filter must change the picture (difference {changed})"
        );
    }

    /// The depth cap cuts a path, reports it exactly once (engine event) naming the scenes and the
    /// depth, and keeps drawing the levels below the cap deterministically. It does not draw the
    /// truncated layer silently.
    #[test]
    fn the_nesting_depth_cap_is_reported_once_per_path() {
        let names = ["A", "B", "C", "D", "E", "F"];
        let mut c = SceneCollection::default();
        c.scenes = names.iter().map(|n| ferrous_core::Scene::new(*n)).collect();
        for (i, next) in names.iter().skip(1).enumerate() {
            c.add_item_to(
                i,
                "nest",
                SourceConfig::Scene {
                    name: (*next).into(),
                },
            );
        }
        let (events, rx) = crossbeam_channel::bounded(8);
        let mut warnings = NestWarnings::with_events(events);
        let mut renderer = Renderer::new(16, 16, false).0;
        let mut first: Option<VideoFrame> = None;
        for _ in 0..5 {
            let f = compose_nested(
                &c.scenes[0],
                Some(&c),
                &mut HashMap::new(),
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut warnings,
                &ferrous_render::TransformOverrides::new(),
            );
            match &first {
                Some(f0) => assert_eq!(f.data, f0.data, "truncated paths render deterministically"),
                None => first = Some(f),
            }
        }
        let raised: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            raised.len(),
            1,
            "one warning, not one per frame: {raised:?}"
        );
        match &raised[0] {
            EngineEvent::Error(message) => {
                for needle in ["\"E\"", "\"F\"", "depth 5", "A -> B -> C -> D -> E -> F"] {
                    assert!(message.contains(needle), "missing {needle:?}: {message}");
                }
            }
            other => panic!("expected an error event, got {other:?}"),
        }
    }

    /// A cycle already in a hand-edited collection is not removed: it renders deterministically
    /// (the depth cap stops the recursion), and the scene doctor reports `scene_cycle`.
    #[test]
    fn a_hand_edited_cycle_still_renders_deterministically() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A"), ferrous_core::Scene::new("B")];
        c.add_item_to(0, "nest B", SourceConfig::Scene { name: "B".into() });
        c.add_item_to(1, "nest A", SourceConfig::Scene { name: "A".into() });
        let mut renderer = Renderer::new(16, 16, false).0;
        let mut warnings = NestWarnings::default();
        let mut compose = || {
            compose_nested(
                &c.scenes[0],
                Some(&c),
                &mut HashMap::new(),
                &mut renderer,
                0,
                &mut Vec::new(),
                &mut warnings,
                &ferrous_render::TransformOverrides::new(),
            )
        };
        let first = compose();
        let again = compose();
        drop(compose);
        assert_eq!(
            first.data, again.data,
            "a hand-built cycle renders the same picture every time"
        );
        assert_eq!(
            warnings.reported.len(),
            1,
            "the truncated cycle is reported"
        );
    }

    /// A clone whose original was removed keeps the old id (it is not retargeted or cleared) and
    /// draws nothing. This pins the corrected `ferrous_source_remove` documentation.
    #[test]
    fn a_clone_whose_original_was_removed_draws_nothing() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let orig = c.add_item_to(
            0,
            "cam",
            SourceConfig::TestPattern {
                width: 32,
                height: 18,
            },
        );
        let clone = c.add_item_to(0, "cam clone", SourceConfig::Clone { source: orig });
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &shown);
        let item = |c: &SceneCollection, id| {
            c.scenes
                .iter()
                .flat_map(|s| &s.items)
                .find(|i| i.id == id)
                .unwrap()
                .clone()
        };
        let mut ready = false;
        for _ in 0..100 {
            if item_frame(&mut cache, &item(&c, clone)).is_some() {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready, "the clone shows the original before it is removed");

        c.scenes[0].items.retain(|i| i.id != orig);
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        let kept = item(&c, clone);
        assert!(
            matches!(kept.source, SourceConfig::Clone { source } if source == orig),
            "the clone keeps pointing at the removed id"
        );
        assert!(
            item_frame(&mut cache, &kept).is_none(),
            "the clone draws nothing, and no error channel exists for the layer"
        );
    }

    /// A 160x160 scene with one 64x64 solid block whose top-left corner is (8, 8) on the program
    /// canvas. It needs no capture device: a `Color` source has its picture at once.
    fn drag_fixture() -> (SceneCollection, u64) {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(
            0,
            "block",
            SourceConfig::Color {
                bgra: [0, 0, 255, 255],
                width: 64,
                height: 64,
            },
        );
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .transform = ferrous_core::Transform {
            x: 8.0,
            y: 8.0,
            ..ferrous_core::Transform::default()
        };
        (c, id)
    }

    fn drag_cache(c: &SceneCollection) -> HashMap<u64, CachedSource> {
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(c, 0, None, None, &[]);
        sync_sources(&mut cache, c, &env, &shown);
        for it in c.scenes[0].items.iter() {
            for _ in 0..100 {
                if item_frame(&mut cache, it).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        cache
    }

    /// One program compose through the real layer path on a caller-owned renderer, so the memo and
    /// the static prefix are the ones a second call sees.
    fn compose_program(
        c: &SceneCollection,
        cache: &mut HashMap<u64, CachedSource>,
        renderer: &mut Renderer,
        overrides: &ferrous_render::TransformOverrides,
    ) -> VideoFrame {
        compose_nested(
            &c.scenes[0],
            Some(c),
            cache,
            renderer,
            0,
            &mut Vec::new(),
            &mut NestWarnings::default(),
            overrides,
        )
    }

    fn px(f: &VideoFrame, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * f.width + x) * 4) as usize;
        [f.data[i], f.data[i + 1], f.data[i + 2], f.data[i + 3]]
    }

    /// The gesture draws where the pointer is, the scene is not written, and clearing the override
    /// gives back the same bytes. The last part is also the memo answer: both the scene memo and the
    /// static prefix key on the composed layer set (which carries the transform), so the override
    /// needs no bypass — a moved layer is a different key, and the scene's key is served again once
    /// the override is gone. Were the key blind to the transform, this would come back as the
    /// *moved* picture.
    #[test]
    fn a_drag_override_moves_the_picture_and_clearing_it_restores_the_scene() {
        let (c, id) = drag_fixture();
        let mut cache = drag_cache(&c);
        let mut renderer = Renderer::new(160, 160, false).0;
        let now = Instant::now();

        let base = compose_program(
            &c,
            &mut cache,
            &mut renderer,
            &ferrous_render::TransformOverrides::new(),
        );
        let background = px(&base, 150, 150);
        assert_ne!(px(&base, 12, 12), background, "the block is drawn at (8,8)");

        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id,
            ferrous_core::Transform {
                x: 88.0,
                y: 8.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        let moved = compose_program(&c, &mut cache, &mut renderer, &o);
        assert_eq!(
            px(&moved, 92, 12),
            px(&base, 12, 12),
            "the picture is at the dragged place"
        );
        assert_eq!(px(&moved, 12, 12), background, "and no longer where it was");
        assert_eq!(
            c.scenes[0].items[0].transform.x, 8.0,
            "the override never reaches the scene"
        );

        o.remove(CanvasTarget::Program, id);
        let cleared = compose_program(&c, &mut cache, &mut renderer, &o);
        assert_eq!(
            cleared.data, base.data,
            "clearing restores the scene's own picture, byte for byte"
        );
    }

    /// The canvas in the entry is the one that moves: a program override leaves the vertical
    /// picture alone, a vertical override leaves the program picture alone, and an entry for
    /// another item changes nothing.
    #[test]
    fn an_override_only_moves_its_own_canvas_and_item() {
        let (c, id) = drag_fixture();
        let mut cache = drag_cache(&c);
        let mut main = Renderer::new(160, 160, false).0;
        let mut vert = Renderer::new(90, 160, false).0;
        let (mw, mh) = (160u32, 160u32);
        let (vw, vh) = (90u32, 160u32);
        let now = Instant::now();
        let no = || ferrous_render::TransformOverrides::new();

        let vbase = compose_vertical(
            &c.scenes[0],
            &c,
            &mut cache,
            &mut vert,
            (vw, vh),
            (mw, mh),
            &mut NestWarnings::default(),
            &no(),
        );
        let pbase = compose_program(&c, &mut cache, &mut main, &no());

        // Where the vertical layout puts the block, then 20 px right of that.
        let auto = c.scenes[0]
            .vertical_layout(&c.scenes[0].items[0], (vw, vh), (mw, mh))
            .0;
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Vertical,
            id,
            ferrous_core::Transform {
                x: auto.x + 20.0,
                ..auto
            },
            now,
        );
        let v = compose_vertical(
            &c.scenes[0],
            &c,
            &mut cache,
            &mut vert,
            (vw, vh),
            (mw, mh),
            &mut NestWarnings::default(),
            &o,
        );
        assert_ne!(v.data, vbase.data, "the vertical picture follows it");
        assert_eq!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data,
            "the program picture does not"
        );

        // A program override: the program picture moves, the vertical one does not.
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id,
            ferrous_core::Transform {
                x: 88.0,
                y: 8.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        assert_ne!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data,
            "the program picture follows it"
        );
        assert_eq!(
            compose_vertical(
                &c.scenes[0],
                &c,
                &mut cache,
                &mut vert,
                (vw, vh),
                (mw, mh),
                &mut NestWarnings::default(),
                &o,
            )
            .data,
            vbase.data,
            "the vertical picture does not"
        );

        // An entry for an item that is not in the scene: nothing moves.
        let mut o = ferrous_render::TransformOverrides::new();
        o.set(
            CanvasTarget::Program,
            id + 10_000,
            ferrous_core::Transform {
                x: 40.0,
                y: 40.0,
                ..ferrous_core::Transform::default()
            },
            now,
        );
        assert_eq!(
            compose_program(&c, &mut cache, &mut main, &o).data,
            pbase.data
        );
    }

    /// The safety net the engine calls on a collection swap and on a device rebuild drops every
    /// entry, so a gesture the shell never finished cannot keep a picture displaced.
    #[test]
    fn a_scene_change_drops_every_drag_override() {
        let slot = Mutex::new(Arc::new(ferrous_render::TransformOverrides::new()));
        {
            let mut o = ferrous_render::TransformOverrides::new();
            o.set(
                CanvasTarget::Program,
                1,
                ferrous_core::Transform {
                    x: 10.0,
                    ..ferrous_core::Transform::default()
                },
                Instant::now(),
            );
            o.set(
                CanvasTarget::Vertical,
                1,
                ferrous_core::Transform {
                    y: 10.0,
                    ..ferrous_core::Transform::default()
                },
                Instant::now(),
            );
            *slot.lock() = Arc::new(o);
        }
        assert_eq!(slot.lock().len(), 2);

        clear_drag_overrides(&slot);
        let after = slot.lock();
        assert!(
            after.is_empty(),
            "no stale placement survives a scene change"
        );
        assert_eq!(after.get(CanvasTarget::Program, 1), None);
        assert_eq!(after.get(CanvasTarget::Vertical, 1), None);
    }

    /// Slow sources start on a helper thread: the render thread's pass returns at once and a later
    /// pass picks up the result (here an error), and a start abandoned by a settings change is ignored.
    #[test]
    fn slow_sources_start_off_the_render_thread() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(
            0,
            "pic",
            SourceConfig::Image {
                path: "/no/such/picture.png".into(),
            },
        );
        let env = test_env();
        let mut cache = HashMap::new();
        let shown = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &shown);
        assert!(cache[&id].starting.is_some(), "started on a helper thread");
        assert!(
            cache[&id].error.is_none(),
            "no result yet on the render thread"
        );
        let mut done = false;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            sync_sources(&mut cache, &c, &env, &shown);
            if cache[&id].error.is_some() {
                done = true;
                break;
            }
        }
        assert!(done, "the start's result arrives on a later pass");
        assert!(cache[&id].starting.is_none() && cache[&id].source.is_none());

        // New settings while a start runs: that start is dropped and the new one goes ahead at once.
        let mut c2 = c.clone();
        cache.get_mut(&id).unwrap().last_attempt = Instant::now() - Duration::from_secs(60);
        sync_sources(&mut cache, &c2, &env, &shown);
        assert!(cache[&id].starting.is_some());
        c2.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = SourceConfig::Image {
            path: "/another/missing.png".into(),
        };
        sync_sources(&mut cache, &c2, &env, &shown);
        let p = cache[&id]
            .starting
            .as_ref()
            .expect("restarted with the new settings");
        assert!(
            matches!(&p.config, SourceConfig::Image { path } if path.to_string_lossy().contains("another"))
        );
    }

    #[test]
    fn unseen_sources_neither_start_nor_survive_the_grace_period() {
        let (c, [shown, hidden, ..]) = collection();
        let env = test_env();
        let mut cache = HashMap::new();
        let on_screen = shown_items(&c, 0, None, None, &[]);
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(cache[&shown].source.is_some(), "a shown source starts");
        assert!(cache[&hidden].source.is_none(), "a hidden one doesn't");

        // Showing it starts it; hiding it again keeps it through the grace
        // period, then stops it.
        let all: HashSet<u64> = cache.keys().copied().collect();
        sync_sources(&mut cache, &c, &env, &all);
        assert!(cache[&hidden].source.is_some());
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(
            cache[&hidden].source.is_some(),
            "kept during the grace period"
        );
        cache.get_mut(&hidden).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(
            cache[&hidden].source.is_none(),
            "stopped once idle for long enough"
        );

        // "Keep running" exempts an item.
        let mut c = c;
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == hidden)
            .unwrap()
            .keep_running = true;
        cache.get_mut(&hidden).unwrap().last_attempt = Instant::now() - Duration::from_secs(60); // past the retry throttle
        sync_sources(&mut cache, &c, &env, &on_screen);
        assert!(cache[&hidden].source.is_some());
    }

    // ---- FILTERS-AB: the pane's second chain shares the item's one model ----

    /// FILTERS-AB step 2: an item's A/B chain is a *second* chain (its own LUT cache) that plans
    /// against the applied chain's background-removal model, so a comparison never starts a second
    /// ONNX worker for one item.
    #[test]
    fn a_cached_source_plans_the_ab_on_a_second_chain_sharing_one_model() {
        let env = test_env();
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Cam", media());
        let mut cache = HashMap::new();
        sync_sources(&mut cache, &c, &env, &shown_items(&c, 0, None, None, &[]));
        let entry = cache.get(&id).expect("the item is cached");
        assert!(
            entry.filters.shares_matte_with(&entry.filters_preview),
            "the A/B chain plans against the applied chain's background-removal model"
        );
    }

    // ---- per-source audio write path (DESIGN-AUDIO-PARITY slice 1) ----

    fn media() -> SourceConfig {
        SourceConfig::Media {
            input: "missing.mp4".into(),
            looping: false,
            hw_decode: false,
        }
    }

    /// Finding 5's decision table at the source boundary: visible -> video+audio; hidden and
    /// audio-monitored -> audio only; hidden otherwise -> neither, whether or not `keep_running`
    /// holds the source alive.
    #[test]
    fn a_hidden_source_is_audio_only_only_when_monitored() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(0, "Media", media());
        let mut item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .clone();
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::HIDDEN
        );
        assert_eq!(
            source_activity(&item, true, true),
            ferrous_capture::SourceActivity::VISIBLE
        );

        item.audio_monitor = 1;
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::AUDIO_ONLY
        );

        item.audio_monitor = 0;
        item.keep_running = true;
        assert_eq!(
            source_activity(&item, false, false),
            ferrous_capture::SourceActivity::HIDDEN,
            "keep_running keeps the source alive, not its video"
        );
    }

    struct RecordActivity(std::sync::Arc<parking_lot::Mutex<Vec<ferrous_capture::SourceActivity>>>);

    impl Source for RecordActivity {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn set_activity(&mut self, activity: ferrous_capture::SourceActivity) {
            self.0.lock().push(activity);
        }
    }

    /// The integration half of the state table: `sync_sources` actually tells the live source when
    /// it is hidden, audio-only or visible, and reports a video resume so the render loop composes.
    #[test]
    fn a_hidden_source_is_told_audio_only_and_a_resume_is_reported() {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let id = c.add_item_to(0, "Media", media());
        let env = test_env();
        let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .unwrap()
            .clone();
        let mut entry = audio_cache(&env, &item);
        entry.source = Some(Box::new(RecordActivity(seen.clone())));
        let mut cache = HashMap::new();
        cache.insert(id, entry);

        let nobody = HashSet::new();
        assert!(!sync_sources(&mut cache, &c, &env, &nobody));
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::HIDDEN)
        );

        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .audio_monitor = 1;
        assert!(!sync_sources(&mut cache, &c, &env, &nobody));
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::AUDIO_ONLY)
        );

        let shown: HashSet<u64> = [id].into_iter().collect();
        assert!(
            sync_sources_with_video(&mut cache, &c, &env, &shown, &shown),
            "returning to video is reported so the render loop composes once"
        );
        assert_eq!(
            seen.lock().last().copied(),
            Some(ferrous_capture::SourceActivity::VISIBLE)
        );
    }

    /// A cached source with its mixer channel but no running capture, and a start throttle that
    /// keeps `sync_sources` from spawning one: the audio apply still runs at the end of the pass.
    fn audio_cache(env: &SourceEnv, item: &ferrous_core::SceneItem) -> CachedSource {
        let filters = ferrous_render::filters::VideoFilterChain::default();
        let mut filters_preview = ferrous_render::filters::VideoFilterChain::default();
        filters_preview.set_matte_share(filters.matte_share());
        CachedSource {
            config: item.source.clone(),
            source: None,
            capture: None,
            last_attempt: Instant::now(),
            error: None,
            size: (0, 0),
            audio: Some(
                env.mixer
                    .source_channel(&format!("source-{}", item.id), &item.name),
            ),
            audio_applied: None,
            filters,
            filters_preview,
            filter_error: None,
            perf: SourcePerf::default(),
            acc: (0.0, 0.0, 0.0, false),
            idle_since: None,
            starting: None,
            shown: None,
            #[cfg(windows)]
            cursor: None,
            frame_serial: None,
            cursor_key: None,
            activity: ferrous_capture::SourceActivity::VISIBLE,
        }
    }

    /// The snap-back regression: an item edit reaches the channel; a channel-only edit is not
    /// reverted by the next pass; a later collection edit still reaches the channel.
    #[test]
    fn an_item_audio_edit_reaches_the_channel_and_channel_edits_are_not_reverted() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Game audio", media());
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.visible = false; // off canvas: the apply must not depend on visibility
            item.audio_volume = 0.5;
            item.audio_muted = true;
            item.audio_balance = -0.5;
            item.audio_tracks = 0b100;
            item.audio_monitor = 1;
            item.audio_sync_ms = 80;
        }
        let env = test_env();
        let mut cache = HashMap::new();
        {
            let item = c.scenes[0].items.iter().find(|i| i.id == id).unwrap();
            cache.insert(id, audio_cache(&env, item));
        }
        let nobody = HashSet::new();
        sync_sources(&mut cache, &c, &env, &nobody);

        let ch = cache[&id].audio.clone().expect("channel kept during grace");
        assert_eq!(ch.volume(), 0.5);
        assert!(ch.muted());
        assert_eq!(ch.balance(), -0.5);
        assert_eq!(ch.tracks(), 0b100);
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::MonitorOnly);
        assert_eq!(ch.delay_ms(), 80);

        // A channel-only edit (Qt strip, hotkey, remote) sticks: the next pass does not re-apply
        // the unchanged item block over it.
        ch.set_volume(0.25);
        ch.set_muted(false);
        ch.set_balance(0.75);
        ch.set_tracks(0b010);
        ch.set_delay_ms(0);
        ch.set_monitor(ferrous_audio::MonitorMode::Off);
        sync_sources(&mut cache, &c, &env, &nobody);
        assert_eq!(ch.volume(), 0.25, "a sync pass must not revert the fader");
        assert!(!ch.muted(), "a sync pass must not revert mute");
        assert_eq!(ch.balance(), 0.75, "a sync pass must not revert balance");
        assert_eq!(ch.tracks(), 0b010, "a sync pass must not revert tracks");
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::Off);
        assert_eq!(ch.delay_ms(), 0);

        // A collection edit (reload, OBS import, undo, another pane) still reaches the channel
        // because the item block now differs from the last one applied.
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.audio_volume = 0.75;
            item.audio_muted = false;
            item.audio_balance = 0.25;
            item.audio_tracks = 0b001;
            item.audio_monitor = 2;
            item.audio_sync_ms = 250;
        }
        sync_sources(&mut cache, &c, &env, &nobody);
        assert_eq!(ch.volume(), 0.75);
        assert!(!ch.muted());
        assert_eq!(ch.balance(), 0.25);
        assert_eq!(ch.tracks(), 0b001);
        assert_eq!(ch.monitor(), ferrous_audio::MonitorMode::MonitorAndOutput);
        assert_eq!(ch.delay_ms(), 250);
    }

    /// Monitoring keeps a source alive off canvas; clearing it restores the ordinary idle policy.
    #[test]
    fn a_monitored_source_never_goes_idle_but_an_unmonitored_one_still_does() {
        let mut c = SceneCollection::default();
        let id = c.add_item_to(0, "Game audio", media());
        {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.visible = false;
            item.audio_monitor = 1;
        }
        let env = test_env();
        let mut cache = HashMap::new();
        {
            let item = c.scenes[0].items.iter().find(|i| i.id == id).unwrap();
            cache.insert(id, audio_cache(&env, item));
        }
        // Long past the grace: an unmonitored item would be released on this pass.
        cache.get_mut(&id).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        let nobody = HashSet::new();
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(
            cache[&id].audio.is_some(),
            "a monitored source keeps its channel"
        );
        assert!(
            cache[&id].idle_since.is_none(),
            "monitoring resets the idle clock"
        );

        // No monitoring, still unseen: kept through the grace, then released exactly as before.
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .audio_monitor = 0;
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(cache[&id].audio.is_some(), "kept during the grace period");
        cache.get_mut(&id).unwrap().idle_since =
            Some(Instant::now() - IDLE_GRACE - Duration::from_secs(1));
        sync_sources(&mut cache, &c, &env, &nobody);
        assert!(
            cache[&id].audio.is_none(),
            "an unmonitored idle source still sleeps"
        );
    }

    // ---- Ferrous Link receiver quality (published for the shell) ----

    /// A synthetic quality window: every field a value a test can recognise.
    fn synthetic_quality() -> LinkQuality {
        LinkQuality {
            jitter_ms_p95: 1.5,
            jitter_ms_std: 0.75,
            loss_permille: 12,
            late_permille: 34,
            decode_p50_ms: 2.0,
            decode_p95_ms: 5.0,
            decode_p99_ms: 9.0,
            reordered: 3,
            window_ms: 4_950.0,
            samples: 298,
            displayed: 297,
            decodes: 296,
        }
    }

    /// A fixed snapshot, so the engine path can be tested without a real receiver.
    struct FixedQuality {
        quality: LinkQuality,
        state: LinkReceiverState,
    }

    impl FixedQuality {
        fn new(quality: LinkQuality) -> Self {
            Self {
                quality,
                state: LinkReceiverState::default(),
            }
        }
    }

    impl LinkQualitySource for FixedQuality {
        fn quality(&self) -> LinkQuality {
            self.quality
        }

        fn state(&self) -> LinkReceiverState {
            self.state.clone()
        }

        fn reset_quality(&self) {}
    }

    /// A window a test can clear, to prove a reset touches only the measurement.
    struct ResettableQuality(Mutex<LinkQuality>);

    impl LinkQualitySource for ResettableQuality {
        fn quality(&self) -> LinkQuality {
            *self.0.lock()
        }

        fn state(&self) -> LinkReceiverState {
            LinkReceiverState::default()
        }

        fn reset_quality(&self) {
            *self.0.lock() = LinkQuality::default();
        }
    }

    /// A source that only has a receiver's stats (no capture), like a real `LinkSource`.
    struct FakeLink(Arc<ferrous_link::ReceiverStats>);

    impl Source for FakeLink {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn link_receiver_stats(&self) -> Option<Arc<ferrous_link::ReceiverStats>> {
            Some(self.0.clone())
        }
    }

    /// One scene with a Link receiver (id returned) and a colour source.
    fn link_collection() -> (SceneCollection, u64, u64) {
        let mut c = SceneCollection::default();
        c.scenes = vec![ferrous_core::Scene::new("A")];
        let link = c.add_item_to(
            0,
            "Gaming PC",
            SourceConfig::LinkReceiver {
                sender: "10.0.0.2:47778".into(),
                pin: String::new(),
            },
        );
        let colour = c.add_item_to(0, "Red", color());
        (c, link, colour)
    }

    #[test]
    fn receiver_quality_resolves_by_id_and_name_with_the_live_window() {
        let (c, id, _) = link_collection();
        let state = LinkReceiverState {
            connected: true,
            error: None,
            fps: 60.0,
            rtt_ms: 4,
            latency_ms: 31,
            kbps: 14_200,
            frames_dropped: 2,
            frames_late: 1,
            frames_idle_skipped: 3,
            stale_frame_polls: 4,
            decode_errors: 0,
            decode_backlog_drops: 7,
            audio_chunks_dropped: 1,
            audio_samples_cut: 960,
            audio_chunks_received: 1_200,
            audio_chunks_played: 1_198,
            audio_late_chunks: 3,
            audio_underruns: 1,
            audio_silence_ms: 40,
            audio_buffer_ms: 35,
            audio_hold_ms: 0,
            audio_jitter_ms: 2,
            audio_late_play_ms: 1,
            audio_drift_ppm: -12,
            timeline_frames: 3,
            timeline_bytes: 3 * 8_294_400,
            timeline_cap: 5,
            timeline_cap_p95_ms: 29.0,
            socket_send_bytes: 65_536,
            socket_recv_bytes: 65_536,
            state: "live",
            attempts: 2,
            retry_in_ms: 0,
            awaiting_picture: false,
            orderer_stalls: 1,
            orderer_stall_ms: 1_050,
            handoff_ms_p50: 24.5,
            handoff_ms_p95: 30.25,
            handoff_ms_max: 31.0,
            connected_secs: 42,
            connect_ms: 95,
            reconnect_ms: 2_100,
            reconnects: 2,
            unexpected_disconnects: 1,
        };
        let mut receivers: LinkReceivers = HashMap::new();
        receivers.insert(
            id,
            Arc::new(FixedQuality {
                quality: synthetic_quality(),
                state: state.clone(),
            }) as Arc<dyn LinkQualitySource>,
        );

        for query in [id.to_string(), "Gaming PC".into(), "gaming pc".into()] {
            let (item, stats) =
                resolve_link_receiver(&c, &receivers, &query).expect("the receiver by id or name");
            let info = link_receiver_quality_of(item, &*stats);
            assert_eq!(info.id, id);
            assert_eq!(info.name, "Gaming PC");
            assert_eq!(info.sender, "10.0.0.2:47778");
            assert_eq!(info.state, state, "query {query:?}");
            assert_eq!(info.quality, synthetic_quality(), "query {query:?}");
        }
    }

    /// The engine reads the receiver's live state from the real `ReceiverStats`, so "connected",
    /// the error text and the live rates are the link crate's own numbers, not a second estimate.
    #[test]
    fn a_receiver_stats_snapshot_carries_its_live_state() {
        let stats = ferrous_link::ReceiverStats::default();
        stats.connected.store(true, Ordering::Relaxed);
        *stats.error.lock() = Some("pairing confirmation failed".to_string());
        stats.fps.store(59, Ordering::Relaxed);
        stats.kbps.store(8_000, Ordering::Relaxed);
        stats.rtt_ms.store(7, Ordering::Relaxed);
        stats.latency_ms.store(42, Ordering::Relaxed);
        stats.frames_dropped.store(5, Ordering::Relaxed);
        stats.frames_late.store(3, Ordering::Relaxed);
        stats.frames_idle_skipped.store(2, Ordering::Relaxed);
        stats.stale_frame_polls.store(11, Ordering::Relaxed);
        stats.decode_errors.store(1, Ordering::Relaxed);
        stats.decode_backlog_drops.store(6, Ordering::Relaxed);
        stats.audio_chunks_dropped.store(3, Ordering::Relaxed);
        stats.audio_samples_cut.store(2_880, Ordering::Relaxed);
        stats.audio_chunks_received.store(1_500, Ordering::Relaxed);
        stats.audio_chunks_played.store(1_497, Ordering::Relaxed);
        stats.audio_late_chunks.store(4, Ordering::Relaxed);
        stats.audio_underruns.store(2, Ordering::Relaxed);
        stats.audio_silence_ms.store(60, Ordering::Relaxed);
        stats.audio_buffer_ms.store(35, Ordering::Relaxed);
        stats.audio_hold_ms.store(12, Ordering::Relaxed);
        stats.audio_jitter_ms.store(17, Ordering::Relaxed);
        stats.audio_late_play_ms.store(1, Ordering::Relaxed);
        stats.audio_drift_ppm.store(-12, Ordering::Relaxed);
        stats.timeline_frames.store(4, Ordering::Relaxed);
        stats.timeline_bytes.store(4 * 8_294_400, Ordering::Relaxed);
        stats.timeline_cap.store(6, Ordering::Relaxed);
        stats.timeline_cap_p95_us.store(31_500, Ordering::Relaxed);
        stats.socket_send_bytes.store(1_048_576, Ordering::Relaxed);
        stats.socket_recv_bytes.store(524_288, Ordering::Relaxed);
        stats.orderer_stalls.store(2, Ordering::Relaxed);
        stats.orderer_stall_ms.store(1_234, Ordering::Relaxed);
        stats.connect_ms.store(87, Ordering::Relaxed);
        stats.reconnect_ms.store(2_050, Ordering::Relaxed);
        stats.reconnects.store(4, Ordering::Relaxed);
        stats.unexpected_disconnects.store(2, Ordering::Relaxed);

        let source: &dyn LinkQualitySource = &stats;
        let state = source.state();
        assert!(state.connected);
        assert_eq!(
            state.error.as_deref(),
            Some("pairing confirmation failed"),
            "the receiver's own error string is passed through unchanged"
        );
        assert_eq!(state.fps, 59.0);
        assert_eq!(state.kbps, 8_000);
        assert_eq!(state.rtt_ms, 7);
        assert_eq!(state.latency_ms, 42);
        assert_eq!(state.frames_dropped, 5);
        assert_eq!(state.frames_late, 3);
        assert_eq!(state.frames_idle_skipped, 2);
        assert_eq!(state.stale_frame_polls, 11);
        assert_eq!(state.decode_errors, 1);
        assert_eq!(state.decode_backlog_drops, 6);
        assert_eq!(state.audio_chunks_dropped, 3);
        assert_eq!(state.audio_samples_cut, 2_880);
        assert_eq!(state.audio_chunks_received, 1_500);
        assert_eq!(state.audio_chunks_played, 1_497);
        assert_eq!(state.audio_late_chunks, 4);
        assert_eq!(state.audio_underruns, 2);
        assert_eq!(state.audio_silence_ms, 60);
        assert_eq!(state.audio_buffer_ms, 35);
        assert_eq!(state.audio_hold_ms, 12);
        assert_eq!(state.audio_jitter_ms, 17);
        assert_eq!(state.audio_late_play_ms, 1);
        assert_eq!(state.audio_drift_ppm, -12);
        assert_eq!(state.timeline_frames, 4);
        assert_eq!(state.timeline_bytes, 4 * 8_294_400);
        assert_eq!(state.timeline_cap, 6);
        assert_eq!(state.timeline_cap_p95_ms, 31.5);
        assert_eq!(state.socket_send_bytes, 1_048_576);
        assert_eq!(state.socket_recv_bytes, 524_288);
        // C10: the derived session state, not just the raw flag, reaches the shell.
        assert_eq!(state.state, "connecting", "no session yet");
        assert!(!state.awaiting_picture);
        assert_eq!(state.orderer_stalls, 2);
        assert_eq!(state.orderer_stall_ms, 1_234);
        assert_eq!(state.connect_ms, 87);
        assert_eq!(state.reconnect_ms, 2_050);
        assert_eq!(state.reconnects, 4);
        assert_eq!(state.unexpected_disconnects, 2);
        // No displayed picture and no `record_connected` in this synthetic setup: the accessors
        // report "nothing measured" rather than a fabricated number.
        assert_eq!(state.handoff_ms_p50, 0.0);
        assert_eq!(state.handoff_ms_p95, 0.0);
        assert_eq!(state.handoff_ms_max, 0.0);
        assert_eq!(state.connected_secs, 0);
    }

    #[test]
    fn an_unknown_wrong_or_stopped_source_reports_which_it_is() {
        let (c, _, colour) = link_collection();
        let mut receivers: LinkReceivers = HashMap::new();

        match resolve_link_receiver(&c, &receivers, "no such source") {
            Err(LinkQualityError::UnknownSource(query)) => assert_eq!(query, "no such source"),
            _ => panic!("an unknown name must be UnknownSource"),
        }
        assert!(LinkQualityError::UnknownSource("no such source".into())
            .to_string()
            .contains("no source named"));

        match resolve_link_receiver(&c, &receivers, &colour.to_string()) {
            Err(LinkQualityError::NotALinkReceiver(name)) => assert_eq!(name, "Red"),
            _ => panic!("a colour source must be NotALinkReceiver"),
        }
        let message = LinkQualityError::NotALinkReceiver("Red".into()).to_string();
        assert!(message.contains("not a Ferrous Link receiver"), "{message}");

        // A configured link receiver with no published stats is not running.
        match resolve_link_receiver(&c, &receivers, "Gaming PC") {
            Err(LinkQualityError::NotRunning(name)) => assert_eq!(name, "Gaming PC"),
            _ => panic!("a receiver that hasn't started must be NotRunning"),
        }

        // Publishing it makes the same query succeed.
        let id = c.scenes[0]
            .items
            .iter()
            .find(|i| i.name == "Gaming PC")
            .unwrap()
            .id;
        receivers.insert(id, Arc::new(FixedQuality::new(LinkQuality::default())));
        assert!(resolve_link_receiver(&c, &receivers, "Gaming PC").is_ok());
    }

    #[test]
    fn a_running_source_publishes_its_receiver_and_stopping_clears_it() {
        let env = test_env();
        let stats = Arc::new(ferrous_link::ReceiverStats::default());
        let link = FakeLink(stats.clone());

        publish_link_receiver(&env, 7, Some(&link));
        {
            let receivers = env.link_receivers.lock();
            assert!(
                receivers.contains_key(&7),
                "a link source publishes its stats"
            );
            assert_eq!(receivers[&7].quality(), LinkQuality::default());
        }

        // A non-link source (and a link source that stopped) owns no entry.
        publish_link_receiver(&env, 7, None);
        assert!(!env.link_receivers.lock().contains_key(&7));
    }

    #[test]
    fn reset_clears_only_the_quality_window() {
        let (c, id, _) = link_collection();
        let window = Arc::new(ResettableQuality(Mutex::new(synthetic_quality())));
        let mut receivers: LinkReceivers = HashMap::new();
        receivers.insert(id, window.clone() as Arc<dyn LinkQualitySource>);

        let (item, stats) = resolve_link_receiver(&c, &receivers, "Gaming PC").unwrap();
        link_receiver_quality_of(item, &*stats);
        stats.reset_quality();

        let (item, stats) = resolve_link_receiver(&c, &receivers, "Gaming PC")
            .expect("the receiver is still published: only its window was cleared");
        let info = link_receiver_quality_of(item, &*stats);
        assert_eq!(info.quality, LinkQuality::default());
        assert_eq!(info.id, id);
        assert_eq!(info.name, "Gaming PC");
        assert_eq!(info.sender, "10.0.0.2:47778");
        // Only the measurement was cleared: the receiver is still published, same handle.
        assert!(receivers.contains_key(&id));
    }
}

#[cfg(test)]
mod browser_capture_size_tests {
    use super::*;

    fn page(auto_size: bool) -> SourceConfig {
        SourceConfig::Browser {
            url: "https://example.com".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            css: String::new(),
            auto_size,
        }
    }

    fn env_with(vertical_canvas: Option<(u32, u32)>, canvas: (u32, u32)) -> SourceEnv {
        let (events, _rx) = crossbeam_channel::bounded(4);
        SourceEnv {
            fps: 60,
            ffmpeg: PathBuf::from("ffmpeg"),
            mixer: Arc::new(Mixer::default()),
            events,
            retry: Arc::new(Mutex::new(HashSet::new())),
            link_receivers: Arc::new(Mutex::new(HashMap::new())),
            canvas,
            vertical_canvas,
        }
    }

    /// A browser item's auto capture is the largest of its program/vertical placements, never
    /// bigger than the page itself, and only when the source opts in.
    #[test]
    fn auto_browser_capture_follows_the_shown_size_without_upscaling() {
        let mut c = SceneCollection::default();
        let id = c.add_item("page", page(true));
        let set_scale = |c: &mut SceneCollection, sx: f32, sy: f32| {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.transform.scale_x = sx;
            item.transform.scale_y = sy;
        };
        let off = env_with(None, (1920, 1080));
        let capture =
            |c: &SceneCollection, env: &SourceEnv| auto_capture_sizes(c, env).get(&id).copied();

        // A third of its size on the canvas: two samples per shown pixel.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        assert_eq!(capture(&c, &off), Some((1280, 720)));

        // Larger than the page: no upscale.
        set_scale(&mut c, 2.0, 2.0);
        assert_eq!(capture(&c, &off), Some((1920, 1080)));

        // A big vertical placement wins, so one capture serves both canvases.
        set_scale(&mut c, 1.0 / 3.0, 1.0 / 3.0);
        c.scenes[0]
            .vertical
            .push(ferrous_core::scene::VerticalPlacement {
                item_id: id,
                visible: true,
                transform: ferrous_core::Transform {
                    scale_x: 0.5,
                    scale_y: 0.5,
                    ..Default::default()
                },
            });
        let vertical = env_with(Some((720, 1280)), (1920, 1080));
        assert_eq!(capture(&c, &vertical), Some((1920, 1080)));

        // Opting out keeps the old full-size capture.
        c.scenes[0]
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .unwrap()
            .source = page(false);
        assert_eq!(capture(&c, &vertical), None);
    }

    /// A Source Clone shares its original's capture: a big clone must size the capture, or it
    /// would upscale a picture sized for a small original.
    #[test]
    fn a_clone_sizes_the_shared_browser_capture() {
        let mut c = SceneCollection::default();
        let page_id = c.add_item("page", page(true));
        let set_scale = |c: &mut SceneCollection, id: u64, sx: f32, sy: f32| {
            let item = c.scenes[0].items.iter_mut().find(|i| i.id == id).unwrap();
            item.transform.scale_x = sx;
            item.transform.scale_y = sy;
        };
        set_scale(&mut c, page_id, 0.25, 0.25);
        let env = env_with(None, (1920, 1080));
        // Only the small original: a capture for it.
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page_id), Some(&(960, 540)));

        // A clone shown at full size needs a full-size capture.
        let clone = c.add_item("clone", SourceConfig::Clone { source: page_id });
        set_scale(&mut c, clone, 1.0, 1.0);
        let sizes = auto_capture_sizes(&c, &env);
        assert_eq!(sizes.get(&page_id), Some(&(1920, 1080)));
    }

    /// A smaller auto-sized frame is mapped back to the page's own pixels, so it lands where the
    /// full-size capture did (scale and crop included).
    #[test]
    fn auto_browser_frames_map_back_to_the_page_size() {
        let mut c = SceneCollection::default();
        let id = c.add_item("page", page(true));
        let mut item = c.scenes[0]
            .items
            .iter()
            .find(|i| i.id == id)
            .expect("added")
            .clone();
        item.transform.scale_x = 1.0 / 3.0;
        item.transform.scale_y = 1.0 / 3.0;
        item.transform.crop = [30, 0, 0, 0];
        let frame = VideoFrame::new(640, 360, vec![0; 640 * 360 * 4]);
        let t = transform_for_frame(&item, &frame, Some(&c), item.transform);
        let (w, h) = t.output_size(frame.width, frame.height);
        let (want_w, want_h) = item.transform.output_size(1920, 1080);
        assert!((w - want_w).abs() < 1.0, "{w} vs {want_w}");
        assert!((h - want_h).abs() < 1.0, "{h} vs {want_h}");
        assert_eq!(t.crop, [10, 0, 0, 0], "crop moves into capture pixels");

        // A non-auto browser (or a frame already at the page size) is left alone.
        item.source = page(false);
        assert_eq!(
            transform_for_frame(&item, &frame, Some(&c), item.transform),
            item.transform
        );
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn timings_run_for_the_docks_or_when_the_environment_asked() {
        assert!(
            !timings_wanted(false, false),
            "a running app with no dock must not collect timings"
        );
        assert!(
            timings_wanted(true, false),
            "the Stats/Performance docks read gpu_ms"
        );
        assert!(
            timings_wanted(false, true),
            "FERROUS_GPU_STATS/FERROUS_PERF_LOG force them on"
        );
        assert!(timings_wanted(true, true));
    }

    /// The environment's request is authoritative: the shell reports a dock closing as
    /// `set_gpu_timestamps(false)`, which must not take the numbers away from a run that asked for
    /// them at startup (the bench, `FERROUS_PERF_LOG`, `FERROUS_GPU_STATS`).
    #[test]
    fn a_dock_closing_cannot_turn_off_timings_the_environment_asked_for() {
        // `is_gpu_timestamps` and the render loop both resolve through this: dock asked (or not)
        // and the startup flag, in either order.
        assert!(timings_wanted(false, true), "forced survives a closed dock");
        assert!(!timings_wanted(false, false));
        assert!(timings_wanted(true, false));
    }
}

#[cfg(test)]
mod perf_log_tests {
    use super::*;

    #[test]
    fn perf_log_summarises_without_panicking() {
        let mut p = PerfLog::new();
        p.since = Instant::now() - Duration::from_secs(6);
        p.gpu_passes([Some(1.5), None, Some(1.6), Some(0.25), None, Some(0.1)]);
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert!(
            p.work.is_empty(),
            "a summary was written and the window reset"
        );
        assert_eq!(p.gpu[0].1, 0, "the window reset, timings included");
        p.frame(16.7, 4.0, [1.0; 6], 0.5, 3);
        assert_eq!(p.work.len(), 1);
    }

    /// D8: `gpu busy` is the app's own measured cost per second, from timestamp deltas only. The
    /// named buckets account for the timed passes; `other` is the rest of the submission (copies,
    /// restore passes), measured by the encoder pair, not estimated. `ts pairs` makes a dropped
    /// read visible.
    #[test]
    fn gpu_busy_is_the_measured_cost_per_second() {
        let mut p = PerfLog::new();
        // Ten frames of one second: 2 ms main canvas, 1 ms vertical, 4 ms for each whole
        // submission, 0.5 ms of NV12 conversion, and 2 ms of UI pass.
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), Some(1.0), Some(4.0), Some(0.5), None, None]);
            p.ui(2000, 1);
        }
        let line = p.gpu_busy_line(1.0);
        assert!(line.contains("gpu busy 60.00 ms/s"), "{line}");
        assert!(line.contains("ui 20.00"), "{line}");
        assert!(line.contains("compose 30.00"), "{line}");
        assert!(line.contains("encode 5.00"), "{line}");
        // 40 ms of submission - 30 compose - 5 convert = 5 ms of untimed submission work.
        assert!(line.contains("other 5.00"), "{line}");
        assert!(line.contains("ts pairs 50 (ui 10)"), "{line}");
    }

    /// The segment spans name the work `other` used to swallow, and are subtracted from it: what is
    /// left is the part no mark covers.
    #[test]
    fn gpu_segments_split_other_into_named_spans() {
        let mut p = PerfLog::new();
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), Some(1.0), Some(4.0), Some(0.5), None, None]);
            // copy+restore, read-back, NV12, preview, feed: 0.05 ms each, 0.25 ms per submission.
            p.gpu_segments([Some(0.05); SEGMENTS]);
            p.ui(2000, 1);
        }
        let line = p.gpu_busy_line(1.0);
        for (name, want) in [
            ("copy", "0.50"),
            ("readback", "0.50"),
            ("nv12", "0.50"),
            ("preview", "0.50"),
            ("feed", "0.50"),
        ] {
            assert!(
                line.contains(&format!("{name} {want}")),
                "{name} missing from: {line}"
            );
        }
        // 40 ms/s of submission - 30 compose - 5 convert = 5 ms unnamed; the spans take 2.5 of it.
        assert!(line.contains("other 2.50"), "{line}");
    }

    /// Without the encoder feature there is no submission total: busy is the sum of the timed
    /// passes, and `other` is 0 rather than a fabricated number.
    #[test]
    fn gpu_busy_falls_back_to_the_timed_passes() {
        let mut p = PerfLog::new();
        for _ in 0..10 {
            p.gpu_passes([Some(2.0), None, None, Some(0.5), None, None]);
        }
        let line = p.gpu_busy_line(1.0);
        assert!(line.contains("gpu busy 25.00 ms/s"), "{line}");
        assert!(line.contains("other 0.00"), "{line}");
    }

    /// E10's counter: the line says which consumers an NV12 surface was made for, so two
    /// conversions of one picture read as `encode 1.00, output 1.00`.
    #[test]
    fn the_nv12_consumer_line_names_each_consumer() {
        let mut p = PerfLog::new();
        // Two frames: the encoder alone, then the encoder and an output at once (the duplicate).
        p.nv12_consumers(true, false, false);
        p.nv12_consumers(true, true, false);
        let line = p.nv12_consumers_line(2.0);
        assert!(line.contains("encode 1.00"), "{line}");
        assert!(line.contains("output 0.50"), "{line}");
        assert!(line.contains("preview 0.00"), "{line}");
        // A frame with no consumers does not move any of them.
        p.nv12_consumers(false, false, false);
        assert!(p.nv12_consumers_line(3.0).contains("encode 0.67"));
    }
}

#[cfg(test)]
mod compose_size_tests {
    use super::*;

    #[test]
    fn a_base_consumer_keeps_the_base_canvas() {
        let base = (3840, 2160);
        assert_eq!(compose_size(base, true, Some(1280), &[(1920, 1080)]), base);
    }

    #[test]
    fn the_largest_output_wins_over_the_preview() {
        let base = (3840, 2160);
        assert_eq!(
            compose_size(base, false, Some(1280), &[(1920, 1080)]),
            (1920, 1080)
        );
        // A preview wider than the encoder output still sets the floor.
        assert_eq!(
            compose_size(base, false, Some(2560), &[(1280, 720)]),
            (2560, 1440)
        );
    }

    #[test]
    fn preview_only_composes_at_the_preview_width() {
        assert_eq!(
            compose_size((1920, 1080), false, Some(1280), &[]),
            (1280, 720)
        );
    }

    #[test]
    fn an_odd_or_cross_aspect_output_falls_back_to_base() {
        let base = (1920, 1080);
        assert_eq!(compose_size(base, false, None, &[(1024, 768)]), base);
        assert_eq!(compose_size(base, false, None, &[(1920, 1080)]), base);
        // Never above base.
        assert_eq!(compose_size(base, false, None, &[(3840, 2160)]), base);
    }

    #[test]
    fn a_small_odd_output_rounds_to_even() {
        assert_eq!(
            compose_size((1920, 1080), false, None, &[(1367, 769)]),
            (1366, 768)
        );
    }
}

#[cfg(test)]
mod preview_compose_width_tests {
    use super::*;

    /// The 480-pane case the cost document measured: 2x the pane, which measured 0.03 + 0.01
    /// against 0.062-0.070 for composing at the pane itself.
    #[test]
    fn a_pane_under_half_the_canvas_composes_at_twice_its_width() {
        assert_eq!(preview_compose_width(480, 1920), 960);
        assert_eq!(
            preview_compose_width(240, 1920),
            640,
            "2x 240 is below the floor"
        );
        assert_eq!(preview_compose_width(640, 2160), 1280);
    }

    /// 2x the pane would be above the canvas: keep the pane's own width. There the source is
    /// minified 2x or less, which is the same cheap regime; the canvas would only add pixels.
    #[test]
    fn a_pane_over_half_the_canvas_keeps_its_own_width() {
        assert_eq!(preview_compose_width(1280, 1920), 1280);
        assert_eq!(preview_compose_width(1920, 1920), 1920);
        // Exactly half: 2x is the canvas, which is not an upscale but is also not cheaper than a
        // 1:1 pass over a half-size canvas, so the canvas is not grown for it.
        assert_eq!(preview_compose_width(960, 1920), 960);
    }

    /// Never above the canvas (no upscale) and never below the floor, including a canvas smaller
    /// than the floor itself.
    #[test]
    fn the_canvas_is_the_ceiling_and_the_floor_is_what_fits_it() {
        assert_eq!(preview_compose_width(1024, 1280), 1024);
        assert_eq!(preview_compose_width(3840, 1920), 1920);
        assert_eq!(
            preview_compose_width(320, 480),
            480,
            "the floor clamps to the canvas"
        );
        assert_eq!(preview_compose_width(16, 16), 16);
        assert_eq!(
            preview_compose_width(480, 0),
            16,
            "a degenerate base is not a panic"
        );
    }

    /// The compose it feeds is the 2x size with the canvas' aspect, never above the base.
    #[test]
    fn the_policy_and_the_compose_size_agree() {
        let base = (1920, 1080);
        let w = preview_compose_width(480, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (960, 540));
        let w = preview_compose_width(1280, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (1280, 720));
        let w = preview_compose_width(240, base.0);
        assert_eq!(compose_size(base, false, Some(w), &[]), (640, 360));
    }
}

#[cfg(test)]
mod nv12_plan_tests {
    use super::*;

    /// P1-1: one NV12 pass serves one size. A scaled output is fused when it is the only size the
    /// encoders need; a base-size consumer keeps the canvas pass and the scaled one keeps BGRA.
    #[test]
    fn a_lone_scaled_output_is_fused() {
        let base = (3840, 2160);
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080)], true),
            Nv12Plan::Scaled((1920, 1080))
        );
        // Whatever the size, as long as it is the only one.
        assert_eq!(
            plan_nv12((1920, 1080), false, &[(1600, 900)], true),
            Nv12Plan::Scaled((1600, 900))
        );
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080), (1920, 1080)], true),
            Nv12Plan::Scaled((1920, 1080)),
            "record and stream at the same size share the one pass"
        );
    }

    #[test]
    fn a_canvas_consumer_keeps_the_old_canvas_pass() {
        let base = (3840, 2160);
        // An output at the canvas size needs the canvas's NV12 anyway.
        assert_eq!(
            plan_nv12(base, false, &[(3840, 2160), (1920, 1080)], true),
            Nv12Plan::Canvas
        );
        // A hardware Program Link reads the canvas's NV12.
        assert_eq!(
            plan_nv12(base, true, &[(1920, 1080)], true),
            Nv12Plan::Canvas
        );
        assert_eq!(plan_nv12(base, true, &[], true), Nv12Plan::Canvas);
        assert_eq!(
            plan_nv12(base, false, &[(base.0, base.1)], true),
            Nv12Plan::Canvas
        );
    }

    #[test]
    fn disagreeing_outputs_fall_back_to_bgra_without_a_pass() {
        let base = (3840, 2160);
        // One pass cannot write 1080p and 720p; reading BGRA back *and* converting would be
        // double work, so neither is fused (both keep the old path).
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080), (1280, 720)], true),
            Nv12Plan::Off
        );
        assert_eq!(plan_nv12(base, false, &[], true), Nv12Plan::Off);
    }

    /// `FERROUS_NV12_FUSE=0` is exactly the pre-P1-1 gate: only a canvas-size output takes NV12.
    #[test]
    fn the_ab_switch_restores_the_old_gate() {
        let base = (3840, 2160);
        assert_eq!(
            plan_nv12(base, false, &[(1920, 1080)], false),
            Nv12Plan::Off
        );
        assert_eq!(
            plan_nv12(base, false, &[(base.0, base.1)], false),
            Nv12Plan::Canvas
        );
        assert_eq!(
            plan_nv12(base, true, &[(1920, 1080)], false),
            Nv12Plan::Canvas
        );
    }

    /// A2: the vertical target is planned with the program's rule at the vertical canvas (no Link
    /// ever needs its NV12 by fiat), and the size the pass writes is the one the BGRA decision has
    /// to use as well, so the served output and the pass always agree.
    #[test]
    fn the_vertical_target_uses_the_program_rule() {
        let canvas = (1080, 1920);
        // The common case: a vertical record/stream at the vertical canvas size.
        let plan = plan_nv12(canvas, false, &[(1080, 1920)], true);
        assert_eq!(plan, Nv12Plan::Canvas);
        assert_eq!(nv12_served(plan, canvas), canvas);
        // A proportional destination size is fused, so the pass writes that size.
        let plan = plan_nv12(canvas, false, &[(540, 960)], true);
        assert_eq!(plan, Nv12Plan::Scaled((540, 960)));
        assert_eq!(nv12_served(plan, canvas), (540, 960));
        // `FERROUS_NV12_FUSE=0` is the pre-P1-1 gate here too: a canvas-size output keeps the pass
        // (that is the old behaviour), a scaled one does not. The engine also turns the pass off for
        // a transition, which blends both pictures on the CPU.
        assert_eq!(
            plan_nv12(canvas, false, &[(540, 960)], false),
            Nv12Plan::Off
        );
        assert_eq!(
            plan_nv12(canvas, false, &[(1080, 1920)], false),
            Nv12Plan::Canvas
        );
        assert_eq!(
            nv12_served(plan_nv12(canvas, false, &[], true), canvas),
            canvas
        );
    }

    /// The filter the engine passes today: `Auto`, the exact old tap, so an untouched setting
    /// cannot move a pixel (bicubic's SSIM/VMAF trade-off is documented on
    /// `Renderer::set_nv12_filter`).
    #[test]
    fn the_default_output_filter_keeps_the_old_tap() {
        assert_eq!(
            output_scale_filter(&ferrous_core::VideoSettings::default()),
            ferrous_core::ScaleFilter::Auto
        );
    }
}

#[cfg(test)]
mod zero_copy_tests {
    use super::*;

    fn tiktok(w: u32, h: u32) -> OutputConfig {
        OutputConfig {
            ffmpeg: PathBuf::from("ffmpeg"),
            target: Target::Stream {
                url: "rtmp://example.invalid/live/key".into(),
            },
            video: ferrous_core::VideoSettings {
                base_width: w,
                base_height: h,
                output_width: w,
                output_height: h,
                fps: 60,
                zero_copy_encoding: true,
                ..Default::default()
            },
            encoder: ferrous_core::EncoderSettings {
                encoder: "hevc_nvenc".into(),
                rate_control: ferrous_core::RateControl::Cbr,
                bitrate_kbps: 10000,
                quality: 23,
                preset: "p7".into(),
                keyframe_interval_secs: 2,
                b_frames: 3,
                custom_args: String::new(),
                effort: ferrous_core::EncoderEffort::Auto,
            },
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: 128,
            audio_tracks: vec![0],
        }
    }

    /// M2 stage 3: how many copies of the last picture cover a rebuild's gap.
    #[test]
    fn the_gap_is_covered_with_the_last_picture_up_to_five_seconds() {
        let ms = Duration::from_millis;
        // A rebuild that fits inside one frame period has no gap to fill.
        assert_eq!(frames_to_repeat(ms(10), 60), 0);
        assert_eq!(frames_to_repeat(ms(33), 30), 0);
        // 500 ms at 30 fps is 15 periods since the last picture; the next real frame is the 15th, so 14
        // copies are missing.
        assert_eq!(frames_to_repeat(ms(500), 30), 14);
        assert_eq!(frames_to_repeat(ms(1000), 60), 59);
        // Capped at five seconds of picture, however long the rebuild took.
        assert_eq!(frames_to_repeat(Duration::from_secs(5), 30), 149);
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 30), 150);
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 60), 300);
        // A zero rate does not divide by zero.
        assert_eq!(frames_to_repeat(Duration::from_secs(60), 0), 5);
    }

    /// M2 stage 3: only a failure the rebuild recorded is "caused by the rebuild" (restarts at once and does
    /// not use up the output's attempts); a crash or a disk error keeps M3's backoff and budget.
    #[test]
    fn only_the_rebuilds_own_failure_text_skips_the_backoff() {
        assert!(rebuild_caused(&format!(
            "{REBUILD_FAILURE}: device lost, the encoder session went with it"
        )));
        assert!(rebuild_caused(&format!(
            "{REBUILD_FAILURE} while this output was starting"
        )));
        assert!(!rebuild_caused("FFmpeg exited with exit code: 1"));
        assert!(!rebuild_caused("FFmpeg stopped accepting video"));
        assert!(!rebuild_caused(
            "no space left on device (GPU device rebuilt earlier)"
        ));
        // What the rebuild records classifies as a device failure whatever FFmpeg last printed, and M3
        // calls it recoverable.
        let message = format!("{REBUILD_FAILURE}: device lost, the encoder session went with it");
        assert_eq!(
            ferrous_output::classify_failure(&message),
            ferrous_output::FailureClass::Device
        );
        assert!(ferrous_output::is_recoverable(
            &ferrous_output::OutputFailure {
                class: ferrous_output::FailureClass::Device,
                message,
            }
        ));
    }

    /// A vertical destination (TikTok) takes the in-process encoder at the vertical canvas's size, with the
    /// preset, bitrate and B-frames it was given.
    #[test]
    fn a_vertical_stream_gets_a_gpu_encoder_at_the_vertical_size() {
        let (config, format) = zero_copy_config(&tiktok(1080, 1920)).expect("zero copy applies");
        assert_eq!(format, "hevc");
        assert_eq!(config.input, (1080, 1920));
        assert_eq!(
            (
                config.fps,
                config.preset,
                config.bframes,
                config.keyframe_interval_frames
            ),
            (60, 7, 3, 120)
        );
        assert!(matches!(
            config.rate,
            ferrous_render::ferrous_nvenc::Rate::Cbr(10000)
        ));
        assert!(!config.lookahead, "a live stream doesn't look ahead");
    }

    /// P0-6 for the in-process encoder: the group's BGRA slots and the canvas→slot copy are made at
    /// `Config::input` when the encoder attaches, so `input` is the **encoded size**, not the base
    /// canvas. A 1080p stream on a 4K base therefore composes (and copies) at 1080p — measured as
    /// 118 MB of VRAM and 24 MB/frame of copies before this.
    #[test]
    fn a_stream_on_a_4k_canvas_encodes_at_its_output_size() {
        let mut cfg = tiktok(1920, 1080);
        cfg.video.base_width = 3840;
        cfg.video.base_height = 2160;
        let (config, _) = zero_copy_config(&cfg).expect("zero copy applies");
        assert_eq!(
            (config.input, config.output),
            ((1920, 1080), (1920, 1080)),
            "the encoder's slot and the canvas→slot copy are its output size, not the 4K base"
        );
    }

    /// P0-1/P0-2 can only share when both outputs have the same encoding identity. The target
    /// profiles deliberately differ today (a recording gets multipass and B-frame references, a live
    /// stream does not), so a recording does not join a running stream even when the user's encoder
    /// settings are identical. That is D5-correct; making them share is a product decision (align
    /// the profiles, or expose the knobs) and is reported as the remaining P0-1/P0-2 gap.
    #[test]
    fn recording_and_stream_profiles_hash_differently_so_they_do_not_share() {
        use ferrous_render::ferrous_nvenc::share::ConfigHash;

        let stream = tiktok(1920, 1080);
        let mut file = stream.clone();
        file.target = Target::File {
            path: PathBuf::from("probe.mkv"),
            format: ferrous_core::RecordingFormat::Mkv,
        };
        let (s, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        let (f, _) = zero_copy_config(&file).expect("the recording takes the GPU path");
        assert_eq!((s.multipass, s.b_ref), (false, false));
        assert_eq!((f.multipass, f.b_ref), (true, true));
        assert_ne!(
            ConfigHash::of(&s),
            ConfigHash::of(&f),
            "different target profiles must not share a session (D5)"
        );
    }

    /// The effort setting is the user's override of the target profile's latency knobs: `Auto`
    /// keeps the profile, `Quality` forces look-ahead/multipass/B-frame references on, and
    /// `Balanced` forces the measured low-GPU profile on. The difference also separates the
    /// session hashes, so a quality and a balanced output never share one encoder session.
    #[test]
    fn encoder_effort_overrides_the_target_profile_knobs() {
        use ferrous_render::ferrous_nvenc::share::ConfigHash;

        let mut file = tiktok(1920, 1080);
        file.target = Target::File {
            path: PathBuf::from("effort.mkv"),
            format: ferrous_core::RecordingFormat::Mkv,
        };
        file.encoder.effort = ferrous_core::EncoderEffort::Auto;
        let (auto, _) = zero_copy_config(&file).expect("the recording takes the GPU path");
        assert!(
            auto.lookahead && auto.multipass && auto.b_ref,
            "auto on a recording keeps the quality-first profile"
        );

        let mut balanced = file.clone();
        balanced.encoder.effort = ferrous_core::EncoderEffort::Balanced;
        let (low, _) = zero_copy_config(&balanced).expect("the recording takes the GPU path");
        assert!(!low.lookahead && !low.multipass && !low.b_ref);
        assert_eq!(low.bframes, 0, "balanced also removes B-frames");
        assert_ne!(
            ConfigHash::of(&auto),
            ConfigHash::of(&low),
            "a different effort must not share a session"
        );

        let mut stream = tiktok(1920, 1080);
        stream.encoder.effort = ferrous_core::EncoderEffort::Quality;
        let (quality, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        assert!(quality.lookahead && quality.multipass && quality.b_ref);
    }

    /// The target profile is applied at the one place the encoder config is constructed (P2-1):
    /// replay moves to the live-ish profile with its GOP capped at the segment, and every target
    /// reports the identity its settings actually implement.
    #[test]
    fn the_engine_applies_the_target_profile_to_the_encoder_config() {
        use ferrous_render::ferrous_nvenc::TargetProfile;

        let stream = tiktok(1920, 1080);
        let (s, _) = zero_copy_config(&stream).expect("the stream takes the GPU path");
        assert_eq!(s.profile_label(), TargetProfile::Live.name());

        // A replay buffer in the same session as the stream, but with a long caller GOP: the profile
        // must cut it to the 2 s segment and use the live latency knobs and pool.
        let mut replay = stream.clone();
        replay.encoder.keyframe_interval_secs = 10;
        replay.target = Target::Replay {
            dir: PathBuf::from("."),
            segment_secs: 2,
            count: 6,
        };
        let (r, _) = zero_copy_config(&replay).expect("the replay takes the GPU path");
        assert_eq!(r.profile_label(), TargetProfile::Live.name());
        assert!(!r.lookahead && !r.multipass && !r.b_ref);
        assert_eq!(r.keyframe_interval_frames, r.fps * 2);
        assert_eq!(
            r.input_pool_size(),
            s.input_pool_size(),
            "replay uses the live profile's pool, not a recording's"
        );
    }

    #[test]
    fn custom_ffmpeg_options_keep_an_output_on_ffmpeg() {
        let mut cfg = tiktok(1080, 1920);
        cfg.encoder.custom_args = "-x 1".into();
        assert!(zero_copy_config(&cfg).is_none());
        cfg.encoder.custom_args.clear();
        cfg.video.zero_copy_encoding = false;
        assert!(zero_copy_config(&cfg).is_none());
    }
}

#[cfg(test)]
mod encoder_lease_tests {
    use super::*;
    use ferrous_render::ferrous_nvenc::share::{
        AttachOptions, ConfigHash, ConsumerHub, OverflowPolicy,
    };
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    fn config() -> ferrous_render::ferrous_nvenc::Config {
        ferrous_render::ferrous_nvenc::Config {
            codec: ferrous_render::ferrous_nvenc::Codec::H264,
            input: (64, 48),
            output: (64, 48),
            fps: 30,
            rate: ferrous_render::ferrous_nvenc::Rate::Cbr(1000),
            preset: 5,
            keyframe_interval_frames: 30,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
    }

    /// An output's drain thread delivers its queue to the muxer sink, and dropping the lease ends it
    /// without waiting for one more packet: the drain flushes the session, takes what it holds, and
    /// only then detaches (E3), so the last pictures are not refused.
    #[test]
    fn a_lease_detaches_without_waiting_for_a_packet() {
        let config = config();
        let hub = Arc::new(ConsumerHub::new(config.clone(), None));
        let consumer = hub
            .attach(
                &config,
                AttachOptions::new().with_overflow(OverflowPolicy::DropOldest),
            )
            .expect("consumer");
        let attachment = ferrous_render::EncoderAttachment {
            key: ferrous_render::EncoderGroupKey::bgra(64, 48),
            config_hash: ConfigHash::of(&config).raw(),
            stats: Arc::new(ferrous_render::ferrous_nvenc::Stats::default()),
            consumer,
            session_consumers: 1,
            shared: false,
            slot_shared: false,
        };
        let packets = Arc::new(AtomicU64::new(0));
        let seen = packets.clone();
        let sink: DrainSink = Box::new(move |_p| {
            seen.fetch_add(1, Ordering::Relaxed);
            true
        });
        let (stop, done) =
            spawn_packet_drain(attachment, sink, "test".into(), DropWatch::default());
        assert_eq!(hub.consumer_count(), 1);

        let packet = ferrous_render::ferrous_nvenc::Packet {
            data: &[1, 2, 3],
            pts: 0,
            dts: 0,
            keyframe: true,
        };
        assert!(hub.publish(packet));
        let deadline = Instant::now() + Duration::from_secs(2);
        while packets.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            packets.load(Ordering::Relaxed),
            1,
            "the sink got the packet"
        );

        // No further packet is published: the lease alone has to end the consumer.
        drop(EncoderLease {
            kind: EncoderKind::Record,
            stop,
            done: done.clone(),
        });
        while hub.consumer_count() > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        // `done` is the contract the quit path waits on (E8): it is stored last, after the drain
        // flushed and detached, so it must be the thing waited for here. `consumer_count` hits 0
        // inside the detach, a hair before that store.
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(hub.consumer_count(), 0, "the lease detached the consumer");
        assert!(hub.is_closed(), "the last detach closed the session");
        // The flush ran to the end before the detach: a stop path waiting on this flag (E3) is
        // released only after the tail has been delivered.
        assert!(
            done.load(Ordering::Relaxed),
            "the drain reported the flush complete"
        );
    }

    /// E4: the consumer's dropped-packet count is what says a file has holes. The drain must publish
    /// it into the output's stats — live per packet and once the stop protocol ends — so a stop
    /// report built afterwards carries the exact count. A muxer that stalls (the sink blocks on its
    /// first packet) makes the bounded queue refuse the rest; with capacity 2 and nine more packets
    /// published, exactly seven are dropped.
    #[test]
    fn the_drain_publishes_the_consumers_dropped_packets_into_the_stats() {
        let config = config();
        let hub = Arc::new(ConsumerHub::new(config.clone(), None));
        let consumer = hub
            .attach(
                &config,
                AttachOptions::new()
                    .with_queue_capacity(2)
                    .with_overflow(OverflowPolicy::DropNewest),
            )
            .expect("consumer");
        let attachment = ferrous_render::EncoderAttachment {
            key: ferrous_render::EncoderGroupKey::bgra(64, 48),
            config_hash: ConfigHash::of(&config).raw(),
            stats: Arc::new(ferrous_render::ferrous_nvenc::Stats::default()),
            consumer,
            session_consumers: 1,
            shared: false,
            slot_shared: false,
        };
        let stats = Arc::new(ferrous_output::OutputStats::default());
        let watch = DropWatch::default();
        watch.attach(&stats);

        // The sink takes one packet and then blocks, the way a slow disk would. The queue is what
        // has to refuse the packets that arrive meanwhile.
        let (gate_tx, gate_rx) = crossbeam_channel::bounded::<()>(1);
        let (entered_tx, entered_rx) = crossbeam_channel::bounded::<()>(1);
        let mut first = true;
        let sink: DrainSink = Box::new(move |_p| {
            if first {
                first = false;
                let _ = entered_tx.send(());
                let _ = gate_rx.recv();
            }
            true
        });
        let (stop, done) = spawn_packet_drain(attachment, sink, "test".into(), watch.clone());
        let packet = |pts: u64| ferrous_render::ferrous_nvenc::Packet {
            data: &[1, 2, 3],
            pts,
            dts: pts as i64,
            keyframe: pts == 0,
        };
        assert!(hub.publish(packet(0)));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the drain took the first packet and blocked in the sink");
        for pts in 1..=9 {
            assert!(hub.publish(packet(pts)), "the queue must refuse, not close");
        }
        let expected = 7; // capacity 2 holds two; the other seven are the drop
        let _ = gate_tx.send(());
        drop(EncoderLease {
            kind: EncoderKind::Record,
            stop,
            done: done.clone(),
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !done.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(done.load(Ordering::Relaxed), "the drain ended");
        assert_eq!(
            stats.packets_dropped.load(Ordering::Relaxed),
            expected,
            "the drain must publish the consumer's count into the output's stats"
        );
        assert_eq!(
            stats.failure(),
            None,
            "a slow muxer that drops packets is not a failure of its own"
        );
    }
}

#[cfg(test)]
mod stop_notice_tests {
    use super::*;

    fn report(gap_note: Option<&str>) -> StopReport {
        StopReport {
            status: StopStatus::Stopped,
            bytes_written: 4096,
            bytes_piped: 8192,
            frames_written: 120,
            elapsed: Duration::from_secs(2),
            drift_ms: Some(0.0),
            audio_chunks_dropped: 0,
            packets_dropped: gap_note.map_or(0, |_| 4),
            gap_note: gap_note.map(str::to_string),
            error: None,
        }
    }

    /// E4 in the shell's notification channel: a stop that left a gapped file says "saved with
    /// gaps" and names the count instead of a clean "saved". The wording still says saved, never
    /// failed, and promises the file is kept.
    #[test]
    fn a_saved_output_with_gaps_says_so_instead_of_a_clean_saved() {
        match saved_event("Recording saved: C:\\a.mkv".into(), &report(None)) {
            EngineEvent::Info(text) => assert_eq!(text, "Recording saved: C:\\a.mkv"),
            other => panic!("a clean stop is Info, got {other:?}"),
        }
        let gapped = report(Some(
            "the disk could not keep up: 4 encoded packets were lost, so the file is valid but has a gap",
        ));
        match saved_event("Recording saved: C:\\a.mkv".into(), &gapped) {
            EngineEvent::Error(text) => {
                assert!(
                    text.starts_with("Recording saved with gaps: C:\\a.mkv"),
                    "{text}"
                );
                assert!(text.contains("4 encoded packets were lost"), "{text}");
                assert!(text.contains("Nothing was truncated or deleted"), "{text}");
                assert!(
                    !text.contains("failed"),
                    "a gapped file did not fail: {text}"
                );
            }
            other => panic!("a gapped stop is surfaced as an error, got {other:?}"),
        }
        // A stream has no location: the sentence still reads.
        match saved_event("Stream ended".into(), &gapped) {
            EngineEvent::Error(text) => {
                assert!(text.starts_with("Stream ended with gaps — "), "{text}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod joined_report_tests {
    use super::*;
    use std::process::Command;

    fn have_ffmpeg() -> bool {
        // Probed once per process. Every test in an e2e binary calls this, so a full-parallel run
        // spawned ~74 `ffmpeg -version` processes at the same moment - a load spike exactly when the
        // first tests start, and a false red waiting to happen (`HUNT-TESTS` 2, environment flakes).
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(have_ffmpeg_uncached)
    }

    fn have_ffmpeg_uncached() -> bool {
        let available = Command::new("ffmpeg").arg("-version").output().is_ok()
            && Command::new("ffprobe").arg("-version").output().is_ok();
        if available {
            // The app prewarms the `-thread_queue_size` probe at engine start; a test process does
            // not, and on a build that refuses the option in front of an input (the pinned CI
            // FFmpeg) the first output start fails at input open.
            ferrous_output::prewarm_ffmpeg(Path::new("ffmpeg"));
        }
        available
    }

    /// One Matroska segment with video and audio, the way `stop_recording` leaves one.
    fn segment(path: &Path, seconds: f32) {
        let ok = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=30",
                "-f",
                "lavfi",
                "-i",
                "sine",
                "-t",
                &seconds.to_string(),
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-c:a",
                "aac",
            ])
            .arg(path)
            .status()
            .unwrap()
            .success();
        assert!(ok, "could not create {}", path.display());
    }

    fn video_packets(path: &Path) -> u64 {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_packets",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=nb_read_packets",
                "-of",
                "default=nw=1",
            ])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("nb_read_packets="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    fn last_segment_report(frames: u64, bytes: u64) -> StopReport {
        StopReport {
            status: StopStatus::Stopped,
            bytes_written: bytes,
            bytes_piped: bytes * 2,
            frames_written: frames,
            elapsed: Duration::from_secs(2),
            drift_ms: Some(1.5),
            audio_chunks_dropped: 2,
            // E4: a gap on the last segment must survive the E12 rewrite.
            packets_dropped: 5,
            gap_note: Some("the disk could not keep up: 5 encoded packets were lost".into()),
            error: None,
        }
    }

    fn joined() -> ferrous_output::JoinOutcome {
        ferrous_output::JoinOutcome {
            output: PathBuf::from("recording (joined).mkv"),
            segments: vec![PathBuf::from("a.mkv"), PathBuf::from("b.mkv")],
            duration_secs: 72.5,
            frames: 4_350,
            bytes: 90_000_000,
        }
    }

    /// E12: the report describes the joined file's totals, while every other field keeps its
    /// meaning — the stop's status/error and E4's gap fields are not part of the file totals.
    #[test]
    fn a_joined_report_describes_the_joined_file_and_keeps_the_stop_meaning() {
        let last = last_segment_report(150, 888_888);
        let joined = joined();
        let report = joined_stop_report(&last, &joined);
        assert_eq!(report.bytes_written, 90_000_000);
        assert_eq!(report.frames_written, 4_350);
        assert_eq!(report.elapsed, Duration::from_secs_f64(72.5));
        // Unchanged: how it ended, the input-side counter, the audio/drift readings and E4.
        assert_eq!(report.status, StopStatus::Stopped);
        assert_eq!(report.bytes_piped, 1_777_776);
        assert_eq!(report.drift_ms, Some(1.5));
        assert_eq!(report.audio_chunks_dropped, 2);
        assert_eq!(report.packets_dropped, 5);
        assert_eq!(
            report.gap_note.as_deref(),
            Some("the disk could not keep up: 5 encoded packets were lost")
        );
        assert!(report.error.is_none());
        assert_eq!(
            report.outcome(),
            ferrous_output::StopOutcome::StoppedWithGaps
        );
    }

    /// The stored terminal report (what a shell polls after the join) is the joined one — and the
    /// vertical companion's slot is separate.
    #[test]
    fn the_stored_report_is_updated_to_the_joined_totals() {
        let outputs = Mutex::new(Outputs {
            record_last_stop: Some(last_segment_report(150, 888_888)),
            record_vertical_last_stop: Some(last_segment_report(150, 111_111)),
            ..Default::default()
        });

        let joined_main = joined();
        let updated = apply_joined_totals(&outputs, false, &joined_main).expect("a main report");
        assert_eq!(updated.bytes_written, 90_000_000);
        assert_eq!(
            outputs
                .lock()
                .record_last_stop
                .as_ref()
                .unwrap()
                .frames_written,
            4_350
        );
        assert_eq!(
            outputs
                .lock()
                .record_vertical_last_stop
                .as_ref()
                .unwrap()
                .bytes_written,
            111_111,
            "the main join must not touch the vertical slot"
        );

        let mut vertical = joined();
        vertical.bytes = 40_000_000;
        vertical.frames = 2_175;
        let updated = apply_joined_totals(&outputs, true, &vertical).expect("a vertical report");
        assert_eq!(updated.bytes_written, 40_000_000);
        assert_eq!(updated.frames_written, 2_175);
        assert_eq!(
            outputs
                .lock()
                .record_last_stop
                .as_ref()
                .unwrap()
                .bytes_written,
            90_000_000
        );
    }

    /// Constructed the way the existing join tests do: two real segments, a real concat join, then
    /// the report rewrite. The joined bytes are the file on disk and the joined frames are every
    /// video packet the segments held.
    #[test]
    fn a_real_join_reports_the_joined_bytes_and_frames_not_the_last_segment() {
        if !have_ffmpeg() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ferrous-e12-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("rec.mkv");
        let recovered = dir.join("rec (recovered).mkv");
        segment(&base, 1.2);
        segment(&recovered, 1.0);
        let expected_frames = video_packets(&base) + video_packets(&recovered);
        let last_bytes = std::fs::metadata(&recovered).unwrap().len();
        let last_frames = video_packets(&recovered);
        let joined =
            ferrous_output::join_recording_segments(Path::new("ffmpeg"), &base, &mut |_| {})
                .expect("join succeeds")
                .expect("two segments join");
        assert_eq!(joined.frames, expected_frames, "every video packet is kept");
        assert_eq!(
            joined.bytes,
            std::fs::metadata(&joined.output).unwrap().len(),
            "the joined report's bytes are the joined file's size"
        );
        assert!(
            joined.bytes > last_bytes && joined.frames > last_frames,
            "the joined totals must exceed the last segment's ({joined:?})"
        );

        let report = joined_stop_report(&last_segment_report(last_frames, last_bytes), &joined);
        assert_eq!(report.bytes_written, joined.bytes);
        assert_eq!(report.frames_written, joined.frames);
        assert!(report.elapsed.as_secs_f64() > 2.0);
        assert_eq!(report.packets_dropped, 5, "E4's gap fields are untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod vcam_tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn bgra_only_around_the_camera_deadline() {
        let interval = ms(31); // 1000 / 30 - 2
        let period = ms(16); // a 60 fps canvas
                             // Right after a send: nothing due, nothing requested.
        assert!(!vcam_wants_bgra(ms(0), interval, period, true, true));
        // The frame before the deadline asks for the picture the send will use (pipelined
        // read-back returns the picture drawn a frame ago).
        assert!(vcam_wants_bgra(ms(16), interval, period, true, true));
        // The due frame already has that picture on its way, so it doesn't ask again...
        assert!(!vcam_wants_bgra(ms(33), interval, period, true, true));
        // ...unless the previous frame asked for nothing, in which case it must recover one.
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
        // A late frame is due; it keeps the camera fed even between requests.
        assert!(vcam_wants_bgra(ms(500), interval, period, true, false));
        // Without pipelining the read-back is this frame's picture, so only a due frame asks.
        assert!(!vcam_wants_bgra(ms(16), interval, period, false, true));
        assert!(!vcam_wants_bgra(ms(0), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
    }

    #[test]
    fn a_30_fps_canvas_reads_back_every_frame() {
        // At 30 fps every frame is due, so each one requests the picture for the next: the
        // camera's rate and the canvas rate are the same, and no frame may be skipped.
        let interval = ms(31);
        let period = ms(33);
        assert!(vcam_wants_bgra(ms(33), interval, period, false, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, true));
        assert!(vcam_wants_bgra(ms(33), interval, period, true, false));
    }

    #[test]
    fn every_request_is_followed_by_a_feed_frame() {
        // Simulates the 60 fps loop: each request supplies the picture for the due send one frame
        // later, and no two frames in a row go without a request (which could starve the camera).
        let interval = ms(31);
        let period = ms(16);
        let mut since = interval;
        let mut requested_last = false;
        let mut requests = 0;
        let mut sends = 0;
        for _ in 0..40 {
            let ask = vcam_wants_bgra(since, interval, period, true, requested_last);
            // This frame's picture was requested on the previous one.
            let has_data = requested_last;
            if has_data && since >= interval {
                sends += 1;
                since = ms(0);
            }
            since += period;
            if ask {
                requests += 1;
            }
            requested_last = ask;
        }
        assert!(requests >= 15, "asked {requests} times for 40 frames");
        assert!(sends >= 15, "fed the camera {sends} times for 40 frames");
    }
}

#[cfg(test)]
mod vcam_start_tests {
    use super::*;

    /// A cancelled start returns before the driver reports, so a stop during `Starting` cannot hang
    /// the caller on Media Foundation. `start_virtual_camera_cancellable` then joins the worker.
    #[test]
    fn a_cancelled_vcam_start_does_not_wait_for_the_driver() {
        let (_tx, rx) = crossbeam_channel::bounded(1);
        let cancel = StartCancel::new();
        cancel.cancel();
        let error = wait_for_vcam_start(&rx, &cancel).unwrap_err();
        assert!(format!("{error:#}").contains("cancelled"), "{error:#}");
    }

    /// The handshake carries a driver failure back as the start's error instead of leaving an
    /// output that reports active.
    #[test]
    fn a_failed_camera_registration_is_the_starts_error() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        tx.send(Err(anyhow::anyhow!(
            "Windows refused to create the virtual camera"
        )))
        .unwrap();
        let error = wait_for_vcam_start(&rx, &StartCancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("refused"), "{error:#}");
    }

    /// If the thread dies before reporting, the caller gets an error rather than waiting forever
    /// for a camera that will never be registered.
    #[test]
    fn a_dead_camera_thread_fails_the_start() {
        let (tx, rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        drop(tx);
        let error = wait_for_vcam_start(&rx, &StartCancel::new()).unwrap_err();
        assert!(format!("{error:#}").contains("exited"), "{error:#}");
    }

    /// Stopping takes the handle and joins the worker (which removes the camera on its own thread),
    /// so a start after the stop cannot race a camera that is still registered.
    #[test]
    fn dropping_the_camera_handle_joins_its_worker() {
        let (tx, _frames) = crossbeam_channel::bounded(1);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = {
            let (stop, done) = (stop.clone(), done.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(2));
                }
                done.store(true, Ordering::Relaxed);
            })
        };
        let camera = VirtualCamera {
            tx,
            stop,
            thread: Some(thread),
            status: Arc::new(VcamStats::default()),
            started: Instant::now(),
            last_sent: Instant::now(),
        };
        drop(camera);
        assert!(
            done.load(Ordering::Relaxed),
            "the stop joined the worker that removes the camera"
        );
    }
}

#[cfg(test)]
mod apply_guard_tests {
    use super::*;

    /// Every live output appears in the refusal, so a caller learns what to stop. This is the
    /// predicate `Engine::apply_settings` consults before it touches the renderer/audio engine.
    #[test]
    fn a_pipeline_apply_is_refused_for_every_live_output() {
        assert_eq!(LiveOutputs::default().restart_refusal(), None);
        for (live, name) in [
            (
                LiveOutputs {
                    record: true,
                    ..Default::default()
                },
                "recording",
            ),
            (
                LiveOutputs {
                    stream: true,
                    ..Default::default()
                },
                "streaming",
            ),
            (
                LiveOutputs {
                    replay: true,
                    ..Default::default()
                },
                "the replay buffer",
            ),
            (
                LiveOutputs {
                    vcam: true,
                    ..Default::default()
                },
                "the virtual camera",
            ),
        ] {
            let refusal = live.restart_refusal().expect("a live output refuses");
            assert!(refusal.contains("before changing video or audio devices"));
            assert!(refusal.contains(name), "{refusal} names {name}");
        }
        let all = LiveOutputs {
            record: true,
            stream: true,
            replay: true,
            vcam: true,
        };
        assert_eq!(
            all.restart_refusal().unwrap(),
            "stop recording, streaming, the replay buffer and the virtual camera before changing \
             video or audio devices"
        );
    }

    /// A fresh `Outputs` has nothing live: an apply with no output running may restart the pipeline.
    #[test]
    fn an_idle_engine_has_no_live_outputs() {
        let live = Outputs::default().live();
        assert_eq!(live, LiveOutputs::default());
        assert_eq!(live.restart_refusal(), None);
    }
}

#[cfg(test)]
mod gpu_display_tests {
    use super::*;

    /// The figure is time per second, whatever the interval was, and absent until measured: a dock
    /// that shows "0 ms" before the first reading would claim a measurement that never happened.
    #[test]
    fn gpu_busy_is_a_rate_and_absent_until_measured() {
        let mut busy = GpuBusy::default();
        busy.frame(false, 0.0, None, [None; 4]);
        assert_eq!(busy.take(true, 1.0), None, "no timing has been read");
        busy.frame(true, 1.0, Some(3.0), [None; 4]);
        assert_eq!(busy.take(true, 2.0), Some(2.0), "4 ms over 2 s");
        // Measured since: a second with no work is a real zero.
        assert_eq!(busy.take(true, 1.0), Some(0.0));
        // Collection off forgets, so switching it back on cannot show a stale zero.
        assert_eq!(busy.take(false, 1.0), None);
        assert_eq!(busy.take(true, 1.0), None);
        // A device that times passes only: their sum stands in for the whole submission.
        busy.frame(false, 0.0, None, [Some(1.0), None, Some(0.5), None]);
        assert_eq!(busy.take(true, 1.0), Some(1.5));
    }

    /// Every setting that silently sends an NVIDIA recording through FFmpeg is named in the log.
    #[test]
    fn a_blocked_gpu_encode_says_which_setting_blocked_it() {
        let mut cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::Stream {
                url: "rtmp://x".into(),
            },
            video: Default::default(),
            encoder: Default::default(),
            audio_codec: ferrous_core::AudioCodec::Aac,
            audio_bitrate_kbps: 160,
            audio_tracks: Vec::new(),
        };
        cfg.encoder.encoder = "libx264".into();
        cfg.video.zero_copy_encoding = false;
        assert_eq!(zero_copy_blocker(&cfg), None, "not an NVIDIA encoder");
        cfg.encoder.encoder = "h264_nvenc".into();
        cfg.encoder.preset = "p5".into();
        cfg.encoder.custom_args.clear();
        assert!(zero_copy_blocker(&cfg).is_some_and(|w| w.contains("off in Settings")));
        cfg.video.zero_copy_encoding = true;
        cfg.video.renderer = ferrous_core::RendererMode::Auto;
        assert_eq!(zero_copy_blocker(&cfg), None);
        cfg.encoder.custom_args = "-bf 2".into();
        assert!(zero_copy_blocker(&cfg).is_some_and(|w| w.contains("custom")));
    }
}

#[cfg(all(test, windows))]
mod cursor_overlay_tests {
    use super::*;

    fn overlay(
        width: u32,
        height: u32,
        hotspot: (i32, i32),
        position: (i32, i32),
    ) -> ferrous_capture::CursorOverlay {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for px in pixels.as_chunks_mut::<4>().0.iter_mut() {
            px.copy_from_slice(&[0, 0, 255, 255]);
        }
        ferrous_capture::CursorOverlay {
            position,
            origin: (0, 0),
            image: std::sync::Arc::new(ferrous_capture::CursorImage {
                width,
                height,
                hotspot,
                invert: false,
                pixels,
            }),
        }
    }

    /// The pointer is placed at `position - origin - hotspot` in the source, then scaled with the
    /// source's transform. This is what makes the compositor's quad sit under the real pointer.
    #[test]
    fn the_cursor_follows_the_source_transform() {
        let o = overlay(8, 8, (2, 3), (100, 120));
        let t = cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o)
            .expect("inside the source");
        // Top-left = position - origin - hotspot: (100 - 0 - 2, 120 - 0 - 3).
        assert_eq!((t.x, t.y), (98.0, 117.0));
        assert_eq!((t.scale_x, t.scale_y), (1.0, 1.0));
        assert_eq!(t.crop, [0, 0, 0, 0]);
        assert!(matches!(t.scale_filter, ferrous_core::ScaleFilter::Point));

        // A source scaled and offset on the canvas: the pointer moves with it.
        let scaled = ferrous_core::Transform {
            x: 10.0,
            y: 20.0,
            scale_x: 2.0,
            scale_y: 0.5,
            ..ferrous_core::Transform::default()
        };
        let t = cursor_transform(&scaled, (1920, 1080), &o).expect("inside");
        assert_eq!((t.x, t.y), (10.0 + 98.0 * 2.0, 20.0 + 117.0 * 0.5));
        assert_eq!((t.scale_x, t.scale_y), (2.0, 0.5));
    }

    /// A pointer half off the source (or off the crop) draws only the visible part: the sprite's
    /// crop is the overflow, in its own pixels.
    #[test]
    fn a_pointer_at_the_edge_is_clipped_not_dropped() {
        let o = overlay(8, 8, (2, 0), (0, 10)); // image top-left at x = -2
        let t = cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o)
            .expect("partly inside");
        assert_eq!((t.x, t.y), (0.0, 10.0));
        assert_eq!(t.crop, [2, 0, 0, 0]);

        // A source cropped on its left also clips the pointer.
        let cropped = ferrous_core::Transform {
            crop: [100, 0, 0, 0],
            ..ferrous_core::Transform::default()
        };
        let o = overlay(8, 8, (0, 0), (98, 10)); // 2 px left of the visible area
        let t = cursor_transform(&cropped, (1920, 1080), &o).expect("partly inside");
        assert_eq!(t.crop[0], 2);
    }

    /// A pointer on another monitor (or outside a cropped source) draws nothing.
    #[test]
    fn a_pointer_outside_the_source_is_not_drawn() {
        let o = overlay(8, 8, (0, 0), (5000, 10));
        assert!(cursor_transform(&ferrous_core::Transform::default(), (1920, 1080), &o).is_none());
        let o = overlay(8, 8, (0, 0), (10, 10));
        let cropped = ferrous_core::Transform {
            crop: [0, 0, 1910, 0], // only the left 10 px of the source is visible
            ..ferrous_core::Transform::default()
        };
        assert!(cursor_transform(&cropped, (1920, 1080), &o).is_none());
    }
}

/// E8: quitting must cost **one** bound for every output, not one per output, and the vertical
/// companion must be finalised like any other output instead of being left to `Shared`'s drop.
#[cfg(test)]
mod quit_tests {
    use super::*;
    use std::sync::Arc;

    /// The bound is shared: four outputs that all block cost one bound, not four.
    #[test]
    fn a_quit_finalises_outputs_concurrently_against_one_bound() {
        let bound = Duration::from_millis(150);
        let jobs: Vec<(Duration, u32)> = (1..=4)
            .map(|pid| (Duration::from_millis(600), pid))
            .collect();
        let started = Instant::now();
        let (finished, terminated) = run_bounded(jobs, bound, thread::sleep, |_pid| {});
        let took = started.elapsed();
        assert_eq!(finished, 0, "none of them can finish inside the bound");
        assert_eq!(
            terminated, 4,
            "every one of them was terminated when it expired"
        );
        assert!(took >= bound, "the quit waits for the bound ({took:?})");
        assert!(
            took < Duration::from_millis(900),
            "it must not wait four times the bound, let alone the jobs ({took:?})"
        );
    }

    /// When the outputs finish quickly the quit returns at once; the bound is a ceiling, not a wait.
    #[test]
    fn a_quit_that_finishes_early_does_not_wait_for_the_bound() {
        let jobs: Vec<(Duration, u32)> = (1..=4)
            .map(|pid| (Duration::from_millis(10), pid))
            .collect();
        let started = Instant::now();
        let (finished, terminated) =
            run_bounded(jobs, Duration::from_secs(2), thread::sleep, |_pid| {});
        let took = started.elapsed();
        assert_eq!((finished, terminated), (4, 0));
        assert!(
            took < Duration::from_millis(500),
            "it returned early ({took:?})"
        );
    }

    /// Only the outputs that did not finish are terminated, and each is told which one it is (in the
    /// engine: its muxer's pid).
    #[test]
    fn an_expired_bound_terminates_exactly_the_outputs_that_did_not_finish() {
        let jobs: Vec<(Duration, u32)> = vec![
            (Duration::from_millis(10), 11),
            (Duration::from_millis(10), 12),
            (Duration::from_millis(600), 13),
            (Duration::from_millis(600), 14),
        ];
        let killed = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&killed);
        let (finished, terminated) = run_bounded(
            jobs,
            Duration::from_millis(150),
            thread::sleep,
            move |pid| record.lock().push(pid),
        );
        assert_eq!((finished, terminated), (2, 2));
        let mut killed = killed.lock().clone();
        killed.sort_unstable();
        assert_eq!(
            killed,
            vec![13, 14],
            "only the blocked muxers were terminated"
        );
    }

    /// A real `Output` pair — the main recording and its vertical companion — as the ordered
    /// `Outputs` slots. `None` when this machine has no FFmpeg to drive.
    fn two_recordings() -> Option<(Outputs, std::path::PathBuf, std::path::PathBuf)> {
        let dir = std::env::temp_dir().join(format!("ferrous-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ffmpeg = ferrous_encode::ffmpeg::locate("");
        if std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .is_err()
        {
            return None;
        }
        // The app prewarms the `-thread_queue_size` probe at engine start; this test starts its
        // outputs directly, so on a build that refuses the option in front of an input (the pinned
        // CI FFmpeg) both starts would fail and leave 0-byte files.
        ferrous_output::prewarm_ffmpeg(&ffmpeg);
        let start = |name: &str| -> Option<Output> {
            let path = dir.join(name);
            let cfg = OutputConfig {
                ffmpeg: ffmpeg.clone(),
                target: Target::File {
                    path: path.clone(),
                    format: ferrous_core::RecordingFormat::Mkv,
                },
                video: ferrous_core::VideoSettings {
                    base_width: 320,
                    base_height: 180,
                    output_width: 320,
                    output_height: 180,
                    fps: 30,
                    conversion: ferrous_core::ConversionMode::Ffmpeg,
                    ..ferrous_core::VideoSettings::default()
                },
                encoder: ferrous_core::EncoderSettings {
                    encoder: "libx264".into(),
                    rate_control: ferrous_core::RateControl::Quality,
                    quality: 28,
                    preset: "ultrafast".into(),
                    ..ferrous_core::EncoderSettings::default()
                },
                audio_codec: ferrous_core::AudioCodec::Aac,
                audio_bitrate_kbps: 128,
                audio_tracks: vec![0],
            };
            let (_tx, rx) = crossbeam_channel::unbounded();
            Output::start(cfg, vec![rx.into()]).ok()
        };
        let main = start("main.mkv")?;
        let vertical = start("vertical.mkv")?;
        // a few pictures each, so both files have something to flush
        for out in [&main, &vertical] {
            for i in 0..10u8 {
                out.push_frame(&VideoFrame::new(320, 180, [i, 2, 3, 255].repeat(320 * 180)));
            }
            thread::sleep(Duration::from_millis(120));
        }
        let outputs = Outputs {
            record: Some(main),
            record_vertical: Some(vertical),
            ..Outputs::default()
        };
        // No audio senders are kept: each output's video thread drains its queue and the flush of
        // `stop_report` finalises the file.
        Some((outputs, dir.join("main.mkv"), dir.join("vertical.mkv")))
    }

    /// The quit list includes the vertical companion (it used to be left out), and finalising the
    /// list flushes both files.
    #[test]
    fn the_quit_takes_the_vertical_companion_and_finalises_it() {
        let Some((mut outputs, main_path, vertical_path)) = two_recordings() else {
            eprintln!("skipping: no ffmpeg");
            return;
        };
        let work = take_quit_work(&mut outputs);
        let labels: Vec<&str> = work.outputs.iter().map(|o| o.label).collect();
        assert_eq!(
            labels,
            vec!["recording", "vertical recording"],
            "{labels:?}"
        );
        assert!(outputs.record.is_none() && outputs.record_vertical.is_none());
        assert!(work.vcam.is_none());

        let summary = finalise_outputs(work.outputs);
        assert_eq!(summary.finished, 2, "{summary:?}");
        assert_eq!(summary.terminated, 0, "nothing should need a kill here");
        for path in [&main_path, &vertical_path] {
            let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            assert!(
                bytes > 1000,
                "{} was finalised ({bytes} bytes)",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(main_path.parent().unwrap());
    }

    /// A blocking output is not waited for beyond the bound: the engine's own `finalise_outputs`
    /// uses `QUIT_BOUND`, so this drives `run_bounded` with the same shape and a short bound (a real
    /// `Output` that blocks for 15 s is what the muxer grace exists for; a unit test cannot conjure
    /// one without waiting for it).
    #[test]
    fn the_quit_bound_is_one_stop_bound_plus_a_margin() {
        assert!(
            QUIT_BOUND >= ferrous_output::STOP_BOUND,
            "a quit must at least give one output the same time a stop does"
        );
        assert!(
            QUIT_BOUND <= ferrous_output::STOP_BOUND + Duration::from_secs(1),
            "and not much more: {QUIT_BOUND:?} vs STOP_BOUND {:?}",
            ferrous_output::STOP_BOUND
        );
    }
}

/// E6: the GPU's concurrent NVENC-session limit must not be retried. The output crate classifies the
/// driver's text as a *device* failure, which its own policy retries, so the engine has to veto it —
/// and say what to do instead.
#[cfg(test)]
mod capacity_tests {
    use super::*;
    use ferrous_output::{FailureClass, OutputFailure};

    fn failure(class: FailureClass, message: &str) -> OutputFailure {
        OutputFailure {
            class,
            message: message.to_string(),
        }
    }

    /// The real message pair: the writer's line, then FFmpeg's own after the late-line upgrade.
    fn session_limit_failure() -> OutputFailure {
        failure(
            FailureClass::Device,
            "FFmpeg stopped accepting video: OpenEncodeSessionEx failed: out of memory (10): \
             (no details)",
        )
    }

    #[test]
    fn a_session_limit_is_a_permanent_refusal_even_though_the_policy_would_retry_it() {
        let failure = session_limit_failure();
        // What the shared policy says: a device failure is worth another try.
        assert!(
            ferrous_output::is_recoverable(&failure),
            "the premise: `ferrous_output` retries this class"
        );
        // What the engine now says: no. And it tells the user why.
        let hint = permanent_refusal(&failure, false).expect("a permanent refusal");
        assert!(hint.contains("close another recording or stream"), "{hint}");
        assert!(hint.contains("start again"), "{hint}");
    }

    #[test]
    fn the_in_process_encoders_own_status_is_the_same_class() {
        // `ferrous-nvenc`'s typed error for a failed `nvEncOpenEncodeSessionEx` (status 10).
        let message = format!(
            "NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): {} - {}",
            ferrous_render::ferrous_nvenc::SESSION_LIMIT_MARKER,
            ferrous_render::ferrous_nvenc::SESSION_LIMIT_HINT
        );
        assert!(
            permanent_refusal(&failure(FailureClass::Encoder, &message), false).is_some(),
            "the zero-copy start failure must reach the same verdict: {message}"
        );
    }

    #[test]
    fn a_device_rebuild_and_ordinary_failures_are_still_retryable() {
        // A rebuild is not the session's fault: it restarts, whatever the message says.
        let rebuilt = failure(
            FailureClass::Device,
            &format!("{REBUILD_FAILURE}: device lost"),
        );
        assert!(permanent_refusal(&rebuilt, true).is_none());
        // A plain device loss (no session limit) keeps its retry.
        let lost = failure(
            FailureClass::Device,
            "DXGI_ERROR_DEVICE_REMOVED (0x887A0005)",
        );
        assert!(permanent_refusal(&lost, false).is_none());
        // A full disk is permanent for a different reason, decided by the output crate's policy.
        let disk = failure(FailureClass::Disk, "No space left on device");
        assert!(permanent_refusal(&disk, false).is_none());
        assert!(!ferrous_output::is_recoverable(&disk));
    }

    /// A `preset` chosen for another encoder family is a settings left-over, not a choice: it is
    /// resolved to the encoder's own default instead of failing the start on both paths. This is the
    /// regression that turned every zero-copy output into "FFmpeg stopped accepting video: Error
    /// opening output files: Invalid argument" (the M2 stage 3 suite, 2026-12-08).
    #[test]
    fn a_preset_from_another_encoder_family_becomes_this_encoders_default() {
        // The device-loss harness (and settings written before an encoder change): NVENC encoder,
        // x264's default preset. NVENC cannot parse it and `zero_copy_config` declines.
        assert_eq!(
            corrected_preset("h264_nvenc", "veryfast"),
            Some(("p5", "veryfast".into()))
        );
        assert_eq!(
            corrected_preset("hevc_nvenc", "medium"),
            Some(("p5", "medium".into()))
        );
        // The other way round: an NVENC preset left on a software encoder (x264's default is
        // `veryfast`; `-preset p5` is not an x264 name). AMF and QSV list their own names too.
        assert_eq!(
            corrected_preset("libx264", "p5"),
            Some(("veryfast", "p5".into()))
        );
        assert_eq!(
            corrected_preset("h264_amf", "veryfast"),
            Some(("quality", "veryfast".into()))
        );
        // An encoder that takes no preset at all: a stale name is cleared to the (empty) default.
        assert_eq!(
            corrected_preset("h264_d3d12va", "veryfast"),
            Some(("", "veryfast".into()))
        );
        // What must pass through untouched: the encoder's own names, the empty default, and an
        // encoder the catalog does not know (FFmpeg's verdict is the only one then).
        assert_eq!(corrected_preset("h264_nvenc", "p7"), None);
        assert_eq!(corrected_preset("h264_nvenc", " P5 "), None);
        assert_eq!(corrected_preset("h264_nvenc", ""), None);
        assert_eq!(corrected_preset("libx264", "ultrafast"), None);
        assert_eq!(corrected_preset("libx264", ""), None);
        assert_eq!(corrected_preset("not_an_encoder", "veryfast"), None);
    }
}

/// C8/L9 (AUDIT-LINK-FULL §14.17): the Link GPU path's state as a shell sees it.
#[cfg(test)]
mod link_gpu_tests {
    use super::*;
    use ferrous_link::gpu_path::GpuPathStatus;

    fn status(state: &'static str) -> GpuPathStatus {
        GpuPathStatus {
            adapter_luid: Some(7),
            state,
            ..Default::default()
        }
    }

    /// A consumer's poll must not downgrade the path for the rest of the session: the engine keeps
    /// its own intent, shows why, and re-asserts the adapter once the request is `GRACE` old.
    #[test]
    fn a_poll_is_a_request_for_pixels_not_the_setting_being_turned_off() {
        let mut watch = LinkGpuWatch::default();
        let t0 = Instant::now();
        // Not cleared: nothing to do.
        assert_eq!(watch.step(true, Some(7), Some(7), t0), None);
        // A poll cleared the preference while the engine still wants it: it is honoured, not undone.
        assert_eq!(watch.step(true, None, Some(7), t0), None);
        assert_eq!(watch.requests, 1);
        // The grace is a minimum, not a poll of the tick: nothing happens in the meantime.
        assert_eq!(
            watch.step(true, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE / 2),
            None
        );
        assert_eq!(watch.requests, 1, "one request, not one per tick");
        // After the grace the engine's own choice is re-asserted once.
        assert_eq!(
            watch.step(true, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE),
            Some(7)
        );
        assert_eq!(watch.rearms, 1);
        assert_eq!(
            watch.step(true, Some(7), Some(7), t0 + LINK_GPU_REQUEST_GRACE),
            None
        );
        assert_eq!(watch.rearms, 1, "and not again while the preference is on");
    }

    /// A poll that got a picture which is already in memory never clears anything, so the engine
    /// never even sees a request.
    #[test]
    fn a_setting_that_is_off_clears_on_its_own_poll_and_is_never_re_asserted() {
        let mut watch = LinkGpuWatch::default();
        let t0 = Instant::now();
        // The engine's intent is off: a cleared preference is not a request and stays cleared.
        assert_eq!(watch.step(false, None, Some(7), t0), None);
        assert_eq!(
            watch.step(false, None, Some(7), t0 + LINK_GPU_REQUEST_GRACE * 2),
            None
        );
        assert_eq!((watch.requests, watch.rearms), (0, 0));
        // The same when the compositor has no adapter to offer.
        assert_eq!(watch.step(true, None, None, t0), None);
        assert_eq!((watch.requests, watch.rearms), (0, 0));
    }

    /// The aggregate: one decoder that gave up is never hidden by another that works.
    #[test]
    fn the_worst_decoder_state_is_what_the_status_shows() {
        let watch = LinkGpuWatch::default();
        let mut on = status("on");
        on.on_gpu = 10;
        on.direct = 10;
        let mut cooling = status("cooling");
        cooling.failures = 2;
        cooling.consecutive_failures = 2;
        cooling.retry_in_ms = 250;
        cooling.last_error = Some("blit failed".into());
        let st = link_gpu_state(true, Some(7), &watch, &[on.clone(), cooling]);
        assert_eq!(st.state, "cooling");
        assert_eq!(st.receivers, 2);
        assert_eq!(st.failures, 2);
        assert_eq!(st.retry_in_ms, 250);
        assert_eq!(st.on_gpu, 10);
        assert_eq!(st.direct, 10);
        assert_eq!(st.last_error.as_deref(), Some("blit failed"));
        // One gave-up decoder outranks everything.
        let st = link_gpu_state(true, Some(7), &watch, &[status("on"), status("gave-up")]);
        assert_eq!(st.state, "gave-up");
        // Wanted, no decoder: nothing is on the GPU to describe.
        let st = link_gpu_state(true, Some(7), &watch, &[]);
        assert_eq!((st.state, st.enabled, st.receivers), ("off", true, 0));
        // Wanted, decoders fine, but a consumer asked: the engine's own view (the preference is
        // cleared while it wants it) is what the shell shows.
        let mut asked = LinkGpuWatch::default();
        asked.step(true, None, Some(7), Instant::now());
        let st = link_gpu_state(true, Some(7), &asked, &[status("off")]);
        assert_eq!(st.state, "cpu-requested");
        let st = link_gpu_state(true, Some(7), &asked, &[status("on")]);
        assert_eq!(st.state, "cpu-requested");
        // The setting off is the only way to see "off" with a healthy decoder.
        let st = link_gpu_state(false, Some(7), &watch, &[status("off")]);
        assert_eq!((st.state, st.enabled), ("off", false));
    }
}

/// AUDIT-LINK-FULL L14, engine side: a settings apply pairs the running senders with the configured
/// Links and hot-applies what it can, so a quality change does not disconnect every viewer.
#[cfg(test)]
mod link_sync_tests {
    use super::*;

    fn video() -> ferrous_core::VideoSettings {
        ferrous_core::VideoSettings {
            base_width: 320,
            base_height: 180,
            fps: 30,
            ..Default::default()
        }
    }

    fn link_cfg(quality: u8) -> ferrous_core::LinkOutputSettings {
        ferrous_core::LinkOutputSettings {
            enabled: true,
            name: "Engine hot apply".into(),
            codec: ferrous_core::LinkCodec::Jpeg {
                quality,
                full_chroma: false,
            },
            ..Default::default()
        }
    }

    /// One running Link, built exactly the way `sync_links` builds it (same sender config, same
    /// cadence fields) but without the rest of the engine.
    fn running(
        cfg: &ferrous_core::LinkOutputSettings,
        v: &ferrous_core::VideoSettings,
    ) -> ActiveLink {
        let sc = link_sender_config(cfg, v, Path::new("ffmpeg"));
        let sender = Arc::new(ferrous_link::LinkSender::start(sc).expect("sender"));
        ActiveLink {
            cfg: cfg.clone(),
            sender,
            _encoder_lease: None,
            fps: link_fps(cfg, v).max(1),
            canvas_fps: v.fps.max(1),
            last_due: u64::MAX,
            audio_stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn quality(sender: &ferrous_link::LinkSender) -> u8 {
        match sender.config().codec {
            ferrous_core::LinkCodec::Jpeg { quality, .. } => quality,
            other => panic!("expected a JPEG link, got {other:?}"),
        }
    }

    fn frame(seed: u8) -> ferrous_core::VideoFrame {
        let mut d = vec![0u8; 320 * 180 * 4];
        for (i, px) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px.copy_from_slice(&[seed, (i % 320) as u8, 200, 255]);
        }
        ferrous_core::VideoFrame::new(320, 180, d)
    }

    /// Push pictures for a while; true once the consumer has seen one.
    fn pump(sender: &ferrous_link::LinkSender, r: &ferrous_link::LinkReceiver, n: usize) -> bool {
        let mut seen = false;
        for i in 0..n {
            sender.push_frame(&frame(i as u8));
            thread::sleep(Duration::from_millis(33));
            seen |= r.latest_frame().is_some();
        }
        seen
    }

    /// The finding's headline: applying a quality change through the engine path leaves the receiver
    /// connected and still showing pictures.
    #[test]
    fn a_quality_only_change_applies_without_a_reconnect() {
        let v = video();
        let cfg = link_cfg(92);
        let mut link = running(&cfg, &v);
        let r = ferrous_link::LinkReceiver::start(
            &format!("127.0.0.1:{}", link.sender.port),
            "",
            PathBuf::from("ffmpeg"),
            None,
        );
        assert!(
            pump(&link.sender, &r, 30),
            "the receiver never saw a picture"
        );
        assert_eq!(link.sender.stats.clients.load(Ordering::Relaxed), 1);

        let mut next = cfg.clone();
        next.codec = ferrous_core::LinkCodec::Jpeg {
            quality: 60,
            full_chroma: false,
        };
        assert!(
            apply_link_settings(&mut link, &next, &v, Path::new("ffmpeg")).is_none(),
            "a quality change must be hot"
        );
        assert_eq!(
            quality(&link.sender),
            60,
            "the live sender took the new value"
        );
        assert_eq!(link.cfg, next, "the engine's copy follows it");

        assert!(
            pump(&link.sender, &r, 30),
            "the receiver stopped getting pictures after the hot apply"
        );
        assert_eq!(
            r.stats.reconnects.load(Ordering::Relaxed),
            0,
            "a hot apply must not reconnect anyone"
        );
        assert_eq!(
            r.stats.unexpected_disconnects.load(Ordering::Relaxed),
            0,
            "a hot apply is not a dropped session"
        );
        assert_eq!(link.sender.stats.clients.load(Ordering::Relaxed), 1);
    }

    /// A codec or port change is still a rebuild, and a hot field travelling with it is not applied to
    /// the sender that is about to be replaced.
    #[test]
    fn a_codec_or_port_change_still_restarts_and_is_not_half_applied() {
        let v = video();
        let cfg = link_cfg(92);
        let mut link = running(&cfg, &v);

        let mut codec = cfg.clone();
        codec.codec = ferrous_core::LinkCodec::Lossless;
        codec.audio = false;
        assert!(
            apply_link_settings(&mut link, &codec, &v, Path::new("ffmpeg")).is_some(),
            "a codec change is a new session"
        );
        assert_eq!(
            quality(&link.sender),
            92,
            "the audio flag was not leaked in"
        );
        assert!(link.sender.audio_enabled(), "nothing was half-applied");
        assert_eq!(link.cfg, cfg, "the engine's copy did not move");

        let mut port = cfg.clone();
        port.port = 47_999;
        port.codec = ferrous_core::LinkCodec::Jpeg {
            quality: 61,
            full_chroma: false,
        };
        assert!(
            apply_link_settings(&mut link, &port, &v, Path::new("ffmpeg")).is_some(),
            "a port change is a new listener"
        );
        assert_eq!(
            quality(&link.sender),
            92,
            "the quality travelling with the port change was not half-applied"
        );
        assert_eq!(link.cfg, cfg);
    }

    /// The engine-owned fields: the target, the mixer track and the resolved frame rate each restart
    /// the Link, with a reason naming the field.
    #[test]
    fn a_target_track_or_resolved_fps_change_restarts() {
        let mut v = video();
        let cfg = link_cfg(85);

        let mut link = running(&cfg, &v);
        let mut target = cfg.clone();
        target.target = ferrous_core::LinkSourceTarget::Scene {
            name: "Game".into(),
        };
        let reason = apply_link_settings(&mut link, &target, &v, Path::new("ffmpeg"))
            .expect("a target change must restart");
        assert!(reason.contains("target"), "{reason}");

        let mut link = running(&cfg, &v);
        let mut track = cfg.clone();
        track.audio_track = 2;
        let reason = apply_link_settings(&mut link, &track, &v, Path::new("ffmpeg"))
            .expect("a track change must restart");
        assert!(reason.contains("track"), "{reason}");

        // 0 = the canvas rate, so a canvas fps change is a resolved fps change for the sender's Hello
        // and the engine's cadence.
        let mut link = running(&cfg, &v);
        v.fps = 60;
        let reason = apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg"))
            .expect("a resolved fps change must restart");
        assert!(reason.contains("frame rate"), "{reason}");
    }

    /// An unchanged Link is left alone: the diff is empty, so the sender is not restarted and every
    /// receiver stays connected.
    #[test]
    fn an_unchanged_link_is_left_alone() {
        let v = video();
        let cfg = link_cfg(85);
        let mut link = running(&cfg, &v);
        assert!(
            apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg")).is_none(),
            "no settings changed: nothing to do"
        );
        assert_eq!(
            link.sender.stats.clients.load(Ordering::Relaxed),
            0,
            "the test has no receiver; the sender was not restarted either"
        );
        // The sender is still the same one and still takes the same config: the apply above changed
        // nothing, so the next apply is equally a no-op.
        assert!(apply_link_settings(&mut link, &cfg, &v, Path::new("ffmpeg")).is_none());
        assert_eq!(quality(&link.sender), 85);
    }

    struct SerialSource(Option<u64>);

    impl Source for SerialSource {
        fn latest_frame(&mut self) -> Option<VideoFrame> {
            None
        }

        fn frame_serial(&self) -> Option<u64> {
            self.0
        }
    }

    fn cached_with_serial(serial: Option<u64>) -> CachedSource {
        CachedSource {
            config: SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 4,
                height: 4,
            },
            source: Some(Box::new(SerialSource(serial))),
            capture: None,
            last_attempt: Instant::now(),
            error: None,
            size: (4, 4),
            audio: None,
            audio_applied: None,
            filters: ferrous_render::filters::VideoFilterChain::default(),
            filters_preview: ferrous_render::filters::VideoFilterChain::default(),
            filter_error: None,
            perf: SourcePerf::default(),
            acc: (0.0, 0.0, 0.0, false),
            idle_since: None,
            starting: None,
            shown: None,
            #[cfg(windows)]
            cursor: None,
            frame_serial: None,
            cursor_key: None,
            activity: ferrous_capture::SourceActivity::VISIBLE,
        }
    }

    /// Lever A: a still source asks for one compose, then none until its serial moves. A source that
    /// cannot report a serial is always-changing, so it can never freeze the preview.
    #[test]
    fn an_unchanged_source_stops_asking_for_a_compose() {
        let mut cache = HashMap::new();
        cache.insert(1, cached_with_serial(Some(4)));
        assert!(
            sources_new_picture(&mut cache),
            "the first sighting composes once"
        );
        assert!(
            !sources_new_picture(&mut cache),
            "the same serial is a still picture"
        );
        cache.get_mut(&1).unwrap().source = Some(Box::new(SerialSource(Some(5))));
        assert!(
            sources_new_picture(&mut cache),
            "a new serial resumes composition"
        );
        cache.get_mut(&1).unwrap().source = Some(Box::new(SerialSource(None)));
        assert!(sources_new_picture(&mut cache));
        assert!(
            sources_new_picture(&mut cache),
            "a source that cannot tell is treated as always-changing"
        );
        // Off screen, neither a new picture nor "cannot tell" keeps the scene awake.
        cache.get_mut(&1).unwrap().activity = ferrous_capture::SourceActivity::AUDIO_ONLY;
        assert!(!sources_new_picture(&mut cache));
    }

    /// A 30 fps preview of a 60 fps canvas draws every other frame. Its sources stay on screen
    /// throughout; only a canvas nobody has drawn for a while lets them rest.
    #[test]
    fn a_canvas_drawn_every_other_frame_stays_in_use() {
        let start = Instant::now();
        let mut seen = CanvasSeen::new(start);
        let at = |frame: u64| start + Duration::from_micros(16_667 * frame);
        for frame in 0..240 {
            let drawn = CanvasUse::from_frame(frame % 2 == 0, false);
            let used = seen.frame(at(frame), drawn);
            assert!(used.main, "frame {frame}");
            assert_eq!(used.vertical, frame < 60, "frame {frame}");
        }
        let later = at(240) + CanvasSeen::HOLD;
        assert!(!seen.frame(later, CanvasUse::from_frame(false, false)).main);
        assert!(seen.frame(later, CanvasUse::from_frame(true, false)).main);
    }

    /// A still source with a filter that moves by itself is not a still picture.
    #[test]
    fn a_filter_that_moves_keeps_the_static_gate_off() {
        use ferrous_core::filters::{Filter, VideoFilter};
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let id = scenes.add_item(
            "still",
            SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 8,
                height: 8,
            },
        );
        let mut cache = HashMap::new();
        cache.insert(id, cached_with_serial(Some(0)));
        assert!(!filters_animating(&scenes, &cache));
        let scroll = |speed_x| VideoFilter::Scroll {
            speed_x,
            speed_y: 0.0,
        };
        let set = |scenes: &mut SceneCollection, filter| {
            scenes.scenes[0].items[0].video_filters = vec![Filter::new(filter)];
        };
        set(&mut scenes, scroll(0.0));
        assert!(!filters_animating(&scenes, &cache), "a parked scroll");
        set(&mut scenes, scroll(50.0));
        assert!(filters_animating(&scenes, &cache));
        scenes.scenes[0].items[0].video_filters[0].enabled = false;
        assert!(!filters_animating(&scenes, &cache), "switched off");
        scenes.scenes[0].items[0].video_filters[0].enabled = true;
        cache.get_mut(&id).unwrap().activity = ferrous_capture::SourceActivity::AUDIO_ONLY;
        assert!(!filters_animating(&scenes, &cache), "not on screen");
    }

    /// A show/hide transition animates by time even when the source frame is still, so the gate must
    /// stay off while one runs.
    #[test]
    fn a_visibility_transition_keeps_the_static_gate_off() {
        let mut scenes = SceneCollection::default();
        scenes.current_scene_mut().items.clear();
        let id = scenes.add_item(
            "still",
            SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 8,
                height: 8,
            },
        );
        scenes.scenes[0]
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .unwrap()
            .show_transition = Some(ferrous_core::ItemTransition {
            kind: ferrous_core::ItemTransitionKind::Fade,
            ms: 300,
        });
        let mut cache = HashMap::new();
        let mut cached = cached_with_serial(Some(0));
        cached.shown = Some((true, Instant::now()));
        cache.insert(id, cached);
        assert!(presence_animating(&scenes, &cache));
        cache.get_mut(&id).unwrap().shown = Some((true, Instant::now() - Duration::from_secs(1)));
        assert!(!presence_animating(&scenes, &cache));
    }
}

/// The CPU-source copy removal (`AUDIT-CPU` #16): a source that paints into a pooled buffer must
/// put the same pixels in front of the compositor as one that cloned its template every poll.
#[cfg(test)]
mod source_copy_tests {
    use super::*;

    /// Composes one full-canvas layer and returns the canvas bytes: the composed picture, not just
    /// the source bytes underneath it.
    fn compose(frame: &VideoFrame, size: (u32, u32)) -> Vec<u8> {
        let none: &[ferrous_render::filters::GpuFilter] = &[];
        let layer = ferrous_render::Layer {
            frame,
            transform: ferrous_core::Transform::default(),
            filters: none,
        };
        ferrous_render::Compositor::new(size.0, size.1)
            .compose(&[layer])
            .data
            .to_vec()
    }

    /// The first picture out of a fresh pool *is* the old clone-and-repaint frame (`basic.rs`
    /// checks that against the old algorithm byte for byte). Here the same picture is asked for
    /// again from a buffer that has held other pictures and been rotated by a held frame: the
    /// source bytes and the composed canvas must both be identical.
    #[test]
    fn a_recycled_test_pattern_composes_the_same_canvas() {
        let size = (160, 90);
        let mut fresh = ferrous_capture::TestPatternSource::new(size.0, size.1);
        let wanted = fresh.frame_at(1.25);

        let mut reused = ferrous_capture::TestPatternSource::new(size.0, size.1);
        // Hold a frame so the pool has to put the picture in a second buffer, then let go: the
        // next poll recycles the one left over from several pictures ago.
        let mut held = reused.frame_at(0.1);
        for t in [0.4, 2.7, 3.9, 0.05] {
            held = reused.frame_at(t);
        }
        drop(held);
        let recycled = reused.frame_at(1.25);

        assert_eq!(
            *recycled.data, *wanted.data,
            "a recycled buffer must hold the same picture"
        );
        assert_eq!(
            compose(&recycled, size),
            compose(&wanted, size),
            "the composed canvas must be identical"
        );
    }
}

#[cfg(test)]
mod link_encoder_trouble_tests {
    use super::*;

    #[test]
    fn an_encoder_is_given_up_on_when_it_stops_twice_in_a_minute() {
        let t = Instant::now();
        let mut f = LinkEncoderFailures::default();
        assert!(!f.note("h264_nvenc", t), "once may be the card being reset");
        assert!(!f.given_up("h264_nvenc"));
        assert!(f.note("h264_nvenc", t + Duration::from_secs(3)));
        assert!(f.given_up("h264_nvenc"));
        assert!(!f.given_up("hevc_nvenc"), "the others still work");
        // It stays that way.
        assert!(f.note("h264_nvenc", t + Duration::from_secs(900)));

        let mut f = LinkEncoderFailures::default();
        f.note("h264_nvenc", t);
        assert!(!f.note("h264_nvenc", t + Duration::from_secs(600)));
    }

    #[test]
    fn a_starved_encoder_is_told_about_once() {
        let t = Instant::now();
        let at = |s: u64| t + Duration::from_secs(s);
        let mut w = StarvedWatch::default();
        assert!(!w.step(100, 60, at(0)), "what came before does not count");
        assert!(
            !w.step(170, 60, at(5)),
            "14 a second, but only for five seconds"
        );
        assert!(w.step(240, 60, at(10)));
        assert!(!w.step(310, 60, at(15)), "said already");
        // A session that ended lowers the total; a few missing pictures are not worth a word.
        assert!(!w.step(0, 60, at(1000)));
        assert!(!w.step(10, 60, at(1005)));
        assert!(!w.step(20, 60, at(1010)));
        // And again later.
        assert!(!w.step(90, 60, at(1015)));
        assert!(w.step(160, 60, at(1020)));
    }

    #[test]
    fn the_message_names_the_setting_only_while_it_is_off() {
        assert!(starved_message(false).contains("go first on the graphics card"));
        assert!(!starved_message(true).contains("go first"));
    }
}
