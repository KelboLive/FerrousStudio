//! Zero-copy NVENC encoding of the compositor's canvas (Windows).
//!
//! The canvas lives in a Direct3D 12 texture owned by wgpu. Each frame it is copied, GPU to GPU, into
//! one of a few BGRA textures shared with a Direct3D 11 device on the same graphics card. On that
//! device the GPU's video processor converts it to NV12 (BT.709, limited range, scaled if the output
//! size differs) and NVENC encodes it.
//!
//! Since B1 the conversion is **not** per session: [`crate::fabric::Conversions`] owns the BGRA
//! slots, the video processor and the shared NV12 ring, converts a frame once per output group, and
//! every session of the group registers the same NV12 textures. This encoder is then only the NVENC
//! half: it waits for the group's conversion, encodes the shared slot and fans packets out. The
//! single-session case is just a group with one session, so there is one code path.
//!
//! Two shared fences keep the devices in step without the CPU waiting on the render thread: "ready"
//! (D3D12 signals once a copy has landed, D3D11's conversion thread waits for it) and "free"
//! (D3D11 signals once the canvas slot may be reused: the video processor has read it, or the frame
//! was discarded). A third, "resolved", tells the sessions which frame the ring holds.
//!
//! A frame is delivered to every live session **before** the group converts it. If any live
//! session's bounded job queue refuses it, the frame is discarded: the value is resolved without a
//! picture and its BGRA slot is released. Publishing a value no session acquires would strand an
//! NV12 slot that is ahead of every cursor, and no later conversion could ever claim it.
//!
//! The encoder runs on its own thread and hands each compressed frame to a sink, which in Ferrous is
//! an FFmpeg process that only muxes (`-c:v copy`). This is the path OBS takes: the picture never
//! visits system memory, and no raw frames go through a pipe.
//!
//! ## Static repeats: separate input and bitstream rings
//!
//! A static scene must not copy the NV12 picture every tick. The NV12 inputs and the compressed
//! bitstreams are therefore two independent rings:
//!
//! * An **input** (a slot of the shared ring) holds a converted picture. A new frame reads the slot
//!   the group converted, and only when no outstanding submission of this session uses it. A repeat
//!   submits the *same* slot again while earlier submissions using it are still in flight. That is
//!   safe because the slot is read-only from the moment the group publishes it: no later frame
//!   writes it until every session's cursor has passed it and every submission using it has been
//!   collected (see the lifetime protocol in [`crate::fabric`]). Every submission is a read of the
//!   same immutable NV12 image.
//! * A **bitstream** belongs to one submission, not to an input. It is reused only after the packet
//!   it holds has been locked, delivered to the sink and unlocked, so a repeat can never overwrite a
//!   packet that has not been collected. There are as many bitstream buffers as inputs; the
//!   submission ring keeps `outstanding < bitstreams`, which is what guarantees the slot is free.
//!
//! The result is one packet per tick on a static scene with zero NV12 copies, and the normal
//! one-input-per-frame path on a moving scene. [`Stats::copies`] stays zero on both; it exists so a
//! regression that reintroduces a copy is visible.
//!
//! ## Async submission (`enableEncodeAsync`) — protocol, deliberately not enabled yet
//!
//! Today `enableEncodeAsync = 0`. With look-ahead NVENC may still hold a picture when the call
//! returns `NEED_MORE_INPUT`, so both rings below release entries only after the packet has been
//! collected (or, for an input reused by repeats, after every submission using it was collected).
//! Turning async on is a P0-3 follow-up, not a flag flip. The exact protocol, and the call sites it
//! touches, are:
//!
//! 1. **One event per in-flight submission.** After `nvEncInitializeEncoder`, create an auto-reset
//!    Win32 event (`CreateEventW`, manual-reset = false) per bitstream slot and register each with
//!    `nvEncRegisterAsyncEvent`. Keep the handle in the submission/bitstream ring entry; unregister
//!    with `nvEncUnregisterAsyncEvent` in `Worker::drop` *before* destroying the session, and close
//!    the handles after the session is gone.
//! 2. **Input lifetime.** With async, the call returns before the GPU has read the input. An input
//!    surface (the NV12 texture and its mapped `NV_ENC_INPUT_PTR`) may not be written again, mapped,
//!    unmapped or re-encoded until the completion event of every `nvEncEncodePicture` call that used
//!    it has been signalled. Look-ahead makes this longer than the call itself: NVENC documents
//!    that inputs must stay available until *encode completion*, not until the call returns.
//!    Repeats already obey the immutable half of this (the input is never written while referenced);
//!    async would additionally have to wait for all of an input's events before unmapping it.
//!    `Submissions::input_refs` is the count that wait would use. The wait is on the encoder thread
//!    only; the render thread never waits.
//! 3. **Bitstream lifetime.** Pass the submission's event in `NV_ENC_PIC_PARAMS::completionEvent`;
//!    do not lock or destroy that bitstream before the event. `nvEncLockBitstream` already waits, so
//!    collection order can stay submission order (decode order) even if events fire out of order
//!    with B-frames. Do not assume completion order for `pts`/`dts`.
//! 4. **Fence handshake.** The existing D3D12→D3D11 contract does not change: the render thread
//!    signals `ready` after copying into a canvas slot, the conversion thread waits for it before
//!    `VideoProcessorBlt`, then signals `free` so the canvas slot can be reused. The canvas slot is
//!    free as soon as the video processor has read it; NVENC completion is irrelevant to it. The
//!    NV12 slot, by contrast, is free only when its reader count reaches zero.
//! 5. **Failure path.** A failed/aborted encode must still unregister its events and unmap its
//!    inputs; `Worker::drop` is the backstop but cannot know which events are in flight, so the
//!    flush path must wait for every submitted entry before dropping.
//!
//! Call sites that would need changes (all on the encoder thread unless noted):
//!
//! - `Submissions::plan_frame_on` / `plan_repeat` / `Submissions::collect_finish` — wait on an
//!   input's events before a frame reads it, and on every event of the last submission before
//!   unmapping it (step 2).
//! - `Worker::encode` / `Worker::collect_one` — pass `completionEvent`, keep the map until the
//!   event, then unmap (steps 2–3).
//! - `Worker::flush` / `Worker::drop` — wait for in-flight events, unregister (step 5).
//! - `GpuEncoder::begin` / `feed` — no change for async: they only hand out BGRA slots/values.
//!   Keeping them non-blocking is what keeps the render thread clean.
//! - `ferrous-render`: no change for async; the group boundary is the same.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence, ID3D12Resource};

use crate::fabric::{ConversionKey, Conversions, Cursor};
use crate::share::ConfigHash;
use crate::sys::*;
use crate::{
    check, struct_ver, tuning_name, Api, AppliedConfig, AppliedRate, Codec, Config, DriverLimits,
    Sink, Stats, PROFILE_H264_HIGH,
};

pub use crate::fabric::Pending;

/// Jobs the render thread may queue ahead of the encoder thread. Covers a frame plus the repeats
/// that fill a short gap without blocking rendering.
const JOB_QUEUE: usize = 8;
/// How long a session waits for the group's conversion of one frame before treating it as dropped.
/// Generous (the GPU can be busy), but finite so a failed conversion cannot wedge the flush.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

enum Job {
    /// The group converted frame `value` for `pts`; encode it (or repeat when it was dropped).
    Frame { value: u64, pts: u64 },
    /// No new picture this tick (a static scene): encode the previous one again.
    Repeat { pts: u64 },
    /// No new picture this tick on a link that holds its last frame: advance the timeline without
    /// touching the GPU or the encoder. The receiver keeps showing the picture it already has.
    Idle { pts: u64 },
}

/// Ticks to fill in before `pts`. A short gap means the render thread was briefly behind; a long
/// gap means the output was paused or held (a static Link holds its picture for seconds), and
/// filling it would burst a backlog of duplicate encodes.
fn catch_up(next: Option<u64>, pts: u64) -> Option<std::ops::Range<u64>> {
    const MAX_CATCH_UP: u64 = 8;
    next.filter(|n| pts.saturating_sub(*n) <= MAX_CATCH_UP)
        .map(|n| n..pts)
}

// SAFETY: D3D11 devices, textures and fences are free-threaded COM objects, but the raw NVENC
// handles in `Worker` are not `Send`. The worker is moved to its own thread whole and never shared.
struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}

/// The job loop half of a session, so the startup path can be tested without a GPU (E5).
///
/// The real implementation is [`SendBox<Worker>`]; the test one only records the jobs it receives,
/// which is enough to prove that the gate opens before the loop starts and that nothing is handed
/// over while the "open" is still running.
trait SessionWorker {
    fn run(self, rx: Receiver<Job>);
}

impl SessionWorker for SendBox<Worker> {
    fn run(self, rx: Receiver<Job>) {
        let SendBox(mut worker) = self;
        worker.run(rx);
    }
}

/// Starts the encoder thread and runs `open` **on it**, opening the gate when it succeeds (E5).
///
/// The caller (the thread that attached the output) only gets the thread handle: it never waits for
/// the open, which is what lets the render thread keep composing while a session comes up. `open`
/// failing sets [`Stats::failed`] with its message, so the output's start can report the cause
/// (including the NVENC session limit) instead of a session that never produces a picture.
fn spawn_session<W, F>(
    stats: Arc<Stats>,
    rx: Receiver<Job>,
    open: F,
) -> std::io::Result<JoinHandle<()>>
where
    W: SessionWorker + 'static,
    F: FnOnce() -> anyhow::Result<W> + Send + 'static,
{
    std::thread::Builder::new()
        .name("gpu-encoder".into())
        .spawn(move || match open() {
            Ok(worker) => {
                // Open before the loop, so the frame the render thread hands over next is accepted
                // and encoded: the first picture after this store is the session's first picture.
                stats.opened.store(true, Ordering::Relaxed);
                worker.run(rx);
            }
            Err(e) => stats.fail(e),
        })
}

/// What the once-per-session log line reports, and when it is fired.
///
/// Built at session open (so the clock includes the NVENC session, its bitstream buffers and the
/// worker thread) and logged by the encoder thread when the first real packet is collected. Only
/// the worker owns it, so a session logs exactly once; nothing is logged per frame.
struct SessionReport {
    /// Encoding identity (see [`crate::share::ConfigHash`]): the same settings are the same session.
    hash: ConfigHash,
    /// Id of the conversion group (ring) the session reads, shared by every session of the group.
    group: u64,
    /// `record` / `live` / `custom`, derived from the knobs that were applied.
    profile: &'static str,
    /// Rate control, preset, GOP cadence and the latency knobs, in one line.
    settings: String,
    opened: Instant,
    logged: bool,
}

impl SessionReport {
    fn first_packet(&mut self) {
        if self.logged {
            return;
        }
        self.logged = true;
        log::info!(
            "GPU encoder session {} (group {:#x}, profile {}): first packet after {:.1} ms; {}",
            self.hash,
            self.group,
            self.profile,
            self.opened.elapsed().as_secs_f64() * 1000.0,
            self.settings
        );
    }
}

