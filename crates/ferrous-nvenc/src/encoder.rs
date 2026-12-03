//! Zero-copy NVENC encoding of the compositor's canvas (Windows).
//!
//! The canvas lives in a Direct3D 12 texture owned by wgpu. Each frame it is copied, GPU to GPU, into
//! one of a few textures shared with a Direct3D 11 device on the same graphics card. On that device
//! the GPU's video processor converts it to NV12 (BT.709, limited range, scaled if the output size
//! differs) and NVENC encodes it. Two shared fences keep the devices in step without the CPU waiting:
//! "ready" (D3D12 signals once a copy has landed, D3D11 waits for it) and "free" (D3D11 signals once
//! the video processor has read a slot; the render thread only reuses a slot that is free).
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
//! * An **input** holds a converted picture. A new frame writes one (with `VideoProcessorBlt`) only
//!   when no outstanding submission uses it, and the last collection unmaps it. A repeat submits the
//!   *same* input again while earlier submissions using it are still in flight. That is safe because
//!   the input is read-only from the moment it becomes the last picture: no later frame writes it
//!   until every submission that used it has been collected, and every submission is a read of the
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
//!    signals `ready` after copying into a canvas slot, the encoder thread waits for it before
//!    `VideoProcessorBlt`, then signals `free` so the canvas slot can be reused. The canvas slot is
//!    free as soon as the video processor has read it; NVENC completion is irrelevant to it. The
//!    NV12 input, by contrast, is free only when `input_refs` reaches zero (or, today, when the last
//!    submission using it is collected).
//! 5. **Failure path.** A failed/aborted encode must still unregister its events and unmap its
//!    inputs; `Worker::drop` is the backstop but cannot know which events are in flight, so the
//!    flush path must wait for every submitted entry before dropping.
//!
//! Call sites that would need changes (all on the encoder thread unless noted):
//!
//! - `Submissions::plan_frame` / `plan_repeat` / `Submissions::collect_finish` — wait on an
//!   input's events before a frame writes it, and on every event of the last submission before
//!   unmapping it (step 2).
//! - `Worker::encode` / `Worker::collect_one` — pass `completionEvent`, keep the map until the
//!   event, then unmap (steps 2–3).
//! - `Worker::flush` / `Worker::drop` — wait for in-flight events, unregister (step 5).
//! - `GpuEncoder::begin` / `submitted` — no change: they gate canvas slots by the `free` fence, not
//!   by NVENC. Keeping them non-blocking is what keeps the render thread clean.
//! - No change is needed in `ferrous-render` or `ferrous-engine` for the protocol above. The only
//!   engine touch would be exposing an async toggle next to `lookahead` in
//!   `ferrous-engine::zero_copy_config`; do that only once the protocol and a 4K two-session test
//!   exist.
//! - `ferrous-output` sees the same packets; async must not change packet order or timestamps.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, TrySendError};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12Fence, ID3D12Resource, D3D12_FENCE_FLAG_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1,
};

use crate::sys::*;
use crate::{check, struct_ver, Api, Codec, Config, Rate, Sink, Stats};

/// Shared canvas slots: one being written, one being converted, one spare.
///
/// This ring is about the D3D12→D3D11 copy, not about NVENC's input pool (which lives on the encoder
/// thread and is sized by [`Config::input_pool_size`]). The fence protocol is unchanged: a slot is
/// reused only once the `free` fence has reached the value that was signalled for its last copy.
const SLOTS: usize = 3;
/// GENERIC_ALL, for shared handles.
const GENERIC_ALL: u32 = 0x1000_0000;

enum Job {
    /// The canvas is in `slot` once the ready fence reaches `ready`.
    Frame { slot: usize, ready: u64, pts: u64 },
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

/// The first of the `SLOTS` canvas slots that is free, scanning from `next`. A slot is free when
/// the encoder has signalled `free` at least to the value stored for its last copy (`last_use`).
fn free_slot(last_use: &[u64; SLOTS], next: usize, done: u64) -> Option<usize> {
    (0..SLOTS)
        .map(|k| (next + k) % SLOTS)
        .find(|&slot| last_use[slot] <= done)
}

// SAFETY: D3D11/D3D12 devices, textures and fences are free-threaded COM objects; each is used by one
// thread at a time here (the immediate context only ever on the encoder thread).
struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}

