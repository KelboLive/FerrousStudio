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
use crate::{check, struct_ver, Api, Codec, Config, Rate, Sink, Stats};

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
    /// This session's reader position in the ring.
    cursor: Arc<Cursor>,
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
    pub fn new_on_ring(
        ring: Arc<Conversions>,
        config: Config,
        sink: Sink,
        hold_static: bool,
    ) -> anyhow::Result<Self> {
        // Starts before the NVENC session is opened: the reported first-packet latency is the whole
        // cold path (session, pool, bitstream buffers, worker thread), not just the first encode.
        let opened = Instant::now();
        anyhow::ensure!(
            ring.key() == ConversionKey::nv12(config.input, config.output),
            "the conversion ring is for another size or colour space"
        );
        let api = Arc::new(Api::load()?);
        // Look-ahead is a depth now: 0 for live streams, 8 for recordings by default (see Config).
        // The old fixed depth was 20, which held 12 more pictures back at the cost of latency and
        // VRAM and did not buy a visible quality difference on the presets Ferrous ships.
        let lookahead = config.lookahead_depth() as u16;
        let bframes = config.effective_bframes();
        let pool = config.input_pool_size();
        // The shared ring must be able to hold every picture this session may keep in flight. It is
        // a control-path growth (a new session joining), never per frame.
        ring.ensure_depth(pool)?;
        // NVENC's D3D11 path is driven from one thread per device, so each session gets its own
        // device on the ring's adapter and opens the ring's NV12 textures through their shared
        // handles. That is what lets one conversion feed several sessions without sharing a device.
        let (device, context) = crate::fabric::create_device(ring.luid())?;
        let device1: ID3D11Device1 = device.cast()?;
        // SAFETY: the device is live for as long as the ring and the session.
        let enc = unsafe {
            let session = Session::open(api.clone(), device.as_raw())?;
            session.initialize(&config, lookahead, bframes)?
        };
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

        let stats = Arc::new(Stats::default());
        let force_key = Arc::new(AtomicBool::new(false));
        let cursor = ring.join_cursor();
        let report = SessionReport {
            hash: ConfigHash::of(&config),
            group: ring.group_id(),
            profile: config.profile_label(),
            settings: config.session_settings(),
            opened,
            logged: false,
        };
        let (tx, rx) = crossbeam_channel::bounded::<Job>(JOB_QUEUE);
        let worker = Worker {
            enc,
            ring: Arc::clone(&ring),
            cursor: Arc::clone(&cursor),
            force_key: force_key.clone(),
            device1,
            inputs: Vec::new(),
            bitstreams,
            submissions,
            resolved_event,
            first: true,
            first_pts: None,
            output_delay: i64::from(bframes),
            ended: false,
            stats: stats.clone(),
            sink,
            report,
            output: config.output,
            _api: api,
            _device: device,
            _context: context,
        };
        let job_rx = SendBox((worker, rx));
        let thread = std::thread::Builder::new()
            .name("gpu-encoder".into())
            .spawn(move || {
                // (Bind the box whole, so the closure captures the Send wrapper and not its fields.)
                let boxed = job_rx;
                let SendBox((mut w, rx)) = boxed;
                w.run(rx);
            })?;
        log::info!(
            "GPU encoder: {:?} {}x{} -> {}x{} at {} fps, {:?}, p{}, look-ahead {}, B-frames {}, {} NV12 inputs ({} MiB), {} ring slot(s) shared (group {:#x})",
            config.codec,
            config.input.0,
            config.input.1,
            config.output.0,
            config.output.1,
            config.fps,
            config.rate,
            config.preset,
            lookahead,
            bframes,
            pool,
            (pool as u64 * u64::from(config.output.0) * u64::from(config.output.1) * 3 / 2)
                / (1024 * 1024),
            ring.depth(),
            ring.group_id()
        );
        // The latency line itself is logged by the worker when the first packet arrives: it carries
        // the measured first-packet time as well as the chosen settings. See `SessionReport`.
        Ok(Self {
            ring,
            cursor,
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

    /// The BGRA slot to copy this frame into, or `None` when the group's converter is behind (the
    /// frame is left out and repeated instead).
    pub fn begin(&mut self) -> Option<Pending> {
        if !self.is_alive() {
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
        self.send(Job::Frame { value, pts })
    }

    /// Called once per output frame after the program picture was produced: if no new frame was
    /// sent for `pts` (a static scene, or the encoder was behind), the previous one is encoded again,
    /// so the video stays exactly one frame per tick and in step with the audio.
    ///
    /// A link that holds static frames instead sends an [`Job::Idle`]: the receiver keeps the last
    /// picture and the GPU does nothing.
    pub fn tick(&mut self, pts: u64) {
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
        // Every submission has been collected by the flush above; the ring may now rewrite the
        // frames this session was holding.
        self.cursor.finish();
    }

    /// Whether this encoder holds its last picture on unchanged frames (see [`Job::Idle`]).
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
        // Closing the channel lets the thread flush the encoder and end.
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
        check("open session", open(&mut p, &mut enc))?;
        Ok(Self { api, enc })
    }

    /// An encoder capability for `codec` (0 when it can't be read).
    unsafe fn cap(&self, codec: GUID, cap: NV_ENC_CAPS) -> i32 {
        let Some(get) = self.api.f.nvEncGetEncodeCaps else {
            return 0;
        };
        let mut param: NV_ENC_CAPS_PARAM = std::mem::zeroed();
        param.version = struct_ver(1);
        param.capsToQuery = cap;
        let mut value: i32 = 0;
        if check("capability", get(self.enc, codec, &mut param, &mut value)).is_err() {
            return 0;
        }
        value
    }

    unsafe fn initialize(self, cfg: &Config, lookahead: u16, bframes: u32) -> anyhow::Result<Self> {
        let f = &self.api.f;
        let codec = cfg.codec.guid();
        let preset = preset_guid(cfg.preset);
        // Tuning decides how much motion work the encoder does up front. HIGH_QUALITY is the shipped
        // default; LOW_LATENCY/ULTRA_LOW_LATENCY are the single-PC levers and are env-selectable for
        // measurement (`FERROUS_NVENC_TUNING=lowlatency|ultralowlatency`).
        let tuning = match std::env::var("FERROUS_NVENC_TUNING").as_deref() {
            Ok("lowlatency") => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_LOW_LATENCY,
            Ok("ultralowlatency") => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
            _ => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY,
        };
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
        let gop = cfg.keyframe_interval_frames.max(1);
        c.gopLength = gop;
        // B-frames: frames come out in decode order, so each packet carries its own pts/dts.
        c.frameIntervalP = bframes as i32 + 1;
        let rc = &mut c.rcParams;
        match cfg.rate {
            Rate::Cbr(k) => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CBR;
                rc.averageBitRate = k * 1000;
                rc.maxBitRate = k * 1000;
                rc.vbvBufferSize = k * 1000;
                rc.vbvInitialDelay = k * 1000;
            }
            Rate::Vbr(k) => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_VBR;
                rc.averageBitRate = k * 1000;
                rc.maxBitRate = k * 1500;
                rc.vbvBufferSize = k * 2000;
            }
            Rate::Quality(q) => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_VBR;
                rc.averageBitRate = 0;
                rc.maxBitRate = 0;
                rc.targetQuality = q.clamp(1, 51);
            }
            Rate::Cqp(q) => {
                rc.rateControlMode = _NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CONSTQP;
                let q = u32::from(q.min(51));
                rc.constQP = NV_ENC_QP {
                    qpInterP: q,
                    qpInterB: q,
                    qpIntra: q,
                };
            }
        }
        rc.set_enableAQ(1);
        if lookahead > 0 {
            rc.set_enableLookahead(1);
            rc.lookaheadDepth = lookahead;
            rc.set_enableTemporalAQ(1);
        }
        // The same first pass FFmpeg's NVENC options pick: full resolution on the slowest presets (p6, p7),
        // quarter resolution on the others.
        let multipass =
            cfg.multipass && !std::env::var("FERROUS_NVENC_MULTIPASS").is_ok_and(|v| v == "0");
        rc.multiPass = if !multipass {
            _NV_ENC_MULTI_PASS_NV_ENC_MULTI_PASS_DISABLED
        } else if cfg.preset >= 6 {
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
            && bframes >= 2
            && self.cap(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_BFRAME_REF_MODE) & 2 != 0;
        // BT.709, limited range, signalled in the stream so players show the right colours.
        match cfg.codec {
            Codec::H264 => {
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
            }
        }
        let (w, h) = cfg.output;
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
        init.frameRateNum = cfg.fps.max(1);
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
        Ok(self)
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

    fn has_pending(&self) -> bool {
        self.collected < self.submitted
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
    _api: Arc<Api>,
    /// The session's own D3D11 device and its immediate context (NVENC drives both).
    _device: ID3D11Device,
    _context: ID3D11DeviceContext,
}

impl Worker {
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
                        return self.stats.fail(e);
                    }
                }
            }
            let r = match job {
                Job::Frame { value, pts } => self.frame(value, pts),
                Job::Repeat { pts } => self.repeat(pts),
                Job::Idle { .. } => Ok(()),
            };
            if let Err(e) = r {
                return self.stats.fail(e);
            }
            next_pts = Some(pts + 1);
            if self.ended {
                log::info!("GPU encoder: output finished");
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
                self.collect_one()?;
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
            self.collect_one()?;
        }
        Ok(())
    }

    /// Register slot `input` with this session on first use, and map it for encoding.
    fn mapped_input(&mut self, input: usize) -> anyhow::Result<*mut c_void> {
        if self.inputs.len() <= input {
            self.inputs.resize_with(input + 1, || None);
        }
        if self.inputs[input].is_none() {
            let handle = self
                .ring
                .slot_handle(input)
                .ok_or_else(|| anyhow::anyhow!("no NV12 handle for slot {input}"))?;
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
        let result = self.submit(input, bitstream, pts);
        self.stats.record_encode(started.elapsed());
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
            if s != _NVENCSTATUS_NV_ENC_SUCCESS && s != _NVENCSTATUS_NV_ENC_ERR_NEED_MORE_INPUT {
                check("encode", s)
                    .map_err(|e| anyhow::anyhow!("{e}: {}", self.enc.last_error()))?;
            }
        }
        // With look-ahead NVENC holds pictures back; collect only what can no longer be pending
        // (one bitstream slot stays free for the next picture).
        while !self.submissions.has_room() {
            self.collect_one()?;
        }
        Ok(())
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
        let keep_going = unsafe {
            let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            l.version = struct_ver(2) | (1 << 31);
            l.outputBitstream = self.bitstreams[step.bitstream];
            check("lock bitstream", lock(self.enc.enc, &mut l))?;
            let data = std::slice::from_raw_parts(
                l.bitstreamBufferPtr as *const u8,
                l.bitstreamSizeInBytes as usize,
            );
            self.stats
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            let base = *self.first_pts.get_or_insert(l.outputTimeStamp);
            let pts = l.outputTimeStamp.saturating_sub(base);
            if !data.is_empty() {
                // Once per session: the first real packet, with the measured cold-path time.
                self.report.first_packet();
            }
            // Decode order count, held back by the real reorder depth so dts never passes pts.
            let dts = self.submissions.collected as i64 - self.output_delay;
            let keyframe = l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_IDR
                || l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_I;
            let ok = data.is_empty()
                || (self.sink)(crate::Packet {
                    data,
                    pts,
                    dts,
                    keyframe,
                });
            check(
                "unlock bitstream",
                unlock(self.enc.enc, self.bitstreams[step.bitstream]),
            )?;
            let release = self.submissions.collect_finish(step);
            if release {
                if let Some(input) = self.inputs.get_mut(step.input).and_then(|i| i.as_mut()) {
                    if !input.mapped.is_null() {
                        check("unmap input", unmap(self.enc.enc, input.mapped))?;
                        input.mapped = std::ptr::null_mut();
                    }
                }
            }
            ok
        };
        // One reference per submission: the shared slot is one step closer to being rewritable.
        self.ring.release(step.input);
        if !keep_going {
            self.ended = true;
        }
        Ok(())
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
        while self.submissions.has_pending() && !self.ended {
            self.collect_one()?;
        }
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let f = &self.enc.api.f;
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