/// The render thread's half: owns this session's place in the shared ring and decides when to feed
/// it. The NV12 conversion itself belongs to the group ([`Conversions`]).
pub struct GpuEncoder {
    /// The group's shared conversion ring (private to this encoder for the single-session path).
    ring: Arc<Conversions>,
    /// Highest pts sent to the encoder thread.
    sent_pts: Option<u64>,
    /// A link that holds its last picture when the canvas is unchanged, instead of re-encoding it.
    hold_static: bool,
    /// Set by [`GpuEncoder::force_keyframe`]: make the next encoded picture an IDR.
    force_key: Arc<AtomicBool>,
    tx: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    pub stats: Arc<Stats>,
    pub config: Config,
}

impl GpuEncoder {
    /// Opens a private conversion ring for one session and starts its encoder thread.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new(
        d3d12: &ID3D12Device,
        config: Config,
        sink: Sink,
        hold_static: bool,
    ) -> anyhow::Result<Self> {
        let key = ConversionKey::nv12(config.input, config.output);
        let ring = Conversions::new(d3d12, key, config.fps, config.input_pool_size())?;
        Self::new_on_ring(ring, config, sink, hold_static)
    }

    /// Opens the NVENC session on a group's existing ring: the session registers the ring's NV12
    /// textures instead of allocating (or converting) its own.
    ///
    /// The ring must be for this config's input/output size and colour; the group's key check has
    /// already established that, and this asserts it again.
    ///
    /// **The session itself opens on the encoder thread** (E5). This call wires the queue, the
    /// startup gate ([`Stats::opened`]) and the worker, and returns: the render thread can start
    /// handing it pictures at once, and gets "not ready" (a discarded frame, repeated) until the
    /// session is up. See `Worker::open` for what moved off the caller's thread.
    pub fn new_on_ring(
        ring: Arc<Conversions>,
        config: Config,
        sink: Sink,
        hold_static: bool,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            ring.key() == ConversionKey::nv12(config.input, config.output),
            "the conversion ring is for another size or colour space"
        );
        let stats = Arc::new(Stats::default());
        let force_key = Arc::new(AtomicBool::new(false));
        let (tx, rx) = crossbeam_channel::bounded::<Job>(JOB_QUEUE);
        let (worker_ring, worker_config, worker_force, worker_stats) = (
            Arc::clone(&ring),
            config.clone(),
            force_key.clone(),
            Arc::clone(&stats),
        );
        let thread = spawn_session(Arc::clone(&stats), rx, move || {
            Worker::open(worker_ring, worker_config, sink, worker_force, worker_stats).map(SendBox)
        })?;
        Ok(Self {
            ring,
            sent_pts: None,
            hold_static,
            force_key,
            tx: Some(tx),
            thread: Some(thread),
            stats,
            config,
        })
    }

    /// The group's conversion ring (shared with the other sessions of the group).
    pub fn ring(&self) -> &Arc<Conversions> {
        &self.ring
    }

    /// The shared BGRA slot textures, for the renderer to wrap and copy into.
    pub fn slot_resources(&self) -> Vec<ID3D12Resource> {
        self.ring.bg_resources()
    }

    /// The fence the renderer's queue must signal (with [`Pending::value`]) after its copy.
    pub fn ready_fence(&self) -> ID3D12Fence {
        self.ring.ready_fence()
    }

    /// False once the encoder thread has stopped (the output ended or encoding failed).
    pub fn is_alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Waits until the session is open (or failed), for the output's start thread — never the
    /// render thread. See [`Stats::opened`] for why the open is not part of attaching the output.
    pub fn wait_open(&self, bound: Duration) -> anyhow::Result<()> {
        crate::wait_open(&self.stats, bound)
    }

    /// The BGRA slot to copy this frame into, or `None` when the group's converter is behind (the
    /// frame is left out and repeated instead).
    pub fn begin(&mut self) -> Option<Pending> {
        if !self.is_alive() {
            return None;
        }
        // E5: a session that is still opening refuses the frame; the compositor repeats the last
        // picture, so a cold session never shows up as a stalled preview.
        if !self.stats.accepts_frames() {
            return None;
        }
        let pending = self.ring.begin();
        if pending.is_none() {
            self.stats.skipped.fetch_add(1, Ordering::Relaxed);
        }
        pending
    }

    /// The copy for `p` has been submitted (with the ready fence signalled after it): tell this
    /// session to encode the converted frame, and only queue the group's conversion once it has
    /// accepted the job.
    ///
    /// Returns whether the frame was accepted. A refused frame (the job queue was full, or the
    /// encoder is stopping) is **not** converted: publishing a value no session will acquire pins
    /// its NV12 slot for the life of the ring (see [`Conversions::discard`]).
    pub fn submitted(&mut self, p: Pending, pts: u64) -> bool {
        if !self.stats.accepts_frames() {
            self.ring.discard(p);
            return false;
        }
        let accepted = self.send(Job::Frame {
            value: p.value,
            pts,
        });
        if accepted {
            self.ring.convert(p, pts);
        } else {
            self.ring.discard(p);
        }
        accepted
    }

    /// Feed a frame the group's conversion was queued for (the render thread gives every session
    /// the same value, then converts once if all of them accepted it).
    ///
    /// Returns whether this session accepted it. The render thread converts only when every live
    /// session of the group returned `true`; otherwise it discards the frame (see
    /// [`Conversions::discard`]).
    pub fn feed(&mut self, value: u64, pts: u64) -> bool {
        if !self.stats.accepts_frames() {
            return false;
        }
        self.send(Job::Frame { value, pts })
    }

    /// Called once per output frame after the program picture was produced: if no new frame was
    /// sent for `pts` (a static scene, or the encoder was behind), the previous one is encoded again,
    /// so the video stays exactly one frame per tick and in step with the audio.
    ///
    /// A link that holds static frames instead sends an `Job::Idle`: the receiver keeps the last
    /// picture and the GPU does nothing.
    pub fn tick(&mut self, pts: u64) {
        if !self.stats.accepts_frames() {
            // Still opening: there is no previous picture to repeat and the timeline has not
            // started. Nothing is sent, nothing is counted as skipped.
            return;
        }
        if self.sent_pts.is_some_and(|s| s < pts) {
            // A refused repeat is not lost: `sent_pts` stays put, so the next tick retries with a
            // later `pts` and the worker's catch-up fills the gap (one packet per tick either way).
            let _ = if self.hold_static {
                self.send(Job::Idle { pts })
            } else {
                self.send(Job::Repeat { pts })
            };
        }
    }

    /// Makes the next encoded picture an IDR (a new receiver can start there).
    pub fn force_keyframe(&self) {
        self.force_key.store(true, Ordering::Relaxed);
    }

    /// Asks the encoder thread to flush and finish, without waiting for it.
    ///
    /// Closing the job channel is what makes the worker leave its loop and flush NVENC. The thread
    /// is joined by [`GpuEncoder::shutdown`] (or by `Drop`); this method is the non-blocking half
    /// used when the last shared consumer detaches.
    pub fn stop_async(&mut self) {
        self.tx = None;
    }

    /// Stops and joins the encoder thread, flushing whatever NVENC still holds.
    pub fn shutdown(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // The session's ring cursor and its depth claim are released by `Worker`'s drop, on the
        // thread that held them (E9).
    }

    /// Whether this encoder holds its last picture on unchanged frames (see `Job::Idle`).
    pub fn hold_static(&self) -> bool {
        self.hold_static
    }

    /// Queues `job` without blocking. Returns whether the encoder thread took it: `false` when the
    /// bounded queue is full or the encoder has stopped.
    fn send(&mut self, job: Job) -> bool {
        let pts = match &job {
            Job::Frame { pts, .. } | Job::Repeat { pts } | Job::Idle { pts } => *pts,
        };
        let Some(tx) = &self.tx else { return false };
        match tx.try_send(job) {
            Ok(()) => {
                self.sent_pts = Some(pts);
                true
            }
            // Shouldn't happen (slots gate the frames), but a full queue must not block rendering.
            // The caller learns about it so a refused *frame* is never converted (F1).
            Err(TrySendError::Full(_)) => {
                self.stats.skipped.fetch_add(1, Ordering::Relaxed);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }
}

impl Drop for GpuEncoder {
    fn drop(&mut self) {
        // Closing the channel lets the thread flush the encoder and end. If it is still opening,
        // this waits for that open — a stop during a start, which already waited for the session.
        self.shutdown();
    }
}

/// An NVENC session that owns its API handle (unlike [`crate::Session`], which borrows it).
struct Session {
    api: Arc<Api>,
    enc: *mut c_void,
}

impl Session {
    unsafe fn open(api: Arc<Api>, device: *mut c_void) -> anyhow::Result<Self> {
        let mut p: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
        p.version = struct_ver(1);
        p.deviceType = _NV_ENC_DEVICE_TYPE_NV_ENC_DEVICE_TYPE_DIRECTX;
        p.device = device;
        p.apiVersion = NVENCAPI_VERSION;
        let mut enc = std::ptr::null_mut();
        let open = api
            .f
            .nvEncOpenEncodeSessionEx
            .ok_or_else(|| anyhow::anyhow!("NVENC: no open-session entry"))?;
        let status = open(&mut p, &mut enc);
        if status != _NVENCSTATUS_NV_ENC_SUCCESS {
            return Err(open_session_error(status));
        }
        Ok(Self { api, enc })
    }

    /// An encoder capability for `codec` (0 when it can't be read).
    unsafe fn cap(&self, codec: GUID, cap: NV_ENC_CAPS) -> i32 {
        self.cap_opt(codec, cap).unwrap_or(0)
    }

    /// An encoder capability, or `None` when this driver/GPU cannot answer (E11: the difference
    /// matters, because an answered 0 means "this codec supports none" while `None` must not
    /// silently lower a setting).
    unsafe fn cap_opt(&self, codec: GUID, cap: NV_ENC_CAPS) -> Option<i32> {
        let get = self.api.f.nvEncGetEncodeCaps?;
        let mut param: NV_ENC_CAPS_PARAM = std::mem::zeroed();
        param.version = struct_ver(1);
        param.capsToQuery = cap;
        let mut value: i32 = 0;
        check("capability", get(self.enc, codec, &mut param, &mut value))
            .ok()
            .map(|()| value)
    }

    unsafe fn initialize(
        self,
        cfg: &Config,
        lookahead: u16,
        bframes: u32,
    ) -> anyhow::Result<(Self, AppliedConfig)> {
        let f = &self.api.f;
        let codec = cfg.codec.guid();
        // Clamped to 1–7 so the GUID matches what `AppliedConfig` reports (out-of-range → p5).
        let preset = preset_guid(cfg.preset.clamp(1, 7));
        // Tuning decides how much motion work the encoder does up front. HIGH_QUALITY is the shipped
        // default; LOW_LATENCY/ULTRA_LOW_LATENCY are the single-PC levers and are env-selectable for
        // measurement (`FERROUS_NVENC_TUNING=lowlatency|ultralowlatency`).
        let tuning = match tuning_name() {
            "lowlatency" => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_LOW_LATENCY,
            "ultralowlatency" => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            _ => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY,
        };
        // What the driver can lower (E11). Both answers are only trusted when the query succeeds:
        // `None` means "do not clamp", never "0 B-frames".
        let max_bframes = self
            .cap_opt(codec, _NV_ENC_CAPS_NV_ENC_CAPS_NUM_MAX_BFRAMES)
            .map(|v| v.max(0) as u32);
        let lookahead_supported = self
            .cap_opt(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_LOOKAHEAD)
            .is_none_or(|v| v != 0);
        // 10-bit internal precision for AV1, only where the driver confirms it (NVENC's
        // SUPPORT_10BIT_ENCODE). An unsupported request fails initialise, so an unanswered query
        // never raises it: this knob only ever adds quality, and only when the GPU says it can.
        let ten_bit_encode = self
            .cap_opt(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_10BIT_ENCODE)
            .is_some_and(|v| v != 0);
        // The same first pass FFmpeg's NVENC options pick. Test-only switch so the cost can be
        // measured: `FERROUS_NVENC_MULTIPASS=0`.
        let multipass =
            cfg.multipass && !std::env::var("FERROUS_NVENC_MULTIPASS").is_ok_and(|v| v == "0");
        // One struct holds every value this session will hand NVENC, after the driver's limits.
        // The code below fills the NVENC structs from it, so the session line, the tests and the
        // driver cannot disagree about what was applied.
        let applied = AppliedConfig::from_config(
            cfg,
            lookahead,
            bframes,
            multipass,
            DriverLimits {
                max_bframes,
                lookahead: lookahead_supported,
                ten_bit_encode,
            },
            tuning_name(),
        );
        log::debug!(
            "NVENC caps for {:?}: max B-frames {:?}, look-ahead {}, 10-bit encode {}",
            cfg.codec,
            max_bframes,
            lookahead_supported,
            ten_bit_encode
        );
        let mut pc: NV_ENC_PRESET_CONFIG = std::mem::zeroed();
        pc.version = struct_ver(5) | (1 << 31);
        pc.presetCfg.version = struct_ver(9) | (1 << 31);
        let get = f
            .nvEncGetEncodePresetConfigEx
            .ok_or_else(|| anyhow::anyhow!("no preset query"))?;
        check(
            "preset config",
            get(self.enc, codec, preset, tuning, &mut pc),
        )?;
        let mut c = pc.presetCfg;
        let gop = applied.gop_frames;
        c.gopLength = gop;
        // B-frames: frames come out in decode order, so each packet carries its own pts/dts.
        c.frameIntervalP = applied.bframes as i32 + 1;
        let rc = &mut c.rcParams;
        match applied.rate {
            AppliedRate::Cbr {
                average_bps,
                max_bps,
                vbv_bits,
                initial_bits,
            } => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CBR;
                rc.averageBitRate = average_bps;
                rc.maxBitRate = max_bps;
                rc.vbvBufferSize = vbv_bits;
                rc.vbvInitialDelay = initial_bits;
            }
            AppliedRate::Vbr {
                average_bps,
                max_bps,
                vbv_bits,
            } => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_VBR;
                rc.averageBitRate = average_bps;
                rc.maxBitRate = max_bps;
                rc.vbvBufferSize = vbv_bits;
            }
            AppliedRate::Quality { cq } => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_VBR;
                rc.averageBitRate = 0;
                rc.maxBitRate = 0;
                rc.targetQuality = cq;
            }
            AppliedRate::Cqp { qp } => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CONSTQP;
                let qp = u32::from(qp);
                rc.constQP = NV_ENC_QP {
                    qpInterP: qp,
                    qpInterB: qp,
                    qpIntra: qp,
                };
            }
        }
        rc.set_enableAQ(1);
        if applied.lookahead > 0 {
            rc.set_enableLookahead(1);
            rc.lookaheadDepth = applied.lookahead;
            rc.set_enableTemporalAQ(1);
        } else {
            // A preset can bring look-ahead of its own. The pool is sized for what was asked, so a
            // driver that holds pictures back for it would leave none to collect.
            if rc.enableLookahead() != 0 {
                log::info!(
                    "GPU encoder: this preset looks {} picture(s) ahead by itself; turned off",
                    rc.lookaheadDepth
                );
            }
            rc.set_enableLookahead(0);
            rc.lookaheadDepth = 0;
            if applied.bframes == 0 {
                rc.set_zeroReorderDelay(1);
            }
        }
        rc.multiPass = if !applied.multipass {
            _NV_ENC_MULTI_PASS_NV_ENC_MULTI_PASS_DISABLED
        } else if applied.preset >= 6 {
            _NV_ENC_MULTI_PASS_NV_ENC_TWO_PASS_FULL_RESOLUTION
        } else {
            _NV_ENC_MULTI_PASS_NV_ENC_TWO_PASS_QUARTER_RESOLUTION
        };
        // B-frames as references (FFmpeg's `-b_ref_mode middle`, which Ferrous asks for with HEVC and two or
        // more B-frames), when this GPU supports it: bit 1 of the capability is "middle".
        // Only where the caller asks (recordings): on a real TikTok stream (HEVC, 3 B-frames) the picture froze
        // while the sound carried on, and with B-frames at 0 it moved, so live streams keep it off until that is
        // understood. FERROUS_NVENC_BREF forces it on for every output, to test.
        let b_ref = (cfg.b_ref || std::env::var_os("FERROUS_NVENC_BREF").is_some())
            && cfg.codec == Codec::Hevc
            && applied.bframes >= 2
            && self.cap(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_BFRAME_REF_MODE) & 2 != 0;
        // BT.709, limited range, signalled in the stream so players show the right colours.
        match cfg.codec {
            Codec::H264 => {
                // High profile, set explicitly. With `profileGUID` left unset NVENC picks its own
                // default: measured on this driver (RTX 4070 Ti SUPER, 621.01) it was already High,
                // but FFmpeg's own default flipped Main→High in libavcodec 63, so unset defaults vary.
                // Setting it makes the bitstream deterministic, and High is what the FFmpeg path
                // asks for (`-profile:v high`); NVIDIA cites up to 16 % BD-rate savings vs Main.
                c.profileGUID = PROFILE_H264_HIGH;
                let h = &mut c.encodeCodecConfig.h264Config;
                h.idrPeriod = gop;
                h.set_repeatSPSPPS(1);
                vui709(&mut h.h264VUIParameters);
            }
            Codec::Hevc => {
                let h = &mut c.encodeCodecConfig.hevcConfig;
                h.idrPeriod = gop;
                h.set_repeatSPSPPS(1);
                if b_ref {
                    h.useBFramesAsRef = _NV_ENC_BFRAME_REF_MODE_NV_ENC_BFRAME_REF_MODE_MIDDLE;
                }
                vui709(&mut h.hevcVUIParameters);
            }
            Codec::Av1 => {
                let a = &mut c.encodeCodecConfig.av1Config;
                a.idrPeriod = gop;
                a.set_repeatSeqHdr(1);
                a.colorPrimaries = _NV_ENC_VUI_COLOR_PRIMARIES_NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                a.transferCharacteristics =
                    _NV_ENC_VUI_TRANSFER_CHARACTERISTIC_NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                a.matrixCoefficients = _NV_ENC_VUI_MATRIX_COEFFS_NV_ENC_VUI_MATRIX_COEFFS_BT709;
                a.colorRange = 0;
                if applied.av1_10bit_internal {
                    // 10-bit internal precision for the 8-bit NV12 input: less banding, better
                    // compression. Exactly what FFmpeg's `-highbitdepth 1` sets (input 8, output
                    // 10); NVENC does the 8-to-10 conversion inside the encoder.
                    a.inputBitDepth = _NV_ENC_BIT_DEPTH_NV_ENC_BIT_DEPTH_8;
                    a.outputBitDepth = _NV_ENC_BIT_DEPTH_NV_ENC_BIT_DEPTH_10;
                }
            }
        }
        let (w, h) = applied.output;
        let mut init: NV_ENC_INITIALIZE_PARAMS = std::mem::zeroed();
        init.version = struct_ver(7) | (1 << 31);
        init.encodeGUID = codec;
        init.presetGUID = preset;
        init.encodeWidth = w;
        init.encodeHeight = h;
        init.darWidth = w;
        init.darHeight = h;
        init.maxEncodeWidth = w;
        init.maxEncodeHeight = h;
        init.frameRateNum = applied.fps;
        init.frameRateDen = 1;
        // Not enabled: see "Async submission" in the module docs for the event-per-buffer protocol
        // and the call sites it changes. Flipping this without that protocol corrupts output.
        init.enableEncodeAsync = 0;
        init.enablePTD = 1;
        init.encodeConfig = &mut c;
        init.tuningInfo = tuning;
        let initialize = f
            .nvEncInitializeEncoder
            .ok_or_else(|| anyhow::anyhow!("no initialise entry"))?;
        check("initialise", initialize(self.enc, &mut init))
            .map_err(|e| anyhow::anyhow!("{e}: {}", self.last_error()))?;
        if applied.bframes_limited_from.is_some() || applied.lookahead_limited_off {
            // The driver took less than the settings asked for: say so once, with the applied value.
            log::info!(
                "GPU encoder: the driver lowered the requested settings; applied: {}",
                applied.describe()
            );
        }
        Ok((self, applied))
    }

    fn last_error(&self) -> String {
        let Some(f) = self.api.f.nvEncGetLastErrorString else {
            return String::new();
        };
        // SAFETY: returns a NUL-terminated string owned by the session (or null).
        unsafe {
            let p = f(self.enc);
            if p.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    unsafe fn register(&self, texture: *mut c_void, w: u32, h: u32) -> anyhow::Result<*mut c_void> {
        let mut r: NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
        r.version = struct_ver(5);
        r.resourceType = _NV_ENC_INPUT_RESOURCE_TYPE_NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
        r.width = w;
        r.height = h;
        r.resourceToRegister = texture;
        r.bufferFormat = _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12;
        r.bufferUsage = _NV_ENC_BUFFER_USAGE_NV_ENC_INPUT_IMAGE;
        let f = self
            .api
            .f
            .nvEncRegisterResource
            .ok_or_else(|| anyhow::anyhow!("no register entry"))?;
        check("register texture", f(self.enc, &mut r))?;
        Ok(r.registeredResource)
    }

    unsafe fn bitstream_buffer(&self) -> anyhow::Result<*mut c_void> {
        let mut b: NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
        b.version = struct_ver(1);
        let f = self
            .api
            .f
            .nvEncCreateBitstreamBuffer
            .ok_or_else(|| anyhow::anyhow!("no bitstream entry"))?;
        check("bitstream buffer", f(self.enc, &mut b))?;
        Ok(b.bitstreamBuffer)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(destroy) = self.api.f.nvEncDestroyEncoder {
            // SAFETY: destroyed once, after every resource of the session was released.
            unsafe { destroy(self.enc) };
        }
    }
}

/// Maps a failed `nvEncOpenEncodeSessionEx` to an error that says what the user can do about it.
///
/// The driver returns `NV_ENC_ERR_OUT_OF_MEMORY` (status 10) both when GPU memory is exhausted and
/// when the **concurrent-session limit** is reached — a licensing limit on consumer GPUs (8 on
/// current drivers, 2–3 on older ones). Opening a session is the only call that hits the session
/// limit, so a status 10 here is reported as that (with memory as the alternative) and carries
/// [`SESSION_LIMIT_HINT`], which is what the engine's "do not retry" decision and the user message
/// key on. `NV_ENC_ERR_UNSUPPORTED_DEVICE`/`INVALID_DEVICE`/`NO_ENCODE_DEVICE` stay separate: those
/// are "this GPU cannot encode", a different fix.
fn open_session_error(status: NVENCSTATUS) -> anyhow::Error {
    use crate::{SESSION_LIMIT_HINT, SESSION_LIMIT_MARKER};
    match status {
        _NVENCSTATUS_NV_ENC_ERR_OUT_OF_MEMORY => anyhow::anyhow!(
            "NVENC open session failed (status {status}, NV_ENC_ERR_OUT_OF_MEMORY): {SESSION_LIMIT_MARKER} \
             - {SESSION_LIMIT_HINT}"
        ),
        _NVENCSTATUS_NV_ENC_ERR_UNSUPPORTED_DEVICE
        | _NVENCSTATUS_NV_ENC_ERR_INVALID_DEVICE
        | _NVENCSTATUS_NV_ENC_ERR_INVALID_ENCODERDEVICE
        | _NVENCSTATUS_NV_ENC_ERR_NO_ENCODE_DEVICE => anyhow::anyhow!(
            "NVENC open session failed (status {status}): this GPU cannot open an encode session \
             (unsupported or invalid device, or no encoder at all)"
        ),
        _ => anyhow::anyhow!("NVENC open session failed (status {status})"),
    }
}

fn vui709(v: &mut NV_ENC_CONFIG_H264_VUI_PARAMETERS) {
    v.videoSignalTypePresentFlag = 1;
    v.videoFormat = _NV_ENC_VUI_VIDEO_FORMAT_NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
    v.videoFullRangeFlag = 0;
    v.colourDescriptionPresentFlag = 1;
    v.colourPrimaries = _NV_ENC_VUI_COLOR_PRIMARIES_NV_ENC_VUI_COLOR_PRIMARIES_BT709;
    v.transferCharacteristics =
        _NV_ENC_VUI_TRANSFER_CHARACTERISTIC_NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
    v.colourMatrix = _NV_ENC_VUI_MATRIX_COEFFS_NV_ENC_VUI_MATRIX_COEFFS_BT709;
}

fn preset_guid(p: u8) -> GUID {
    let g = |d1: u32, d2: u16, d3: u16, d4: [u8; 8]| GUID {
        Data1: d1 as _,
        Data2: d2,
        Data3: d3,
        Data4: d4,
    };
    match p {
        1 => g(
            0xfc0a8d3e,
            0x45f8,
            0x4cf8,
            [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
        ),
        2 => g(
            0xf581cfb8,
            0x88d6,
            0x4381,
            [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab],
        ),
        3 => g(
            0x36850110,
            0x3a07,
            0x441f,
            [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6],
        ),
        4 => g(
            0x90a7b826,
            0xdf06,
            0x4862,
            [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81],
        ),
        6 => g(
            0x8e75c279,
            0x6299,
            0x4ab6,
            [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5],
        ),
        7 => g(
            0x84848c12,
            0x6f71,
            0x4c13,
            [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74],
        ),
        _ => g(
            0x21c6e6b4,
            0x297a,
            0x4cba,
            [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3],
        ), // p5
    }
}

/// One NVENC input: a slot of the group's shared NV12 ring, registered by this session.
struct NvInput {
    /// Keeps the shared texture alive for as long as the registration points at it.
    _tex: ID3D11Texture2D,
    registered: *mut c_void,
    mapped: *mut c_void,
    buffer_format: NV_ENC_BUFFER_FORMAT,
    /// The ring's layout generation this input was opened at (E9). A freed slot re-created at the
    /// same index is a different texture, so an input whose generation is stale is replaced before
    /// it is used again.
    generation: u64,
}

/// What the encoder thread should do for one tick.
///
/// The distinction is the whole point of P1-2: a repeat encodes the input that already holds the
/// picture and never copies it into another input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plan {
    /// A new picture: read `input` (the slot the group converted), then encode it.
    Convert { input: usize, bitstream: usize },
    /// The same picture again: encode `input` unchanged, with no NV12 copy.
    ReEncode { input: usize, bitstream: usize },
}

/// The most pictures a session keeps on their way: NVENC's deepest look-ahead and then some.
const MAX_SLOTS: usize = 40;

/// Ring slots added when the card is too busy to convert in time.
const SLACK: usize = 3;

/// The input and bitstream rings, with the lifetime rules that keep them safe.
///
/// This is deliberately hardware-free so the rules can be tested without an NVIDIA GPU.
struct Submissions {
    /// Outstanding submissions that use each ring slot. The shared ring tracks the same thing
    /// globally; this is the session's own view (it decides when to unmap its NVENC input).
    input_refs: Vec<u32>,
    /// Input used by the in-flight submission whose bitstream slot this is.
    in_flight_inputs: Vec<usize>,
    /// Submissions made and packets collected. These are also the counts `pts`/`dts` use.
    submitted: u64,
    collected: u64,
    /// Submissions the driver has everything it needs for: only the packets before this one may be
    /// asked for. Asking for one it still holds back is an error that ends the session.
    ready: u64,
    /// Slot holding the most recent picture; repeats re-submit this one unchanged.
    last_input: Option<usize>,
}

/// One packet whose bitstream still has to be collected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CollectStep {
    input: usize,
    bitstream: usize,
}