/// The render thread's half: owns the shared slots and decides which one to fill each frame.
pub struct GpuEncoder {
    slots: Vec<ID3D12Resource>,
    last_use: [u64; SLOTS],
    ready: ID3D12Fence,
    free: ID3D12Fence,
    value: u64,
    next: usize,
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

/// A frame the render thread is about to copy into a slot.
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    pub slot: usize,
    pub value: u64,
}

impl GpuEncoder {
    /// Sets up the shared slots, the D3D11 device on the same GPU and the NVENC session.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new(
        d3d12: &ID3D12Device,
        config: Config,
        sink: Sink,
        hold_static: bool,
    ) -> anyhow::Result<Self> {
        let api = Arc::new(Api::load()?);
        let luid: LUID = d3d12.GetAdapterLuid();
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(luid)?;
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device: ID3D11Device = device.ok_or_else(|| anyhow::anyhow!("no D3D11 device"))?;
        let context: ID3D11DeviceContext =
            context.ok_or_else(|| anyhow::anyhow!("no D3D11 context"))?;
        let device5: ID3D11Device5 = device.cast()?;
        let context4: ID3D11DeviceContext4 = context.cast()?;

        // Fences, created on D3D12 (shared) and opened on D3D11.
        let ready: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
        let free: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
        let open_fence = |f: &ID3D12Fence| -> anyhow::Result<ID3D11Fence> {
            let h = d3d12.CreateSharedHandle(f, None, GENERIC_ALL, PCWSTR::null())?;
            let mut out: Option<ID3D11Fence> = None;
            let r = device5.OpenSharedFence(h, &mut out);
            let _ = CloseHandle(h);
            r?;
            out.ok_or_else(|| anyhow::anyhow!("couldn't open a shared fence"))
        };
        let ready11 = open_fence(&ready)?;
        let free11 = open_fence(&free)?;

        // Shared BGRA canvas slots, created on D3D11 and opened on D3D12.
        let (iw, ih) = config.input;
        let bgra_desc = D3D11_TEXTURE2D_DESC {
            Width: iw,
            Height: ih,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                as u32,
        };
        let mut slots11 = Vec::new();
        let mut slots12 = Vec::new();
        for _ in 0..SLOTS {
            let mut tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&bgra_desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| anyhow::anyhow!("no slot texture"))?;
            let h = tex.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                0x8000_0001,
                PCWSTR::null(),
            )?;
            let mut res: Option<ID3D12Resource> = None;
            let r = d3d12.OpenSharedHandle(h, &mut res);
            let _ = CloseHandle(h);
            r?;
            slots12.push(res.ok_or_else(|| anyhow::anyhow!("couldn't open a slot on D3D12"))?);
            slots11.push(tex);
        }

        // Video processor: BGRA (sRGB-encoded, full range) -> NV12 (BT.709, limited range), scaling.
        let (ow, oh) = config.output;
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext1 = context.cast()?;
        let rate = DXGI_RATIONAL {
            Numerator: config.fps.max(1),
            Denominator: 1,
        };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: iw,
            InputHeight: ih,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let vp_enum = vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = vdev.CreateVideoProcessor(&vp_enum, 0)?;
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        vctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        let mut in_views = Vec::new();
        for t in &slots11 {
            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut v = None;
            vdev.CreateVideoProcessorInputView(t, &vp_enum, &desc, Some(&mut v))?;
            in_views.push(v.ok_or_else(|| anyhow::anyhow!("no input view"))?);
        }

        // NVENC session on the D3D11 device, and its pool of NV12 inputs and bitstream buffers.
        let session = Session::open(api.clone(), device.as_raw())?;
        // Look-ahead is a depth now: 0 for live streams, 8 for recordings by default (see Config).
        // The old fixed depth was 20, which held 12 more pictures back at the cost of latency and
        // VRAM and did not buy a visible quality difference on the presets Ferrous ships.
        let lookahead = config.lookahead_depth() as u16;
        let bframes = config.effective_bframes();
        // B-frames + look-ahead + 2. The extras and the minimum are explained on Config and in
        // `input_pool_size_for`: one entry is being submitted, one is waiting to be collected, the
        // rest cover the B-frame reorder queue and the look-ahead window. This is the most the
        // synchronous API needs, not a quality knob.
        let pool = config.input_pool_size();
        let enc = session.initialize(&config, lookahead, bframes)?;
        let nv12_desc = D3D11_TEXTURE2D_DESC {
            Width: ow,
            Height: oh,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        // The NV12 inputs are written by the video processor and re-read by repeats; the bitstream
        // buffers belong to submissions, not inputs (see "Static repeats" in the module docs). Both
        // rings have `pool` entries, so at most `pool - 1` submissions are in flight and the next
        // bitstream slot is always one whose packet has been collected.
        let mut inputs = Vec::new();
        for _ in 0..pool {
            let mut tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&nv12_desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| anyhow::anyhow!("no NV12 texture"))?;
            let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut view = None;
            vdev.CreateVideoProcessorOutputView(&tex, &vp_enum, &desc, Some(&mut view))?;
            let registered = enc.register(tex.as_raw(), ow, oh)?;
            inputs.push(NvInput {
                _tex: tex,
                view: view.ok_or_else(|| anyhow::anyhow!("no output view"))?,
                registered,
                mapped: std::ptr::null_mut(),
                buffer_format: _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12,
            });
        }
        let mut bitstreams = Vec::with_capacity(pool);
        for _ in 0..pool {
            bitstreams.push(enc.bitstream_buffer()?);
        }
        let submissions = Submissions::new(pool);

        let stats = Arc::new(Stats::default());
        let force_key = Arc::new(AtomicBool::new(false));
        let (tx, rx) = crossbeam_channel::bounded::<Job>(SLOTS + 2);
        let worker = Worker {
            enc,
            force_key: force_key.clone(),
            context: context.clone(),
            context4,
            vctx,
            vp,
            in_views,
            ready11,
            free11,
            inputs,
            bitstreams,
            submissions,
            first: true,
            first_pts: None,
            output_delay: i64::from(bframes),
            ended: false,
            stats: stats.clone(),
            sink,
            output: (ow, oh),
            _slots11: slots11,
            _device: device,
            _api: api,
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
            "GPU encoder: {:?} {}x{} -> {}x{} at {} fps, {:?}, p{}, look-ahead {}, B-frames {}, {} NV12 inputs ({} MiB)",
            config.codec,
            iw,
            ih,
            ow,
            oh,
            config.fps,
            config.rate,
            config.preset,
            lookahead,
            bframes,
            pool,
            (pool as u64 * u64::from(ow) * u64::from(oh) * 3 / 2) / (1024 * 1024)
        );
        // One line per session, so the log states the latency trade-off that was actually chosen
        // (including a FERROUS_NVENC_LOOKAHEAD override) without needing a PIX trace.
        log::info!(
            "GPU encoder latency settings: {}",
            config.latency_settings()
        );
        Ok(Self {
            slots: slots12,
            last_use: [0; SLOTS],
            ready,
            free,
            value: 0,
            next: 0,
            sent_pts: None,
            hold_static,
            force_key,
            tx: Some(tx),
            thread: Some(thread),
            stats,
            config,
        })
    }

    /// The shared slot textures, for the renderer to wrap and copy into.
    pub fn slot_resources(&self) -> &[ID3D12Resource] {
        &self.slots
    }

    /// The fence the renderer's queue must signal (with [`Pending::value`]) after its copy.
    pub fn ready_fence(&self) -> &ID3D12Fence {
        &self.ready
    }

    /// False once the encoder thread has stopped (the output ended or encoding failed).
    pub fn is_alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// The slot to copy this frame into, or `None` when the encoder hasn't finished with any of
    /// them yet (it is behind; the frame is left out and repeated instead).
    ///
    /// All `SLOTS` slots are scanned, starting at the one after the last submission, not only
    /// `next`: a slot whose fence has completed is free even if the worker is still busy with a
    /// later one, and using it avoids a needless skip. The fence check is the whole protocol; the
    /// scan only chooses among slots that are already free.
    pub fn begin(&mut self) -> Option<Pending> {
        if !self.is_alive() {
            return None;
        }
        // SAFETY: reading a fence's completed value is always allowed.
        let done = unsafe { self.free.GetCompletedValue() };
        let Some(slot) = free_slot(&self.last_use, self.next, done) else {
            self.stats.skipped.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        self.value += 1;
        Some(Pending {
            slot,
            value: self.value,
        })
    }

    /// The copy for `p` has been submitted (with the ready fence signalled after it).
    pub fn submitted(&mut self, p: Pending, pts: u64) {
        self.last_use[p.slot] = p.value;
        self.next = (p.slot + 1) % SLOTS;
        self.send(Job::Frame {
            slot: p.slot,
            ready: p.value,
            pts,
        });
    }

    /// Called once per output frame after the program picture was produced: if no new frame was
    /// sent for `pts` (a static scene, or the encoder was behind), the previous one is encoded again,
    /// so the video stays exactly one frame per tick and in step with the audio.
    ///
    /// A link that holds static frames instead sends an [`Job::Idle`]: the receiver keeps the last
    /// picture and the GPU does nothing.
    pub fn tick(&mut self, pts: u64) {
        if self.sent_pts.is_some_and(|s| s < pts) {
            if self.hold_static {
                self.send(Job::Idle { pts });
            } else {
                self.send(Job::Repeat { pts });
            }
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
    }

    /// Whether this encoder holds its last picture on unchanged frames (see [`Job::Idle`]).
    pub fn hold_static(&self) -> bool {
        self.hold_static
    }

    fn send(&mut self, job: Job) {
        let pts = match &job {
            Job::Frame { pts, .. } | Job::Repeat { pts } | Job::Idle { pts } => *pts,
        };
        let Some(tx) = &self.tx else { return };
        match tx.try_send(job) {
            Ok(()) => self.sent_pts = Some(pts),
            // Shouldn't happen (slots gate the frames), but a full queue must not block rendering.
            Err(TrySendError::Full(_)) => {
                self.stats.skipped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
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
        let tuning = NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY;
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
        rc.multiPass = if !cfg.multipass {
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

/// One NVENC input (an NV12 texture) without a bitstream of its own.
struct NvInput {
    /// Owned so the registered resource and output view stay alive for the session's lifetime.
    _tex: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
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
    /// A new picture: write the canvas into `input` with `VideoProcessorBlt`, then encode it.
    Convert { input: usize, bitstream: usize },
    /// The same picture again: encode `input` unchanged, with no NV12 copy.
    ReEncode { input: usize, bitstream: usize },
}

/// The input and bitstream rings, with the lifetime rules that keep them safe.
///
/// This is deliberately hardware-free so the rules can be tested without an NVIDIA GPU.
struct Submissions {
    /// Outstanding submissions that use each input texture. An input may be written again only
    /// when this is zero (the last collection also unmapped it).
    input_refs: Vec<u32>,
    /// Input used by the in-flight submission whose bitstream slot this is.
    in_flight_inputs: Vec<usize>,
    /// Where the next free-input scan starts, so moving frames rotate through the pool.
    next_input: usize,
    /// Submissions made and packets collected. These are also the counts `pts`/`dts` use.
    submitted: u64,
    collected: u64,
    /// Input holding the most recent picture; repeats re-submit this one unchanged.
    last_input: Option<usize>,
}

/// One packet whose bitstream still has to be collected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CollectStep {
    input: usize,
    bitstream: usize,
}

impl Submissions {
    fn new(inputs: usize) -> Self {
        assert!(inputs > 0, "an encoder needs at least one NV12 input");
        Self {
            input_refs: vec![0; inputs],
            in_flight_inputs: vec![usize::MAX; inputs],
            next_input: 0,
            submitted: 0,
            collected: 0,
            last_input: None,
        }
    }

    /// There is a bitstream slot whose previous packet has been collected.
    fn has_room(&self) -> bool {
        self.submitted - self.collected < self.in_flight_inputs.len() as u64
    }

    fn has_pending(&self) -> bool {
        self.collected < self.submitted
    }

    /// Plan a new picture, writing an input that no outstanding submission uses.
    fn plan_frame(&mut self) -> Option<Plan> {
        if !self.has_room() {
            return None;
        }
        let n = self.input_refs.len();
        let input = (0..n)
            .map(|k| (self.next_input + k) % n)
            .find(|&i| self.input_refs[i] == 0)?;
        self.next_input = (input + 1) % n;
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
    context: ID3D11DeviceContext,
    context4: ID3D11DeviceContext4,
    vctx: ID3D11VideoContext1,
    vp: ID3D11VideoProcessor,
    in_views: Vec<ID3D11VideoProcessorInputView>,
    ready11: ID3D11Fence,
    free11: ID3D11Fence,
    inputs: Vec<NvInput>,
    /// One buffer per in-flight submission. A slot is reused only after its packet was collected.
    bitstreams: Vec<*mut c_void>,
    submissions: Submissions,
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
    sink: Sink,
    output: (u32, u32),
    _slots11: Vec<ID3D11Texture2D>,
    _device: ID3D11Device,
    _api: Arc<Api>,
}

impl Worker {
    fn run(&mut self, rx: Receiver<Job>) {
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
                Job::Frame { slot, ready, pts } => self.frame(slot, ready, pts),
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

    fn frame(&mut self, slot: usize, ready: u64, pts: u64) -> anyhow::Result<()> {
        self.make_room()?;
        let Some(Plan::Convert { input, bitstream }) = self.submissions.plan_frame() else {
            anyhow::bail!("no free NV12 input for a frame");
        };
        // SAFETY: all objects belong to this device; the stream struct's views are released below.
        unsafe {
            self.context4.Wait(&self.ready11, ready)?;
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.in_views[slot].clone())),
                ..Default::default()
            };
            let streams = [stream];
            let r = self
                .vctx
                .VideoProcessorBlt(&self.vp, &self.inputs[input].view, 0, &streams);
            let [mut stream] = streams;
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r?;
            // The canvas slot may be overwritten once the conversion above has run.
            self.context4.Signal(&self.free11, ready)?;
            self.context.Flush();
        }
        self.encode(input, bitstream, pts)?;
        self.stats.frames.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn repeat(&mut self, pts: u64) -> anyhow::Result<()> {
        // Re-submit the input that already holds the picture. No `CopyResource`, no
        // `VideoProcessorBlt`: the input is immutable until every submission that used it has been
        // collected, and the bitstream ring gives this submission a buffer whose previous packet
        // was already delivered (see `Submissions` and "Static repeats" in the module docs).
        self.make_room()?;
        let Some(Plan::ReEncode { input, bitstream }) = self.submissions.plan_repeat() else {
            // No picture has been encoded yet (the output just started); there is nothing to repeat.
            return Ok(());
        };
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

    fn encode(&mut self, input: usize, bitstream: usize, pts: u64) -> anyhow::Result<()> {
        let f = &self.enc.api.f;
        let (map, encode) = (
            f.nvEncMapInputResource
                .ok_or_else(|| anyhow::anyhow!("no map entry"))?,
            f.nvEncEncodePicture
                .ok_or_else(|| anyhow::anyhow!("no encode entry"))?,
        );
        // SAFETY: the texture was registered with this session. It is either free (a frame just
        // wrote it) or the last picture, which is immutable while repeats read it; either way the
        // mapping is already valid or can be created now.
        unsafe {
            if self.inputs[input].mapped.is_null() {
                let mut m: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
                m.version = struct_ver(4);
                m.registeredResource = self.inputs[input].registered;
                check("map input", map(self.enc.enc, &mut m))?;
                self.inputs[input].mapped = m.mappedResource;
                self.inputs[input].buffer_format = m.mappedBufferFmt;
            }
            let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
            p.version = struct_ver(7) | (1 << 31);
            p.inputWidth = self.output.0;
            p.inputHeight = self.output.1;
            p.inputPitch = self.output.0;
            p.inputBuffer = self.inputs[input].mapped;
            p.outputBitstream = self.bitstreams[bitstream];
            p.bufferFmt = self.inputs[input].buffer_format;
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
            if release && !self.inputs[step.input].mapped.is_null() {
                check(
                    "unmap input",
                    unmap(self.enc.enc, self.inputs[step.input].mapped),
                )?;
                self.inputs[step.input].mapped = std::ptr::null_mut();
            }
            ok
        };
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
        // SAFETY: releases this session's resources before the session itself (dropped after).
        unsafe {
            for input in &self.inputs {
                if !input.mapped.is_null() {
                    if let Some(u) = f.nvEncUnmapInputResource {
                        u(self.enc.enc, input.mapped);
                    }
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

    #[test]
    fn a_static_scene_repeats_without_copying_or_skipping() {
        // Five inputs/bitstreams, the shape of a live pool without look-ahead.
        let mut s = Submissions::new(5);
        let Plan::Convert { input: picture, .. } = s.plan_frame().expect("first picture") else {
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
            let free: Vec<bool> = s.input_refs.iter().map(|&n| n == 0).collect();
            let plan = s.plan_frame().expect("a moving frame must not be skipped");
            assert!(matches!(plan, Plan::Convert { .. }));
            let input = input_of(plan);
            assert!(
                free[input],
                "a frame was written into an input that was still in flight"
            );
        }
    }

    #[test]
    fn bitstreams_are_not_reused_until_their_packet_is_collected() {
        let mut s = Submissions::new(3);
        let mut in_flight = [false; 3];
        for _ in 0..3 {
            let plan = s.plan_frame().expect("room for three submissions");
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
        let plan = s.plan_frame().expect("room after a collection");
        assert_eq!(bitstream_of(plan), 0);
    }

    #[test]
    fn an_input_is_released_only_after_its_last_submission_is_collected() {
        let mut s = Submissions::new(3);
        let Plan::Convert { input: picture, .. } = s.plan_frame().unwrap() else {
            panic!("first picture");
        };
        s.plan_repeat().unwrap();
        s.plan_repeat().unwrap();
        assert_eq!(s.input_refs[picture], 3);

        // Free one bitstream/input without touching the picture: a new frame must then use another
        // input rather than write the one three submissions are still reading.
        collect_oldest(&mut s);
        assert_eq!(s.input_refs[picture], 2);
        let plan = s.plan_frame().expect("another input is free");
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
        s.plan_frame().unwrap();
        while !s.has_room() {
            collect_oldest(&mut s);
        }
        s.plan_repeat().unwrap();
        assert!(!s.has_room());
        assert_eq!(s.plan_repeat(), None);
        collect_oldest(&mut s);
        assert!(s.has_room());
    }
}

#[cfg(test)]
mod catch_up_tests {
    use super::{catch_up, free_slot, SLOTS};

    #[test]
    fn a_short_gap_is_filled_and_a_long_hold_is_not() {
        assert_eq!(catch_up(Some(10), 13), Some(10..13));
        assert_eq!(catch_up(Some(10), 18), Some(10..18));
        // A held or paused output: never burst a backlog of duplicate encodes.
        assert_eq!(catch_up(Some(10), 19), None);
        assert_eq!(catch_up(None, 19), None);
    }

    #[test]
    fn slot_scan_uses_any_free_slot_not_only_next() {
        let mut use_of = [0u64; SLOTS];
        // All free: the walk starts at `next`, so the ring still rotates.
        assert_eq!(free_slot(&use_of, 0, 0), Some(0));
        assert_eq!(free_slot(&use_of, 2, 0), Some(2));
        // `next` is still in use, the one after it is free: use it instead of skipping the frame.
        use_of[0] = 7;
        assert_eq!(free_slot(&use_of, 0, 6), Some(1));
        // Fence values are inclusive: the encoder signalling 7 means slot 0 is reusable.
        assert_eq!(free_slot(&use_of, 0, 7), Some(0));
        // A busy slot behind `next` is skipped, and the wrap is honoured.
        use_of = [7, 8, 9];
        assert_eq!(free_slot(&use_of, 1, 7), Some(0));
        // Nothing free: the caller skips and repeats.
        assert_eq!(free_slot(&use_of, 0, 6), None);
    }
}