impl Submissions {
    fn new(slots: usize) -> Self {
        assert!(slots > 0, "an encoder needs at least one NV12 input");
        Self {
            input_refs: vec![0; slots],
            in_flight_inputs: vec![usize::MAX; slots],
            submitted: 0,
            collected: 0,
            ready: 0,
            last_input: None,
        }
    }

    /// The group's ring may grow when a session with a deeper pipeline joins.
    fn ensure_inputs(&mut self, slots: usize) {
        if self.input_refs.len() < slots {
            self.input_refs.resize(slots, 0);
        }
    }

    /// There is a bitstream slot whose previous packet has been collected.
    fn has_room(&self) -> bool {
        self.submitted - self.collected < self.in_flight_inputs.len() as u64
    }

    /// Pictures submitted but not yet collected: exactly the work an end-of-stream flush has left.
    fn pending(&self) -> u64 {
        self.submitted - self.collected
    }

    /// The driver took the newest picture and needs no more: everything submitted can be collected.
    fn all_ready(&mut self) {
        self.ready = self.submitted;
    }

    /// The oldest packet may be asked for.
    fn can_collect(&self) -> bool {
        self.collected < self.ready
    }

    /// More bitstream slots while packets are outstanding. Slots are used in turn, so the
    /// outstanding ones move; returns `(from, to)` for each.
    fn grow(&mut self, slots: usize) -> Vec<(usize, usize)> {
        let old = self.in_flight_inputs.len();
        if slots <= old {
            return Vec::new();
        }
        let mut inputs = vec![usize::MAX; slots];
        let mut moves = Vec::new();
        for n in self.collected..self.submitted {
            let (from, to) = ((n % old as u64) as usize, (n % slots as u64) as usize);
            inputs[to] = self.in_flight_inputs[from];
            moves.push((from, to));
        }
        self.in_flight_inputs = inputs;
        self.ensure_inputs(slots);
        moves
    }

    fn has_pending(&self) -> bool {
        self.pending() > 0
    }

    /// Plan a new picture in the slot the group converted for this frame.
    fn plan_frame_on(&mut self, input: usize) -> Option<Plan> {
        if !self.has_room() {
            return None;
        }
        debug_assert!(input < self.input_refs.len());
        Some(self.plan(input, true))
    }

    /// Plan the same picture again. The input may still be referenced by earlier submissions; it is
    /// never written while they are in flight, so re-reading it cannot race.
    fn plan_repeat(&mut self) -> Option<Plan> {
        if !self.has_room() {
            return None;
        }
        let input = self.last_input?;
        Some(self.plan(input, false))
    }

    fn plan(&mut self, input: usize, convert: bool) -> Plan {
        let bitstream = (self.submitted % self.in_flight_inputs.len() as u64) as usize;
        debug_assert_eq!(
            self.in_flight_inputs[bitstream],
            usize::MAX,
            "bitstream slot reused while its packet was uncollected"
        );
        if convert {
            debug_assert_eq!(
                self.input_refs[input], 0,
                "a frame was written into a slot this session still reads"
            );
        }
        self.in_flight_inputs[bitstream] = input;
        self.input_refs[input] += 1;
        self.submitted += 1;
        self.last_input = Some(input);
        if convert {
            Plan::Convert { input, bitstream }
        } else {
            Plan::ReEncode { input, bitstream }
        }
    }

    /// The oldest submission, whose bitstream is at the collection cursor. Its input stays mapped
    /// until `collect_finish`, because NVENC may still be reading it.
    fn collect_start(&self) -> Option<CollectStep> {
        if !self.has_pending() {
            return None;
        }
        let bitstream = (self.collected % self.in_flight_inputs.len() as u64) as usize;
        Some(CollectStep {
            input: self.in_flight_inputs[bitstream],
            bitstream,
        })
    }

    /// Finish a collection; `true` means this was the last submission using the input, so it can be
    /// unmapped (and is safe to write on a later frame).
    fn collect_finish(&mut self, step: CollectStep) -> bool {
        debug_assert_eq!(
            step.bitstream,
            (self.collected % self.in_flight_inputs.len() as u64) as usize
        );
        debug_assert_eq!(self.in_flight_inputs[step.bitstream], step.input);
        self.in_flight_inputs[step.bitstream] = usize::MAX;
        self.input_refs[step.input] -= 1;
        self.collected += 1;
        self.input_refs[step.input] == 0
    }
}

/// The encoder thread's half.
struct Worker {
    enc: Session,
    /// The group's shared ring: slots, conversion fence and reader bookkeeping.
    ring: Arc<Conversions>,
    /// This session's cursor in the ring (see the lifetime protocol in [`crate::fabric`]).
    cursor: Arc<Cursor>,
    /// Opens the ring's shared NV12 textures on this session's own device.
    device1: ID3D11Device1,
    /// Per-ring-slot NVENC registration for this session, filled lazily as the ring grows.
    inputs: Vec<Option<NvInput>>,
    /// One buffer per in-flight submission. A slot is reused only after its packet was collected.
    bitstreams: Vec<*mut c_void>,
    submissions: Submissions,
    /// Auto-reset event used to wait for the group's conversion fence.
    resolved_event: HANDLE,
    first: bool,
    /// Set by the render thread when the next picture must be an IDR.
    force_key: Arc<AtomicBool>,
    /// Input timestamp of the first picture: packet timestamps count from it.
    first_pts: Option<u64>,
    /// When each picture was taken, for the packets.
    clock: crate::capture_clock::CaptureClock,
    /// Real reorder depth (`frameIntervalP - 1`), i.e. how far decode order runs ahead of display
    /// order. `dts` is derived by holding decode order back by this much. Look-ahead delays when a
    /// packet appears but does not change this depth.
    output_delay: i64,
    /// The sink refused a packet: the output has stopped (a normal end, not an error).
    ended: bool,
    stats: Arc<Stats>,
    /// The once-per-session profile/latency line, logged when the first packet is collected.
    report: SessionReport,
    sink: Sink,
    output: (u32, u32),
    /// This session's depth claim on the shared ring (E9), released after the last unmap so a
    /// finished recording gives its spare slots back to the group.
    depth_claim: Option<u64>,
    /// Pictures dropped because the card did not get to them (see [`Worker::make_slack`]).
    dropped: u64,
    _api: Arc<Api>,
    /// The session's own D3D11 device and its immediate context (NVENC drives both).
    _device: ID3D11Device,
    _context: ID3D11DeviceContext,
    settle: Option<crate::settle::Source>,
}

impl Worker {
    /// Opens the encoder session for one output: the API handle, the session's own D3D11 device,
    /// the NVENC session and its initialisation, the bitstream buffers, the ring registration and
    /// the ring depth claim.
    ///
    /// **Runs on the encoder thread, never on the caller's** (E5): everything above can cost tens to
    /// hundreds of milliseconds on first use, and it used to run inline where a frame was being
    /// composed (a visible hitch when a user pressed Go Live). The caller gets a queue and a gate
    /// instead; the first picture is accepted once `stats.opened` is set, and a failure is recorded
    /// with [`Stats::fail`] so the output's start reports it (the canvas never shows it).
    fn open(
        ring: Arc<Conversions>,
        config: Config,
        sink: Sink,
        force_key: Arc<AtomicBool>,
        stats: Arc<Stats>,
    ) -> anyhow::Result<Self> {
        // The cold path in one number: API load, device, session, initialisation, bitstreams, ring
        // growth. Logged here (on the encoder thread) and, again, with the first packet.
        let opened = Instant::now();
        let api = Arc::new(Api::load()?);
        // Look-ahead is a depth now: 0 for live streams, 8 for recordings by default (see Config).
        // The old fixed depth was 20, which held 12 more pictures back at the cost of latency and
        // VRAM and did not buy a visible quality difference on the presets Ferrous ships.
        // The saw the settings asked for; what NVENC actually gets is `applied` (below), after the
        // product's clamps and the driver's limits (E11).
        let lookahead = config.lookahead_depth() as u16;
        let bframes = config.effective_bframes();
        // NVENC's D3D11 path is driven from one thread per device, so each session gets its own
        // device on the ring's adapter and opens the ring's NV12 textures through their shared
        // handles. That is what lets one conversion feed several sessions without sharing a device.
        let (device, context) = crate::fabric::create_device(ring.luid())?;
        let device1: ID3D11Device1 = device.cast()?;
        // SAFETY: the device is live for as long as the ring and the session.
        let (enc, applied) = unsafe {
            let session = Session::open(api.clone(), device.as_raw())?;
            session.initialize(&config, lookahead, bframes)?
        };
        // Everything below uses the *applied* values: the driver can lower B-frames or refuse
        // look-ahead, and the pool, the reorder depth and the log all follow what NVENC got.
        let pool = applied.pool();
        // The bitstreams belong to submissions, not inputs (see "Static repeats" in the module
        // docs). `pool` of them means at most `pool - 1` submissions in flight and the next
        // bitstream slot is always one whose packet has been collected.
        let mut bitstreams = Vec::with_capacity(pool);
        for _ in 0..pool {
            // SAFETY: the session is open and owns the buffer.
            bitstreams.push(unsafe { enc.bitstream_buffer() }?);
        }
        let submissions = Submissions::new(pool);
        let resolved_event = create_event()?;
        // The shared ring must be able to hold every picture this session may keep in flight. It is
        // a control-path growth (a new session joining), never per frame — and now it happens on the
        // encoder thread too, not under a composing frame. The claim is the ring's record of *why*
        // it needs this depth: the ring is as deep as the deepest live claim and shrinks back when
        // that session drops (E9).
        let depth_claim = ring.claim_depth(pool)?;
        let cursor = ring.join_cursor();
        let report = SessionReport {
            hash: ConfigHash::of(&config),
            group: ring.group_id(),
            profile: config.profile_label(),
            settings: applied.describe(),
            opened,
            logged: false,
        };
        log::info!(
            "GPU encoder: session opened in {:.1} ms on the encoder thread (the render thread did \
             not wait for it); {:?} {}x{} -> {}x{} at {} fps; {}; {} NV12 inputs ({} MiB), {} ring \
             slot(s) shared (group {:#x})",
            opened.elapsed().as_secs_f64() * 1000.0,
            config.codec,
            config.input.0,
            config.input.1,
            config.output.0,
            config.output.1,
            config.fps,
            applied.describe(),
            pool,
            (pool as u64 * u64::from(config.output.0) * u64::from(config.output.1) * 3 / 2)
                / (1024 * 1024),
            ring.depth(),
            ring.group_id()
        );
        // The latency line itself is logged by the worker when the first packet arrives: it carries
        // the measured first-packet time as well as the chosen settings. See `SessionReport`.
        Ok(Self {
            enc,
            ring,
            cursor,
            force_key,
            device1,
            inputs: Vec::new(),
            bitstreams,
            submissions,
            resolved_event,
            first: true,
            first_pts: None,
            clock: crate::capture_clock::CaptureClock::new(config.fps),
            output_delay: i64::from(applied.bframes),
            ended: false,
            stats,
            sink,
            report,
            output: config.output,
            depth_claim: Some(depth_claim),
            dropped: 0,
            _api: api,
            settle: crate::settle::Source::context(&device, &context, crate::settle::Level::All),
            _device: device,
            _context: context,
        })
    }

    fn run(&mut self, rx: Receiver<Job>) {
        self.run_jobs(rx);
        // Even on an error path, the ring must know this session will not read another slot.
        self.cursor.finish();
    }

    fn run_jobs(&mut self, rx: Receiver<Job>) {
        let mut next_pts: Option<u64> = None;
        for job in rx {
            let pts = match &job {
                Job::Frame { pts, .. } | Job::Repeat { pts } | Job::Idle { pts } => *pts,
            };
            // A held static frame: keep the timeline moving without encoding anything. A later real
            // frame starts a new run, so there is no burst of catch-up repeats when it arrives.
            if matches!(&job, Job::Idle { .. }) {
                self.stats.idle.fetch_add(1, Ordering::Relaxed);
                next_pts = Some(pts + 1);
                continue;
            }
            // Ticks the render thread couldn't send (it was behind): repeat, so timing stays exact.
            if let Some(missing) = catch_up(next_pts, pts) {
                for at in missing {
                    if let Err(e) = self.repeat(at) {
                        return self.fail_and_drain(e);
                    }
                }
            }
            let r = match job {
                Job::Frame { value, pts } => self.frame(value, pts),
                Job::Repeat { pts } => self.repeat(pts),
                Job::Idle { .. } => Ok(()),
            };
            if let Err(e) = r {
                return self.fail_and_drain(e);
            }
            next_pts = Some(pts + 1);
            if self.ended {
                log::info!("GPU encoder: output finished");
                // The sink is gone, but the bitstreams and the input mappings are not: empty them
                // (a refused packet is still unlocked and released) before the session is destroyed.
                if let Err(e) = self.flush() {
                    log::warn!("GPU encoder: flush after the output ended: {e:#}");
                }
                return;
            }
            if self.stats.failed.load(Ordering::Relaxed) {
                return;
            }
        }
        // Channel closed: the output is stopping. Flush what NVENC still holds.
        if let Err(e) = self.flush() {
            log::warn!("GPU encoder flush: {e}");
        }
    }

    /// Encode the frame the group converted for `value` (or repeat when it was dropped).
    fn frame(&mut self, value: u64, pts: u64) -> anyhow::Result<()> {
        self.make_room()?;
        self.submissions.ensure_inputs(self.ring.depth());
        let Some(input) = self.await_frame(value)? else {
            // The ring dropped this frame (no NV12 slot free in time): encode the last picture again
            // so the timeline stays exact, exactly like a frame the render thread skipped.
            self.stats.skipped.fetch_add(1, Ordering::Relaxed);
            self.make_slack();
            return self.repeat(pts);
        };
        // The ring may have grown while this frame was waiting (another session joined): make sure
        // this session's per-slot bookkeeping covers the slot the converter published.
        self.submissions.ensure_inputs(self.ring.depth());
        let Some(Plan::Convert { input, bitstream }) = self.submissions.plan_frame_on(input) else {
            anyhow::bail!("no bitstream for a frame");
        };
        // Acquire before advancing the cursor: the writer must not reuse the slot between the two.
        // The cursor stays *on* this frame (not `+ 1`): the last picture is kept for repeats.
        self.ring.acquire(input);
        self.cursor.reach(value);
        self.encode(input, bitstream, pts)?;
        self.stats.frames.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Lets more conversions wait for the card at once, the second time a picture was dropped.
    ///
    /// With a game in front each one waits long, and the ring's one spare slot means one at a time.
    /// Only the ring gets deeper, not the session: when the card keeps up, nothing is later for it.
    fn make_slack(&mut self) {
        self.dropped += 1;
        if self.dropped != 2 {
            return;
        }
        match self.ring.claim_depth(self.bitstreams.len() + SLACK) {
            Ok(claim) => {
                if let Some(previous) = self.depth_claim.replace(claim) {
                    self.ring.release_depth(previous);
                }
                log::info!(
                    "GPU encoder: the card is busy; {} pictures may wait for it now",
                    self.ring.depth()
                );
            }
            Err(e) => log::warn!("GPU encoder: no room for more pictures: {e:#}"),
        }
    }

    /// Wait for the group's conversion of `value` and return the shared slot holding it.
    ///
    /// Collecting here is what keeps the ring moving: a session that waits while holding every NV12
    /// slot would deadlock the group, so when its pool is full (a packet is guaranteed) it collects.
    fn await_frame(&mut self, value: u64) -> anyhow::Result<Option<usize>> {
        let fence = self.ring.resolved_fence();
        // A conversion that never resolves (a failed blit, a stopped ring) must not wedge the
        // session or its flush: after this long the frame is treated as dropped.
        let deadline = Instant::now() + RESOLVE_TIMEOUT;
        loop {
            // SAFETY: reading a fence's completed value is always allowed.
            if unsafe { fence.GetCompletedValue() } >= value {
                break;
            }
            if Instant::now() >= deadline {
                log::error!(
                    "GPU encoder: frame {value} was never converted; repeating the last picture"
                );
                return Ok(None);
            }
            if !self.submissions.has_room() {
                self.free_one()?;
                continue;
            }
            // Bounded wait, so the loop can re-check the pool and the deadline.
            let _ = crate::fabric::wait_for_fence(&fence, value, self.resolved_event);
        }
        Ok(self.ring.find_slot(value))
    }

    fn repeat(&mut self, pts: u64) -> anyhow::Result<()> {
        // Re-submit the slot that already holds the picture. No `CopyResource`, no
        // `VideoProcessorBlt`: the slot is immutable until every session's cursor has passed it and
        // every submission that used it was collected, and the bitstream ring gives this submission
        // a buffer whose previous packet was already delivered (see `Submissions` and "Static
        // repeats" in the module docs).
        self.make_room()?;
        let Some(plan) = self.submissions.plan_repeat() else {
            // No picture has been encoded yet (the output just started); there is nothing to repeat.
            return Ok(());
        };
        let Plan::ReEncode { input, bitstream } = plan else {
            unreachable!("plan_repeat never converts")
        };
        self.ring.acquire(input);
        self.encode(input, bitstream, pts)?;
        self.stats.repeats.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Keep one bitstream slot free so the next submission never overwrites an uncollected packet.
    fn make_room(&mut self) -> anyhow::Result<()> {
        while !self.submissions.has_room() {
            self.free_one()?;
        }
        Ok(())
    }

    /// Frees a bitstream slot: by collecting the oldest packet, or by adding slots when the driver
    /// holds back more pictures than the settings said it would.
    fn free_one(&mut self) -> anyhow::Result<()> {
        if self.submissions.can_collect() {
            return self.collect_one();
        }
        let old = self.bitstreams.len();
        anyhow::ensure!(
            old < MAX_SLOTS,
            "the encoder kept {old} pictures and gave none back"
        );
        let slots = (old + 4).min(MAX_SLOTS);
        log::warn!(
            "GPU encoder: the driver holds back more than {} picture(s); keeping {slots}",
            old - 1
        );
        // The new claim first, so the ring never shrinks in between.
        let slack = if self.dropped >= 2 { SLACK } else { 0 };
        let claim = self.ring.claim_depth(slots + slack)?;
        if let Some(previous) = self.depth_claim.replace(claim) {
            self.ring.release_depth(previous);
        }
        for _ in old..slots {
            // SAFETY: the session is open and owns the buffer.
            self.bitstreams
                .push(unsafe { self.enc.bitstream_buffer() }?);
        }
        let mut order = vec![None; slots];
        let mut spare: Vec<bool> = vec![true; slots];
        for (from, to) in self.submissions.grow(slots) {
            order[to] = Some(self.bitstreams[from]);
            spare[from] = false;
        }
        let mut spares = self
            .bitstreams
            .iter()
            .zip(spare)
            .filter_map(|(buffer, spare)| spare.then_some(*buffer));
        let order: Vec<_> = order
            .into_iter()
            .filter_map(|buffer| buffer.or_else(|| spares.next()))
            .collect();
        self.bitstreams = order;
        Ok(())
    }

    /// Register slot `input` with this session, and map it for encoding.
    ///
    /// The first use opens the slot; a *stale* generation (the ring shrank, then grew again with a
    /// different texture at this index, E9) replaces it. Replacing is only legal when nothing is
    /// encoding from it: the shrink rule only frees a slot with no submission reading it and every
    /// cursor past its picture, so the session has already unmapped it. The check below is the
    /// defensive half of that argument — it never fires in practice.
    fn mapped_input(&mut self, input: usize) -> anyhow::Result<*mut c_void> {
        if self.inputs.len() <= input {
            self.inputs.resize_with(input + 1, || None);
        }
        let (handle, generation) = self
            .ring
            .slot_handle(input)
            .ok_or_else(|| anyhow::anyhow!("no NV12 handle for slot {input}"))?;
        let stale = self.inputs[input]
            .as_ref()
            .is_some_and(|existing| existing.generation != generation);
        if stale {
            let mapped = self.inputs[input]
                .as_ref()
                .is_some_and(|existing| !existing.mapped.is_null());
            if mapped {
                // Cannot happen: a freed slot has no submission in flight, so its input was
                // unmapped when that submission was collected.
                anyhow::bail!(
                    "NV12 slot {input} changed layout (generation {generation}) while this session \
                     still had it mapped"
                );
            }
            self.inputs[input] = None;
        }
        if self.inputs[input].is_none() {
            // SAFETY: the handle belongs to the ring's shared texture; the opened texture is kept
            // alive by `NvInput` for as long as the registration.
            let texture: ID3D11Texture2D = unsafe { self.device1.OpenSharedResource1(handle)? };
            // SAFETY: the texture is live on this session's device.
            let registered = unsafe {
                self.enc
                    .register(texture.as_raw(), self.output.0, self.output.1)?
            };
            self.inputs[input] = Some(NvInput {
                _tex: texture,
                registered,
                mapped: std::ptr::null_mut(),
                buffer_format: _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12,
                generation,
            });
        }
        let input_state = self.inputs[input]
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("no NVENC input for slot {input}"))?;
        if input_state.mapped.is_null() {
            let f = &self.enc.api.f;
            let map = f
                .nvEncMapInputResource
                .ok_or_else(|| anyhow::anyhow!("no map entry"))?;
            // SAFETY: the texture was registered with this session.
            unsafe {
                let mut m: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
                m.version = struct_ver(4);
                m.registeredResource = input_state.registered;
                check("map input", map(self.enc.enc, &mut m))?;
                input_state.mapped = m.mappedResource;
                input_state.buffer_format = m.mappedBufferFmt;
            }
        }
        Ok(input_state.mapped)
    }

    fn encode(&mut self, input: usize, bitstream: usize, pts: u64) -> anyhow::Result<()> {
        // Encode submission, timed with a monotonic clock for the Stats dock's ENCODE readout (and
        // the engine's `encode_ms`). Two `Instant::now()` calls per picture; what the number covers
        // is documented on [`Stats::record_encode`].
        let started = Instant::now();
        self.clock.submitted(pts, started);
        let result = self.submit(input, bitstream, pts);
        self.stats.record_encode(started.elapsed());
        if let Some(settle) = &mut self.settle {
            settle.done();
        }
        result
    }

    fn submit(&mut self, input: usize, bitstream: usize, pts: u64) -> anyhow::Result<()> {
        let mapped = self.mapped_input(input)?;
        let buffer_format = self.inputs[input]
            .as_ref()
            .map(|i| i.buffer_format)
            .unwrap_or(_NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12);
        let encode = self
            .enc
            .api
            .f
            .nvEncEncodePicture
            .ok_or_else(|| anyhow::anyhow!("no encode entry"))?;
        // SAFETY: the mapped resource belongs to this session and is not being written while it is
        // in flight (the shared ring only rewrites a slot once every submission using it is done).
        unsafe {
            let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
            p.version = struct_ver(7) | (1 << 31);
            p.inputWidth = self.output.0;
            p.inputHeight = self.output.1;
            p.inputPitch = self.output.0;
            p.inputBuffer = mapped;
            p.outputBitstream = self.bitstreams[bitstream];
            p.bufferFmt = buffer_format;
            p.pictureStruct = _NV_ENC_PIC_STRUCT_NV_ENC_PIC_STRUCT_FRAME;
            p.inputTimeStamp = pts;
            p.frameIdx = pts as u32;
            let forced = self.force_key.swap(false, Ordering::Relaxed);
            if self.first || forced {
                p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_FORCEIDR;
                self.first = false;
            }
            let s = encode(self.enc.enc, &mut p);
            if s == _NVENCSTATUS_NV_ENC_SUCCESS {
                self.submissions.all_ready();
            } else if s != _NVENCSTATUS_NV_ENC_ERR_NEED_MORE_INPUT {
                check("encode", s)
                    .map_err(|e| anyhow::anyhow!("{e}: {}", self.enc.last_error()))?;
            }
        }
        // With look-ahead NVENC holds pictures back; collect only what can no longer be pending
        // (one bitstream slot stays free for the next picture).
        self.make_room()
    }

    /// Waits for the oldest submitted picture's output, hands it to the sink and frees its
    /// bitstream (and, when this was the last submission using it, unmaps its input).
    fn collect_one(&mut self) -> anyhow::Result<()> {
        let Some(step) = self.submissions.collect_start() else {
            return Ok(());
        };
        let f = &self.enc.api.f;
        let (lock, unlock, unmap) = (
            f.nvEncLockBitstream
                .ok_or_else(|| anyhow::anyhow!("no lock entry"))?,
            f.nvEncUnlockBitstream
                .ok_or_else(|| anyhow::anyhow!("no unlock entry"))?,
            f.nvEncUnmapInputResource
                .ok_or_else(|| anyhow::anyhow!("no unmap entry"))?,
        );
        // SAFETY: the buffer belongs to a picture submitted to this session; locking waits for it.
        //
        // The picture is copied **while the bitstream is locked** and the lock is released **before**
        // the sink runs. The sink is foreign code (the fan-out hub today, a direct writer or a pipe
        // elsewhere) and may block or panic; it must never run with a driver buffer pinned, and a
        // panic in it must not leave the bitstream locked. The copy is one `Vec` of
        // `bitstreamSizeInBytes` per picture - the bytes the sink used to borrow from the lock.
        let (owned, pts, dts, keyframe, taken, unlock_status) = unsafe {
            let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            l.version = struct_ver(2) | (1 << 31);
            l.outputBitstream = self.bitstreams[step.bitstream];
            check("lock bitstream", lock(self.enc.enc, &mut l)).map_err(|e| {
                anyhow::anyhow!(
                    "{e}: {} ({} pictures in, {} back)",
                    self.enc.last_error(),
                    self.submissions.submitted,
                    self.submissions.collected
                )
            })?;
            let data = std::slice::from_raw_parts(
                l.bitstreamBufferPtr as *const u8,
                l.bitstreamSizeInBytes as usize,
            );
            self.stats
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            let base = *self.first_pts.get_or_insert(l.outputTimeStamp);
            let pts = l.outputTimeStamp.saturating_sub(base);
            let taken = self
                .clock
                .taken(l.outputTimeStamp)
                .unwrap_or_else(Instant::now);
            if !data.is_empty() {
                // Once per session: the first real packet, with the measured cold-path time.
                self.report.first_packet();
            }
            // Decode order count, held back by the real reorder depth so dts never passes pts.
            let dts = self.submissions.collected as i64 - self.output_delay;
            let keyframe = l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_IDR
                || l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_I;
            // The one copy that makes the unlock possible: bounded by the packet size, never by the
            // sink.
            let owned = data.to_vec();
            let unlock_status = check(
                "unlock bitstream",
                unlock(self.enc.enc, self.bitstreams[step.bitstream]),
            );
            (owned, pts, dts, keyframe, taken, unlock_status)
        };
        // The bitstream is unlocked here. Everything below is either our own bookkeeping or the sink.
        let keep_going = owned.is_empty()
            || (self.sink)(crate::Packet {
                data: owned.as_slice(),
                pts,
                dts,
                keyframe,
                taken,
            });
        // The packet is handed over before the unlock's status is checked, exactly as before: a
        // delivered packet is not withdrawn because the driver reported an error afterwards.
        unlock_status?;
        let release = self.submissions.collect_finish(step);
        if release {
            if let Some(input) = self.inputs.get_mut(step.input).and_then(|i| i.as_mut()) {
                if !input.mapped.is_null() {
                    // SAFETY: the mapped input belongs to this session and no submission reads it
                    // (the last one using it was just collected).
                    check("unmap input", unsafe { unmap(self.enc.enc, input.mapped) })?;
                    input.mapped = std::ptr::null_mut();
                }
            }
        }
        // One reference per submission: the shared slot is one step closer to being rewritable.
        self.ring.release(step.input);
        if !keep_going {
            self.ended = true;
        }
        Ok(())
    }

    /// Records a driver error, but empties the bitstreams first: pictures NVENC still holds are
    /// locked, and `Worker::drop` must not destroy them (E3). A flush that itself fails is only
    /// logged — the session is already failed, and teardown continues either way.
    fn fail_and_drain(&mut self, e: anyhow::Error) {
        if let Err(fe) = self.flush() {
            log::warn!("GPU encoder: flush after a driver error: {fe:#}");
        }
        self.stats.fail(e);
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        let f = &self.enc.api.f;
        if let Some(encode) = f.nvEncEncodePicture {
            // SAFETY: an end-of-stream picture with no input tells NVENC to finish everything pending.
            unsafe {
                let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
                p.version = struct_ver(7) | (1 << 31);
                p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_EOS;
                let _ = encode(self.enc.enc, &mut p);
            }
        }
        // Whatever it held back has to come out now.
        self.submissions.all_ready();
        // Collect everything, **including when the sink already refused a packet** (`ended`). The
        // old loop stopped on `ended`, so a stop that closed the output first left up to `pool - 1`
        // pictures (look-ahead plus B-frame reorder) in the bitstreams, which `Worker::drop` then
        // destroyed: frames silently missing from the file and an illegal teardown. A refused packet
        // is still unlocked, released and unmapped here — only its delivery is skipped.
        let (left, error) = flush_pending(self.submissions.pending(), || {
            self.collect_one()?;
            Ok(self.submissions.pending())
        });
        if left > 0 {
            match &error {
                Some(e) => {
                    log::warn!("GPU encoder flush: {left} picture(s) left uncollected: {e:#}")
                }
                None => log::warn!("GPU encoder flush: {left} picture(s) left uncollected"),
            }
            return Err(error.unwrap_or_else(|| {
                anyhow::anyhow!("{left} picture(s) left uncollected at the end of the stream")
            }));
        }
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Runs an end-of-stream flush until the bitstreams are empty.
///
/// `collect` collects one picture and returns how many are still outstanding. It is never asked
/// whether the sink refused a packet (`ended`), and the loop has no such early exit: a session must
/// empty its bitstreams before it is destroyed, whether or not its output is still listening (E3,
/// `docs/archive/wip/perf/AUDIT-ENCODE-OUTPUT.md`). Returns what is left and, when the loop could not finish
/// it, why — the caller logs both.
fn flush_pending(
    mut outstanding: u64,
    mut collect: impl FnMut() -> anyhow::Result<u64>,
) -> (u64, Option<anyhow::Error>) {
    while outstanding > 0 {
        match collect() {
            Ok(left) => {
                if left >= outstanding {
                    // No progress: stop rather than spin. The real collector always finishes the
                    // submission it started, so this is a guard, not a path.
                    return (
                        left,
                        Some(anyhow::anyhow!(
                            "flush made no progress: {left} of {outstanding} left"
                        )),
                    );
                }
                outstanding = left;
            }
            Err(e) => return (outstanding, Some(e)),
        }
    }
    (0, None)
}

impl Drop for Worker {
    fn drop(&mut self) {
        let f = &self.enc.api.f;
        // A bitstream destroyed with a picture still in it is lost video and an illegal teardown:
        // `flush` should have emptied them. Say so loudly if it did not (a driver error mid-flush).
        let pending = self.submissions.pending();
        if pending > 0 {
            log::error!(
                "GPU encoder: destroying {pending} bitstream(s) that still hold a picture; \
                 the end-of-stream flush did not finish"
            );
        }
        // SAFETY: releases this session's resources before the session itself (dropped after). The
        // textures themselves belong to the ring; only the registration and mapping are per session.
        unsafe {
            for input in self.inputs.iter_mut().flatten() {
                if !input.mapped.is_null() {
                    if let Some(u) = f.nvEncUnmapInputResource {
                        u(self.enc.enc, input.mapped);
                    }
                    input.mapped = std::ptr::null_mut();
                }
                if let Some(u) = f.nvEncUnregisterResource {
                    u(self.enc.enc, input.registered);
                }
            }
            if let Some(d) = f.nvEncDestroyBitstreamBuffer {
                for &bitstream in &self.bitstreams {
                    d(self.enc.enc, bitstream);
                }
            }
        }
        // SAFETY: the event was created for this worker and is closed once.
        unsafe {
            let _ = CloseHandle(self.resolved_event);
        }
        // Last: the ring may rewrite (or free) the slots this session was reading. After the unmaps
        // above and the cursor's finish in `run`, nothing points at them (E9).
        if let Some(id) = self.depth_claim.take() {
            self.ring.release_depth(id);
        }
    }
}

fn create_event() -> anyhow::Result<HANDLE> {
    // SAFETY: a plain auto-reset event with no name; owned by the worker.
    unsafe {
        Ok(windows::Win32::System::Threading::CreateEventW(
            None,
            false,
            false,
            PCWSTR::null(),
        )?)
    }
}

#[cfg(test)]
mod submissions_tests {
    use super::{Plan, Submissions};

    fn input_of(plan: Plan) -> usize {
        match plan {
            Plan::Convert { input, .. } | Plan::ReEncode { input, .. } => input,
        }
    }

    fn bitstream_of(plan: Plan) -> usize {
        match plan {
            Plan::Convert { bitstream, .. } | Plan::ReEncode { bitstream, .. } => bitstream,
        }
    }

    fn collect_oldest(s: &mut Submissions) {
        let step = s.collect_start().expect("a pending packet");
        s.collect_finish(step);
    }

    /// The first slot this session does not read, as the shared ring's `claim_slot` would pick.
    fn free_input(s: &Submissions) -> usize {
        s.input_refs
            .iter()
            .position(|&n| n == 0)
            .expect("a free input")
    }

    #[test]
    fn a_static_scene_repeats_without_copying_or_skipping() {
        // Five inputs/bitstreams, the shape of a live pool without look-ahead.
        let mut s = Submissions::new(5);
        let Plan::Convert { input: picture, .. } = s.plan_frame_on(0).expect("first picture")
        else {
            panic!("the first picture must be converted");
        };

        // Every later tick is a repeat: it must re-encode the same input (no NV12 copy) and must
        // never be refused, even though that input is still in flight the whole time.
        for _ in 0..600 {
            while !s.has_room() {
                collect_oldest(&mut s);
            }
            let plan = s.plan_repeat().expect("a static tick must not be skipped");
            assert!(
                matches!(plan, Plan::ReEncode { .. }),
                "a repeat must not convert or copy the picture again"
            );
            assert_eq!(input_of(plan), picture);
        }

        while s.has_pending() {
            collect_oldest(&mut s);
        }
        assert_eq!(s.submitted, 601);
        assert_eq!(s.collected, 601);
        assert!(
            s.input_refs.iter().all(|&n| n == 0),
            "every input is released after the last collection"
        );
    }

    #[test]
    fn a_moving_scene_still_converts_each_frame_on_a_free_input() {
        let mut s = Submissions::new(5);
        for _ in 0..50 {
            while !s.has_room() {
                collect_oldest(&mut s);
            }
            let free = free_input(&s);
            let plan = s
                .plan_frame_on(free)
                .expect("a moving frame must not be skipped");
            assert!(matches!(plan, Plan::Convert { .. }));
            assert_eq!(input_of(plan), free);
            assert!(s.input_refs[free] > 0);
        }
    }

    #[test]
    fn bitstreams_are_not_reused_until_their_packet_is_collected() {
        let mut s = Submissions::new(3);
        let mut in_flight = [false; 3];
        for slot in 0..3 {
            let plan = s.plan_frame_on(slot).expect("room for three submissions");
            let b = bitstream_of(plan);
            assert!(!in_flight[b], "bitstream {b} was reused while uncollected");
            in_flight[b] = true;
        }
        assert!(!s.has_room(), "the ring must stop at its size");

        // The oldest packet's bitstream and input are reusable only after `collect_finish`.
        let step = s.collect_start().expect("oldest packet");
        assert_eq!(step.bitstream, 0);
        s.collect_finish(step);
        assert!(s.has_room());
        let plan = s.plan_frame_on(0).expect("room after a collection");
        assert_eq!(bitstream_of(plan), 0);
    }

    #[test]
    fn an_input_is_released_only_after_its_last_submission_is_collected() {
        let mut s = Submissions::new(3);
        let Plan::Convert { input: picture, .. } = s.plan_frame_on(0).unwrap() else {
            panic!("first picture");
        };
        s.plan_repeat().unwrap();
        s.plan_repeat().unwrap();
        assert_eq!(s.input_refs[picture], 3);

        // Free one bitstream/input without touching the picture: the next frame must not be planned
        // on the slot three submissions are still reading.
        collect_oldest(&mut s);
        assert_eq!(s.input_refs[picture], 2);
        assert_eq!(free_input(&s), 1);
        let plan = s.plan_frame_on(1).expect("another input is free");
        assert_eq!(input_of(plan), 1);
        assert_eq!(s.input_refs[picture], 2);

        let mut released = Vec::new();
        while s.has_pending() {
            let step = s.collect_start().unwrap();
            released.push(s.collect_finish(step));
        }
        assert_eq!(released, [false, true, true]);
        assert_eq!(s.input_refs[picture], 0);
        assert_eq!(s.input_refs[1], 0);
    }

    #[test]
    fn a_repeat_before_the_first_picture_is_a_no_op() {
        let mut s = Submissions::new(3);
        assert_eq!(s.plan_repeat(), None);
        assert_eq!(s.submitted, 0);
        assert_eq!(s.collected, 0);
    }

    #[test]
    fn a_repeat_needs_a_free_bitstream_even_though_the_input_is_shared() {
        // Two inputs mean at most one submission in flight; a second repeat has to wait for the
        // packet. It is refused (the caller collects), never submitted into a live bitstream.
        let mut s = Submissions::new(2);
        s.plan_frame_on(0).unwrap();
        while !s.has_room() {
            collect_oldest(&mut s);
        }
        s.plan_repeat().unwrap();
        assert!(!s.has_room());
        assert_eq!(s.plan_repeat(), None);
        collect_oldest(&mut s);
        assert!(s.has_room());
    }

    /// E3: the end-of-stream flush must empty the bitstreams **even when the sink already refused a
    /// packet**. The old loop stopped at `ended`, so a stop that closed the output first left up to
    /// `pool - 1` pictures in their bitstreams and `Worker::drop` destroyed them.
    #[test]
    fn a_flush_collects_every_picture_even_after_the_sink_refused() {
        let mut s = Submissions::new(5);
        for slot in 0..4 {
            s.plan_frame_on(slot).expect("four pictures in flight");
        }
        assert_eq!(s.pending(), 4);
        let mut collected = 0;
        let (left, error) = super::flush_pending(s.pending(), || {
            let step = s.collect_start().expect("a pending picture");
            s.collect_finish(step);
            collected += 1;
            Ok(s.pending())
        });
        assert_eq!(collected, 4, "every in-flight picture was collected");
        assert_eq!(left, 0, "nothing left for `Worker::drop` to destroy");
        assert!(error.is_none());
        assert_eq!(s.pending(), 0);
    }

    /// A collector that makes no progress ends the loop instead of spinning, and the caller learns
    /// how many pictures are stranded.
    #[test]
    fn a_flush_that_cannot_progress_stops_and_reports_what_is_left() {
        let (left, error) = super::flush_pending(3, || Ok(3));
        assert_eq!(left, 3);
        assert!(error.is_some(), "the caller must be able to log the reason");
    }

    /// A driver error mid-flush stops it and reports the count it reached, so the log says how much
    /// video was lost rather than nothing at all.
    #[test]
    fn a_flush_stops_on_a_driver_error_with_the_count_it_reached() {
        let mut left = 4u64;
        let (remaining, error) = super::flush_pending(left, || {
            if left == 2 {
                anyhow::bail!("lock bitstream failed");
            }
            left -= 1;
            Ok(left)
        });
        assert_eq!(remaining, 2, "the two pictures the collector never reached");
        assert!(error.is_some());
    }

    /// H.264 on an RTX 4070 Ti SUPER ended after two pictures: the driver wanted more before giving
    /// one back, and the packet was asked for all the same.
    #[test]
    fn a_packet_the_driver_holds_back_is_not_asked_for() {
        let mut s = Submissions::new(3);
        for slot in 0..3 {
            s.plan_frame_on(slot).expect("room");
        }
        assert!(!s.has_room());
        assert!(!s.can_collect(), "nothing was promised yet");
        s.all_ready();
        assert!(s.can_collect());
    }

    #[test]
    fn growing_keeps_every_outstanding_packet_in_order() {
        let mut s = Submissions::new(3);
        // Two collected first, so the outstanding ones wrap around the end.
        for slot in 0..3 {
            s.plan_frame_on(slot).expect("room");
        }
        collect_oldest(&mut s);
        collect_oldest(&mut s);
        s.plan_frame_on(0).expect("room");
        s.plan_frame_on(1).expect("room");
        assert!(!s.has_room());
        let before: Vec<usize> = (s.collected..s.submitted)
            .map(|n| s.in_flight_inputs[(n % 3) as usize])
            .collect();
        let moves = s.grow(7);
        assert_eq!(moves, [(2, 2), (0, 3), (1, 4)]);
        assert!(s.has_room());
        let mut after = Vec::new();
        while let Some(step) = s.collect_start() {
            after.push(step.input);
            s.collect_finish(step);
        }
        assert_eq!(after, before);
        assert!(s.grow(5).is_empty(), "never fewer");
    }

    #[test]
    fn the_ring_can_grow_under_a_running_session() {
        // A session that opened before a deeper one joined must accept larger slot indices.
        let mut s = Submissions::new(2);
        assert_eq!(s.input_refs.len(), 2);
        s.ensure_inputs(6);
        assert_eq!(s.input_refs.len(), 6);
        assert!(s.plan_frame_on(5).is_some());
        s.ensure_inputs(4); // never shrinks under live refs
        assert_eq!(s.input_refs.len(), 6);
    }
}

#[cfg(test)]
mod catch_up_tests {
    use super::catch_up;

    #[test]
    fn a_short_gap_is_filled_and_a_long_hold_is_not() {
        assert_eq!(catch_up(Some(10), 13), Some(10..13));
        assert_eq!(catch_up(Some(10), 18), Some(10..18));
        // A held or paused output: never burst a backlog of duplicate encodes.
        assert_eq!(catch_up(Some(10), 19), None);
        assert_eq!(catch_up(None, 19), None);
    }
}

/// E6: `nvEncOpenEncodeSessionEx` reports the concurrent-session limit as `NV_ENC_ERR_OUT_OF_MEMORY`
/// (status 10). Opening a session is the only call that hits it, so the error must say so — and must
/// not claim the GPU is gone, which is what makes the engine retry it.
#[cfg(test)]
mod open_session_tests {
    use super::open_session_error;
    use crate::sys::{
        _NVENCSTATUS_NV_ENC_ERR_INVALID_DEVICE, _NVENCSTATUS_NV_ENC_ERR_INVALID_PARAM,
        _NVENCSTATUS_NV_ENC_ERR_OUT_OF_MEMORY, _NVENCSTATUS_NV_ENC_ERR_UNSUPPORTED_DEVICE,
    };
    use crate::{is_session_limit_message, SESSION_LIMIT_HINT, SESSION_LIMIT_MARKER};

    #[test]
    fn the_session_limit_names_the_cause_and_the_fix() {
        let message = format!(
            "{:#}",
            open_session_error(_NVENCSTATUS_NV_ENC_ERR_OUT_OF_MEMORY)
        );
        assert!(message.contains("status 10"), "{message}");
        assert!(message.contains(SESSION_LIMIT_MARKER), "{message}");
        assert!(message.contains(SESSION_LIMIT_HINT), "{message}");
        assert!(
            is_session_limit_message(&message),
            "the engine's no-retry rule keys on this message: {message}"
        );
        // It must not read like a lost device: `ferrous_output` classifies "device lost" as a
        // retryable device failure.
        assert!(!message.to_ascii_lowercase().contains("device lost"));
    }

    #[test]
    fn an_unsupported_or_invalid_device_is_not_a_session_limit() {
        for status in [
            _NVENCSTATUS_NV_ENC_ERR_UNSUPPORTED_DEVICE,
            _NVENCSTATUS_NV_ENC_ERR_INVALID_DEVICE,
        ] {
            let message = format!("{:#}", open_session_error(status));
            assert!(
                message.contains("cannot open an encode session"),
                "{message}"
            );
            assert!(!is_session_limit_message(&message), "{message}");
        }
    }

    #[test]
    fn any_other_status_stays_generic() {
        let message = format!(
            "{:#}",
            open_session_error(_NVENCSTATUS_NV_ENC_ERR_INVALID_PARAM)
        );
        assert!(message.contains("status 8"), "{message}");
        assert!(!is_session_limit_message(&message), "{message}");
    }
}

#[cfg(test)]
mod startup_tests {
    use super::{spawn_session, Job, SessionWorker};
    use crate::{is_session_limit_message, wait_open, Stats, SESSION_LIMIT_MARKER};
    use crossbeam_channel::Receiver;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::{Arc, Mutex};
    use std::thread::{self, ThreadId};
    use std::time::{Duration, Instant};

    /// The job-loop half of a session, without a GPU: it records the picture timestamps it was
    /// handed, which is all the ordering test needs.
    struct FakeWorker {
        jobs: Arc<Mutex<Vec<u64>>>,
    }

    impl SessionWorker for FakeWorker {
        fn run(self, rx: Receiver<Job>) {
            for job in rx {
                if let Job::Frame { pts, .. } = job {
                    self.jobs.lock().expect("lock").push(pts);
                }
            }
        }
    }

    /// E5, the whole contract in one test: the "open" runs on the encoder thread (not the caller's),
    /// takes its time, and during that time the render thread is never blocked and never has a
    /// picture accepted; the first picture it hands over after the open is the one the session
    /// encodes.
    #[test]
    fn the_open_never_blocks_the_frame_path_and_the_first_picture_waits_for_it() {
        const OPEN: Duration = Duration::from_millis(200);
        let stats = Arc::new(Stats::default());
        let (tx, rx) = crossbeam_channel::bounded::<Job>(8);
        let jobs = Arc::new(Mutex::new(Vec::new()));
        let opened_on: Arc<Mutex<Option<ThreadId>>> = Arc::new(Mutex::new(None));
        let caller = thread::current().id();
        let hoisted = Arc::clone(&opened_on);
        let fake_jobs = Arc::clone(&jobs);
        let started = Instant::now();
        let thread = spawn_session(Arc::clone(&stats), rx, move || {
            *hoisted.lock().expect("lock") = Some(thread::current().id());
            // A fake whose open sleeps: the real one is the NVENC session, initialisation and its
            // bitstream buffers, tens to hundreds of milliseconds on first use.
            thread::sleep(OPEN);
            Ok(FakeWorker { jobs: fake_jobs })
        })
        .expect("the encoder thread starts");

        // The render thread's half, for as long as the open takes: every picture is refused by the
        // gate (the compositor repeats instead) and none of these calls waits.
        let mut refused = 0;
        while started.elapsed() < OPEN / 2 {
            assert!(
                !stats.accepts_frames(),
                "no picture is taken before the open"
            );
            if stats.accepts_frames() {
                let _ = tx.try_send(Job::Frame { value: 0, pts: 0 });
            } else {
                refused += 1;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(refused > 0);
        assert!(
            started.elapsed() < OPEN,
            "the caller came back while the session was still opening"
        );

        wait_open(&stats, Duration::from_secs(2)).expect("the fake session opens");
        assert!(stats.accepts_frames());
        assert_ne!(
            opened_on
                .lock()
                .expect("lock")
                .expect("the fake recorded its thread"),
            caller,
            "the open ran on the encoder thread, never on the caller's"
        );

        // The first picture after the gate opens is the first one handed to the session.
        tx.send(Job::Frame { value: 1, pts: 7 }).expect("queue");
        drop(tx);
        thread.join().expect("the encoder thread ends");
        assert_eq!(*jobs.lock().expect("lock"), vec![7]);
    }

    /// A session that cannot open fails the start with the driver's own words, and never accepts a
    /// picture: the canvas repeats while the output reports the cause (E6's session limit included).
    #[test]
    fn a_session_that_cannot_open_fails_the_start_and_never_takes_a_picture() {
        let stats = Arc::new(Stats::default());
        let (_tx, rx) = crossbeam_channel::bounded::<Job>(1);
        let message = format!(
            "NVENC open session failed (status 10, NV_ENC_ERR_OUT_OF_MEMORY): {SESSION_LIMIT_MARKER}"
        );
        let hoisted = message.clone();
        let thread = spawn_session(
            Arc::clone(&stats),
            rx,
            move || -> anyhow::Result<FakeWorker> {
                thread::sleep(Duration::from_millis(20));
                anyhow::bail!(hoisted)
            },
        )
        .expect("the encoder thread starts");
        let error = wait_open(&stats, Duration::from_secs(2)).expect_err("the open fails");
        let text = format!("{error:#}");
        assert!(text.contains(SESSION_LIMIT_MARKER), "{text}");
        assert!(
            is_session_limit_message(&text),
            "the start's error still reaches the engine's no-retry rule"
        );
        assert!(!stats.accepts_frames());
        assert!(stats.open_failure().is_some());
        thread.join().expect("the encoder thread ends");
    }

    /// The start does not wait forever: a wedged open fails the output's start at the bound.
    #[test]
    fn the_start_stops_waiting_at_its_bound() {
        let stats = Arc::new(Stats::default());
        let (tx, rx) = crossbeam_channel::bounded::<Job>(1);
        let thread = spawn_session(Arc::clone(&stats), rx, move || {
            thread::sleep(Duration::from_millis(400));
            Ok(FakeWorker {
                jobs: Arc::new(Mutex::new(Vec::new())),
            })
        })
        .expect("the encoder thread starts");
        let error = wait_open(&stats, Duration::from_millis(40)).expect_err("the bound expires");
        assert!(
            format!("{error:#}").contains("did not open within 40 ms"),
            "{error:#}"
        );
        assert!(!stats.accepts_frames());
        // Let the fake finish so the thread is not leaked across tests.
        drop(tx);
        thread.join().expect("the encoder thread ends");
    }

    /// The gate is a plain flag pair: open + not failed. A failure after the open closes it too.
    #[test]
    fn the_gate_is_open_only_while_the_session_is_open_and_healthy() {
        let stats = Stats::default();
        assert!(!stats.accepts_frames(), "nothing before the open");
        stats.opened.store(true, Relaxed);
        assert!(stats.accepts_frames());
        assert!(stats.is_open());
        assert_eq!(stats.open_failure(), None);
        stats.fail("NVENC encode failed (status 3)");
        assert!(
            !stats.accepts_frames(),
            "a failed session takes no more frames"
        );
        assert_eq!(
            stats.open_failure().as_deref(),
            Some("NVENC encode failed (status 3)")
        );
    }
}
