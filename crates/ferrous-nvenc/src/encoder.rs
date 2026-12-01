//! Zero-copy NVENC encoding of the compositor's canvas (Windows).
//!
//! By default the canvas lives in a Direct3D 12 texture owned by wgpu. Each frame it is copied, GPU
//! to GPU, into one of a few textures shared with a Direct3D 11 device on the same graphics card. On
//! that device the GPU's video processor converts it to NV12 (BT.709, limited range, scaled if the
//! output size differs) and NVENC encodes it. Two shared fences keep the devices in step without the
//! CPU waiting: "ready" (D3D12 signals once a copy has landed, D3D11 waits for it) and "free" (D3D11
//! signals once the video processor has read a slot; the render thread only reuses a slot that is
//! free).
//!
//! When the compositor can produce NV12 at the output geometry, [`GpuEncoder::new_with_nv12_slots`]
//! allocates the shared NV12 ring itself and exposes it to D3D12; the encoder then copies NV12 -> NV12
//! into its registered surface and the video processor is never created. That removes a full
//! BGRA -> NV12 pass per encoder. [`GpuEncoder::new_with_shared_nv12`] accepts externally owned NV12
//! textures (created on a D3D11 device and shared by NT handle). Both paths fall back to the BGRA
//! canvas, with a log line, when the shared texture cannot be used.
//!
//! The encoder runs on its own thread and hands each compressed frame to a sink, which in Ferrous is
//! an FFmpeg process that only muxes (`-c:v copy`). This is the path OBS takes: the picture never
//! visits system memory, and no raw frames go through a pipe.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12Fence, ID3D12Resource, D3D12_FENCE_FLAG_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIKeyedMutex, IDXGIResource1,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
};

use crate::sys::*;
use crate::{
    check, struct_ver, Api, Codec, Config, EncoderOptions, Multipass, Priority, Rate,
    ReconfigurePlan, Reconfigured, Sink, SplitEncode, SplitMode, Stats, Tuning,
};

/// How long the render thread waits for the encoder thread to acknowledge a reconfigure. The call
/// itself takes microseconds; the bound keeps a wedged encoder from stalling rendering for long.
const RECONFIGURE_TIMEOUT: Duration = Duration::from_secs(1);
/// GENERIC_ALL, for shared handles.
const GENERIC_ALL: u32 = 0x1000_0000;

enum Job {
    /// The canvas is in `slot` once the ready fence reaches `ready`.
    Frame { slot: usize, ready: u64, pts: u64 },
    /// No new picture this tick (a static scene): encode the previous one again.
    Repeat { pts: u64 },
    /// The session's owner (the encoder thread) applies a new bitrate/rate-control recipe and
    /// answers with whether it could be done in place or needs a new session.
    Reconfigure {
        config: Config,
        reply: Sender<anyhow::Result<Reconfigured>>,
    },
}

// SAFETY: D3D11/D3D12 devices, textures and fences are free-threaded COM objects; each is used by one
// thread at a time here (the immediate context only ever on the encoder thread).
struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}

/// How the encoder is fed its pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    /// The shared BGRA canvas slots: the renderer copies the finished canvas into one, and the
    /// GPU's video processor converts it to NV12 (BT.709, limited range) per encoder.
    Canvas,
    /// A compositor NV12 texture at the output geometry, shared by NT handle. The worker copies
    /// NV12 -> NV12 into the registered surface and encodes it, so no video-processor pass runs.
    SharedNv12,
}

/// The compositor's NV12 pictures, offered to [`GpuEncoder::new_with_shared_nv12`].
///
/// Every texture must be `Config::output` in size, `DXGI_FORMAT_NV12`, BT.709 limited range, and
/// created on a **D3D11** device with `D3D11_RESOURCE_MISC_SHARED_NTHANDLE` (plus
/// `D3D11_RESOURCE_MISC_SHARED`) so that `IDXGIResource1::CreateSharedHandle` produced the handle.
/// Current NVIDIA drivers refuse `ID3D11Device1::OpenSharedResource1` on a D3D12-created texture
/// (`E_INVALIDARG`), so a D3D12 compositor should use [`GpuEncoder::new_with_nv12_slots`] instead,
/// where the encoder allocates the ring and shares it the other way.
///
/// The encoder only reads these textures: it copies each picture into its own registered surface, so
/// the producer may overwrite a texture as soon as the encoder's free fence has passed the value it
/// signalled for that picture.
///
/// One handle gives a single slot (the producer can run one picture ahead); two or more give the
/// same pipelining the BGRA canvas slots have. The renderer picks a slot with
/// [`GpuEncoder::begin`] and signals [`GpuEncoder::ready_fence`] once its queue has finished writing
/// that texture, exactly as it does for the BGRA canvas. A texture created with a D3D11 keyed mutex
/// is detected and key 0 is acquired around each copy as well.
#[derive(Clone, Debug, Default)]
pub struct SharedNv12 {
    /// NT handles (`IDXGIResource1::CreateSharedHandle`) of D3D11 NV12 textures at `Config::output`.
    pub handles: Vec<HANDLE>,
}

/// Which input the constructor is asked to build.
#[derive(Clone, Copy)]
enum RequestedInput<'a> {
    /// Shared BGRA canvas slots and the BGRA -> NV12 video processor (the historical path).
    Canvas,
    /// NV12 textures the caller created on a D3D11 device and shared by NT handle.
    External(&'a SharedNv12),
    /// An NV12 ring the encoder allocates on its D3D11 device and exposes to D3D12.
    OwnedNv12,
}

/// The render thread's half: owns the shared slots and decides which one to fill each frame.
pub struct GpuEncoder {
    slots: Vec<ID3D12Resource>,
    last_use: Vec<u64>,
    ready: ID3D12Fence,
    free: ID3D12Fence,
    value: u64,
    next: usize,
    /// Highest pts sent to the encoder thread.
    sent_pts: Option<u64>,
    tx: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    pub stats: Arc<Stats>,
    pub config: Config,
    /// What split-frame encoding the session negotiated (for logs and tests).
    pub split: SplitMode,
    /// NVENC engines on this GPU (1 means split encoding is impossible).
    pub engines: i32,
    /// The worker priority in effect (`Auto` resolved to a concrete value).
    pub priority: Priority,
    /// Whether the session takes BGRA canvas copies or shared NV12 pictures.
    input: InputMode,
    /// The encoder-owned NV12 ring exposed to D3D12 in [`InputMode::SharedNv12`] when the encoder
    /// allocated it ([`GpuEncoder::new_with_nv12_slots`]); empty otherwise.
    nv12_slots: Vec<ID3D12Resource>,
}

/// A frame the render thread is about to copy into a slot.
pub struct Pending {
    pub slot: usize,
    pub value: u64,
}

/// The first render slot at or after `start` that the encoder has finished with, if any.
///
/// Scanning (rather than only looking at `start`) matters when the slot in hand happens to be the
/// one the encoder still holds: another slot is often free and a frame can be drawn into it
/// instead of being skipped.
fn free_slot(last_use: &[u64], done: u64, start: usize) -> Option<usize> {
    let n = last_use.len();
    if n == 0 {
        return None;
    }
    (0..n)
        .map(|k| (start % n + k) % n)
        .find(|&slot| last_use[slot] <= done)
}

/// The first input pool entry at or after `start` that no submitted picture still reads, if any.
fn free_input(refs: &[u32], start: usize) -> Option<usize> {
    let n = refs.len();
    if n == 0 {
        return None;
    }
    (0..n).map(|k| (start % n + k) % n).find(|&i| refs[i] == 0)
}

/// The bitstream slot a picture uses: a ring over the output pool, in submission order.
fn output_slot(submitted: u64, pool: usize) -> usize {
    (submitted % pool.max(1) as u64) as usize
}

impl GpuEncoder {
    /// Sets up the shared slots, the D3D11 device on the same GPU and the NVENC session, with the
    /// default [`EncoderOptions`] (four slots, split encoding left to the driver, high-priority
    /// worker).
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new(d3d12: &ID3D12Device, config: Config, sink: Sink) -> anyhow::Result<Self> {
        // SAFETY: the caller guarantees the device.
        unsafe { Self::new_with(d3d12, config, EncoderOptions::default(), sink) }
    }

    /// [`GpuEncoder::new`] with explicit [`EncoderOptions`].
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new_with(
        d3d12: &ID3D12Device,
        config: Config,
        options: EncoderOptions,
        sink: Sink,
    ) -> anyhow::Result<Self> {
        // SAFETY: the caller guarantees the device.
        unsafe { Self::build(d3d12, config, options, sink, RequestedInput::Canvas) }
    }

    /// Like [`GpuEncoder::new_with`], but fed by caller-owned NV12 pictures.
    ///
    /// The handles must come from NV12 textures created on a D3D11 device on the encoder's adapter
    /// (see [`SharedNv12`]); this is the path for a D3D11 producer. A D3D12 compositor should use
    /// [`GpuEncoder::new_with_nv12_slots`] instead, because D3D11 cannot open D3D12-created textures
    /// on current NVIDIA drivers.
    ///
    /// When every handle opens as an NV12 texture of `config.output`, the worker copies each
    /// picture NV12 -> NV12 into its registered surface and encodes it: one GPU copy per encoder
    /// instead of the BGRA canvas copy plus a video-processor BGRA -> NV12 pass. The colour matrix
    /// and range signalled in the stream do not change (BT.709, limited), so the producer must hand
    /// over BT.709 limited-range NV12.
    ///
    /// When the shared texture cannot be opened (bad handle, wrong format or size, a different
    /// GPU), the encoder logs why and builds the normal BGRA canvas path for this session. It never
    /// fails the stream because of the shared input; call [`GpuEncoder::input_mode`] afterwards to
    /// see which path was taken and feed the encoder accordingly.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device. Every handle in `shared` must stay valid until
    /// this call returns; the encoder opens its own references and closes none of them.
    pub unsafe fn new_with_shared_nv12(
        d3d12: &ID3D12Device,
        config: Config,
        options: EncoderOptions,
        shared: &SharedNv12,
        sink: Sink,
    ) -> anyhow::Result<Self> {
        // SAFETY: the caller guarantees the device and handles.
        unsafe {
            Self::build(
                d3d12,
                config,
                options,
                sink,
                RequestedInput::External(shared),
            )
        }
    }

    /// Like [`GpuEncoder::new_with`], but the encoder allocates a ring of shared NV12 textures
    /// itself and exposes it to the compositor's D3D12 device through
    /// [`GpuEncoder::nv12_resources`].
    ///
    /// This is the path a D3D12 compositor uses: the textures are created on the encoder's D3D11
    /// device (the direction that shares reliably on current NVIDIA drivers) and opened on D3D12
    /// with [`ID3D12Device::OpenSharedHandle`]. The renderer writes NV12 at the output geometry into
    /// `nv12_resources()[pending.slot]` on its D3D12 queue, signals [`GpuEncoder::ready_fence`], and
    /// calls [`GpuEncoder::submitted`]; the worker copies NV12 -> NV12 into its registered surface
    /// and encodes, with no video-processor pass. The encoder's free fence gates slot reuse exactly
    /// as it does for the BGRA canvas.
    ///
    /// `options.slots` sets the ring depth. If the ring cannot be created or opened, the encoder
    /// logs why and falls back to the BGRA canvas path for this session; check
    /// [`GpuEncoder::input_mode`] before feeding pictures.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new_with_nv12_slots(
        d3d12: &ID3D12Device,
        config: Config,
        options: EncoderOptions,
        sink: Sink,
    ) -> anyhow::Result<Self> {
        // SAFETY: the caller guarantees the device.
        unsafe { Self::build(d3d12, config, options, sink, RequestedInput::OwnedNv12) }
    }

    unsafe fn build(
        d3d12: &ID3D12Device,
        config: Config,
        options: EncoderOptions,
        sink: Sink,
        requested: RequestedInput<'_>,
    ) -> anyhow::Result<Self> {
        let options = options.sanitized();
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

        let (iw, ih) = config.input;
        let (ow, oh) = config.output;

        // The NV12 input, when one was asked for: build it first, because success means no canvas
        // slots and no video processor are needed at all. Any failure falls back to the canvas.
        let mut nv12_slots12 = Vec::new();
        let shared_nv12 = match requested {
            RequestedInput::Canvas => None,
            RequestedInput::External(s) => match unsafe { open_shared_nv12(&device, s, ow, oh) } {
                Ok(feed) => Some(feed),
                Err(e) => {
                    log::warn!(
                        "GPU encoder: shared NV12 input unavailable ({e}); using the BGRA canvas \
                         and the video processor for this session"
                    );
                    None
                }
            },
            RequestedInput::OwnedNv12 => {
                match unsafe { create_nv12_slots(d3d12, &device, options.slots, ow, oh) } {
                    Ok((sources, resources)) => {
                        log::info!(
                            "GPU encoder: NV12 input ring: {} slot(s) of {ow}x{oh} created on D3D11 \
                             and shared to D3D12 (nv12_resources())",
                            resources.len()
                        );
                        nv12_slots12 = resources;
                        Some(SharedNv12Feed {
                            keyed: vec![None; sources.len()],
                            resources: sources,
                        })
                    }
                    Err(e) => {
                        log::warn!(
                            "GPU encoder: own NV12 ring unavailable ({e}); using the BGRA canvas \
                             and the video processor for this session"
                        );
                        None
                    }
                }
            }
        };
        let input = if shared_nv12.is_some() {
            InputMode::SharedNv12
        } else {
            InputMode::Canvas
        };

        // Canvas mode: shared BGRA slots, created on D3D11 and opened on D3D12, and the video
        // processor that turns them into NV12. Skipped entirely when the shared NV12 input opened.
        let mut slots11 = Vec::new();
        let mut slots12 = Vec::new();
        let mut canvas: Option<CanvasSetup> = None;
        let slot_count = match &shared_nv12 {
            Some(feed) => feed.resources.len(),
            None => {
                let slot_count = options.slots;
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
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0
                        | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                        as u32,
                };
                for _ in 0..slot_count {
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
                    slots12
                        .push(res.ok_or_else(|| anyhow::anyhow!("couldn't open a slot on D3D12"))?);
                    slots11.push(tex);
                }

                // Video processor: BGRA (sRGB-encoded, full range) -> NV12 (BT.709, limited range),
                // scaling.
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
                vctx.VideoProcessorSetStreamColorSpace1(
                    &vp,
                    0,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
                vctx.VideoProcessorSetOutputColorSpace1(
                    &vp,
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                );
                let mut views = Vec::new();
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
                    views.push(v.ok_or_else(|| anyhow::anyhow!("no input view"))?);
                }
                canvas = Some(CanvasSetup {
                    vdev,
                    vp_enum,
                    vctx,
                    vp,
                    views,
                });
                slot_count
            }
        };

        // NVENC session on the D3D11 device, and its pool of NV12 inputs and bitstream buffers.
        let session = Session::open(api.clone(), device.as_raw())?;
        let lookahead = config.effective_lookahead_depth();
        let bframes = config.effective_bframes();
        let pool = surface_count(lookahead, bframes);
        let enc = session.initialize(&config, &options)?;
        let split = enc.split;
        let engines = enc.engines;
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
        let mut frames = Vec::new();
        let mut outs = Vec::new();
        for _ in 0..pool {
            let mut tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&nv12_desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| anyhow::anyhow!("no NV12 texture"))?;
            // The video-processor output view exists only on the BGRA path; the shared NV12 path
            // copies into the registered surface, which needs no view.
            let view = match &canvas {
                Some(c) => {
                    let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                        },
                    };
                    let mut view = None;
                    c.vdev.CreateVideoProcessorOutputView(
                        &tex,
                        &c.vp_enum,
                        &desc,
                        Some(&mut view),
                    )?;
                    Some(view.ok_or_else(|| anyhow::anyhow!("no output view"))?)
                }
                None => None,
            };
            let registered = enc.register(tex.as_raw(), ow, oh)?;
            frames.push(NvFrame {
                resource: tex.cast()?,
                _tex: tex,
                _view: view,
                registered,
                mapped: std::ptr::null_mut(),
                mapped_fmt: _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12,
            });
            outs.push(OutSlot {
                bitstream: enc.bitstream_buffer()?,
                input: 0,
            });
        }

        let feed = match shared_nv12 {
            Some(feed) => Feed::SharedNv12(feed),
            None => {
                let c = canvas.ok_or_else(|| anyhow::anyhow!("no canvas input setup"))?;
                Feed::Canvas {
                    vctx: c.vctx,
                    vp: c.vp,
                    views: c.views,
                }
            }
        };

        let stats = Arc::new(Stats::default());
        let (tx, rx) = crossbeam_channel::bounded::<Job>(slot_count + 2);
        let effective_priority = options.priority.effective();
        let worker = Worker {
            enc,
            context: context.clone(),
            context4,
            feed,
            ready11,
            free11,
            frames,
            input_refs: vec![0; pool],
            outs,
            pending: Vec::new(),
            progress: Progress::default(),
            last_input: None,
            first: true,
            first_pts: None,
            bframes,
            ended: false,
            stats: stats.clone(),
            sink,
            output: (ow, oh),
            priority: effective_priority,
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
                w.prepare();
                w.run(rx);
            })?;
        log::info!(
            "GPU encoder: {:?} {}x{} -> {}x{} at {} fps, {:?}, p{}, {:?} tuning, \
             look-ahead {}, AQ {}/{}, multipass {:?}, {} B-frames, {} canvas slots, {} surfaces",
            config.codec,
            iw,
            ih,
            ow,
            oh,
            config.fps,
            config.rate,
            config.preset,
            config.tuning,
            lookahead,
            if config.aq {
                config.aq_strength.clamp(1, 15)
            } else {
                0
            },
            config.aq,
            config.multipass,
            bframes,
            slot_count,
            pool
        );
        match input {
            InputMode::SharedNv12 => log::info!(
                "GPU encoder: shared NV12 input: {} slot(s) of {ow}x{oh}, NV12 -> NV12 copy into \
                 {} registered surface(s); no video-processor pass",
                slot_count,
                pool
            ),
            InputMode::Canvas => log::info!(
                "GPU encoder: BGRA canvas input: {} slot(s) of {iw}x{ih}, BGRA -> NV12 video \
                 processor per picture",
                slot_count
            ),
        }
        Ok(Self {
            slots: slots12,
            nv12_slots: nv12_slots12,
            last_use: vec![0; slot_count],
            ready,
            free,
            value: 0,
            next: 0,
            sent_pts: None,
            tx: Some(tx),
            thread: Some(thread),
            stats,
            config,
            split,
            engines,
            priority: effective_priority,
            input,
        })
    }

    /// Updates the live session in place when only bitrate/rate-control/VBV/look-ahead/AQ/multipass
    /// and B-frame depth change; otherwise answers [`Reconfigured::NeedsReinit`] without touching
    /// the running session.
    ///
    /// The render thread sends the change to the encoder thread (which owns the NVENC session) and
    /// waits a bounded time for the answer, so it never blocks indefinitely. On success the next
    /// encoded picture is an IDR (NVENC resets rate control) and PTS continues uninterrupted.
    pub fn reconfigure(&mut self, new: Config) -> anyhow::Result<Reconfigured> {
        self.reconfigure_with_timeout(new, RECONFIGURE_TIMEOUT)
    }

    /// [`GpuEncoder::reconfigure`] with an explicit bound on the render thread's wait.
    pub fn reconfigure_with_timeout(
        &mut self,
        new: Config,
        timeout: Duration,
    ) -> anyhow::Result<Reconfigured> {
        if self.config.reconfigure_plan(&new) == ReconfigurePlan::NeedsReinit {
            return Ok(Reconfigured::NeedsReinit);
        }
        if !self.is_alive() {
            return Ok(Reconfigured::NeedsReinit);
        }
        let Some(tx) = &self.tx else {
            return Ok(Reconfigured::NeedsReinit);
        };
        let (reply, answer) = crossbeam_channel::bounded(1);
        let job = Job::Reconfigure {
            config: new.clone(),
            reply,
        };
        if tx.send_timeout(job, timeout).is_err() {
            anyhow::bail!("the GPU encoder is not accepting reconfigurations");
        }
        match answer.recv_timeout(timeout) {
            Ok(Ok(Reconfigured::Reconfigured)) => {
                self.config = new;
                Ok(Reconfigured::Reconfigured)
            }
            Ok(Ok(Reconfigured::NeedsReinit)) => Ok(Reconfigured::NeedsReinit),
            Ok(Err(e)) => Err(e),
            Err(_) => {
                anyhow::bail!("the GPU encoder didn't acknowledge the reconfiguration in time")
            }
        }
    }

    /// The shared BGRA canvas slot textures, for the renderer to wrap and copy into.
    ///
    /// Empty in [`InputMode::SharedNv12`] mode (use [`GpuEncoder::nv12_resources`] there, or the
    /// textures the caller shared itself).
    pub fn slot_resources(&self) -> &[ID3D12Resource] {
        &self.slots
    }

    /// The encoder-owned NV12 ring, for the renderer to import and write NV12 into.
    ///
    /// Non-empty only after [`GpuEncoder::new_with_nv12_slots`] succeeded
    /// ([`InputMode::SharedNv12`]): one D3D12 NV12 texture per slot, at the output geometry. The
    /// renderer writes the picture into `nv12_resources()[pending.slot]`, signals
    /// [`GpuEncoder::ready_fence`] and calls [`GpuEncoder::submitted`], like the BGRA canvas. Empty
    /// when the caller supplied its own shared handles and when the BGRA canvas path was taken.
    pub fn nv12_resources(&self) -> &[ID3D12Resource] {
        &self.nv12_slots
    }

    /// Whether this session reads BGRA canvas copies or shared NV12 pictures.
    ///
    /// [`InputMode::SharedNv12`] means the NV12 input was set up: either
    /// [`GpuEncoder::new_with_nv12_slots`] (feed `nv12_resources()[slot]`) or
    /// [`GpuEncoder::new_with_shared_nv12`] (feed the caller's own textures). [`InputMode::Canvas`]
    /// means the NV12 input was unusable and the normal BGRA slots are in use
    /// ([`GpuEncoder::slot_resources`]).
    pub fn input_mode(&self) -> InputMode {
        self.input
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
    pub fn begin(&mut self) -> Option<Pending> {
        if !self.is_alive() {
            return None;
        }
        // SAFETY: reading a fence's completed value is always allowed.
        let done = unsafe { self.free.GetCompletedValue() };
        // The slot we used last time is the natural choice, but if it is still busy another one
        // may be free: scan instead of dropping the frame.
        let Some(slot) = free_slot(&self.last_use, done, self.next) else {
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
        self.next = (p.slot + 1) % self.last_use.len().max(1);
        self.send(Job::Frame {
            slot: p.slot,
            ready: p.value,
            pts,
        });
    }

    /// Called once per output frame after the program picture was produced: if no new frame was
    /// sent for `pts` (a static scene, or the encoder was behind), the previous one is encoded again,
    /// so the video stays exactly one frame per tick and in step with the audio.
    pub fn tick(&mut self, pts: u64) {
        if self.sent_pts.is_some_and(|s| s < pts) {
            self.send(Job::Repeat { pts });
        }
    }

    fn send(&mut self, job: Job) {
        let pts = match &job {
            Job::Frame { pts, .. } | Job::Repeat { pts } => *pts,
            // Reconfigurations go through `reconfigure`, which has its own reply channel.
            Job::Reconfigure { .. } => return,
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
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Where the worker's pictures come from.
enum Feed {
    /// BGRA canvas slots converted by the D3D11 video processor, one pass per picture.
    Canvas {
        vctx: ID3D11VideoContext1,
        vp: ID3D11VideoProcessor,
        views: Vec<ID3D11VideoProcessorInputView>,
    },
    /// The compositor's NV12 textures, copied into the registered surface as they are.
    SharedNv12(SharedNv12Feed),
}

/// The D3D11 objects of the BGRA canvas path; dropped once the session is built in NV12 mode.
struct CanvasSetup {
    vdev: ID3D11VideoDevice,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vctx: ID3D11VideoContext1,
    vp: ID3D11VideoProcessor,
    /// A video-processor input view per BGRA canvas slot.
    views: Vec<ID3D11VideoProcessorInputView>,
}

/// The compositor's NV12 pictures, opened on the encoder's D3D11 device.
struct SharedNv12Feed {
    /// One texture per slot, already validated as single-mip NV12 at the output size.
    resources: Vec<ID3D11Resource>,
    /// Each texture's keyed mutex, when it was created with one (key 0).
    keyed: Vec<Option<IDXGIKeyedMutex>>,
}

/// Opens the compositor's shared NV12 textures on the encoder's D3D11 device.
///
/// The caller keeps ownership of the NT handles; this only opens the encoder's own references. The
/// whole shared path is refused if any texture is not a single-mip, single-layer NV12 texture at the
/// output size, so the session can fall back to the BGRA canvas instead of failing.
unsafe fn open_shared_nv12(
    device: &ID3D11Device,
    shared: &SharedNv12,
    width: u32,
    height: u32,
) -> anyhow::Result<SharedNv12Feed> {
    if shared.handles.is_empty() {
        anyhow::bail!("no handles");
    }
    let device1: ID3D11Device1 = device.cast()?;
    let mut resources = Vec::with_capacity(shared.handles.len().min(crate::MAX_SLOTS));
    let mut keyed = Vec::with_capacity(shared.handles.len().min(crate::MAX_SLOTS));
    for (i, handle) in shared.handles.iter().enumerate().take(crate::MAX_SLOTS) {
        if handle.is_invalid() {
            anyhow::bail!("handle {i} is null");
        }
        // SAFETY: `handle` is an NT handle from CreateSharedHandle; opening it only reads it.
        let tex: ID3D11Texture2D = unsafe { device1.OpenSharedResource1(*handle) }?;
        // SAFETY: the texture was just opened; GetDesc writes one descriptor.
        let mut desc: D3D11_TEXTURE2D_DESC = unsafe { std::mem::zeroed() };
        unsafe { tex.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_NV12
            || desc.Width != width
            || desc.Height != height
            || desc.MipLevels != 1
            || desc.ArraySize != 1
            || desc.SampleDesc.Count != 1
        {
            anyhow::bail!(
                "handle {i} is {:?} {}x{} (mips {}, layers 1 expected, samples {}), not a \
                 single-mip NV12 {width}x{height} texture",
                desc.Format,
                desc.Width,
                desc.Height,
                desc.MipLevels,
                desc.SampleDesc.Count
            );
        }
        resources.push(tex.cast::<ID3D11Resource>()?);
        // A keyed mutex is part of the shared resource, so opening the same handle for it succeeds
        // exactly when the producer made one; otherwise there is nothing to acquire.
        keyed.push(unsafe { device1.OpenSharedResource1::<IDXGIKeyedMutex>(*handle) }.ok());
    }
    Ok(SharedNv12Feed { resources, keyed })
}

/// Creates the shared NV12 ring on the encoder's D3D11 device and opens it on the compositor's
/// D3D12 device.
///
/// This is the direction that shares reliably on current NVIDIA drivers: a D3D12-created texture
/// cannot be opened with `ID3D11Device1::OpenSharedResource1` (`E_INVALIDARG`), while a D3D11
/// texture shared by NT handle opens on D3D12, just like the BGRA canvas slots. The D3D11 textures
/// are write-capable (`D3D11_BIND_RENDER_TARGET`) so the D3D12 side gets a resource it can view and
/// copy into.
unsafe fn create_nv12_slots(
    d3d12: &ID3D12Device,
    device: &ID3D11Device,
    count: usize,
    width: u32,
    height: u32,
) -> anyhow::Result<(Vec<ID3D11Resource>, Vec<ID3D12Resource>)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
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
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
    };
    let mut sources = Vec::with_capacity(count);
    let mut resources = Vec::with_capacity(count);
    for i in 0..count {
        let mut tex: Option<ID3D11Texture2D> = None;
        // SAFETY: the device is live and `desc` is a valid NV12 texture description.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        let tex = tex.ok_or_else(|| anyhow::anyhow!("no NV12 slot texture"))?;
        // SAFETY: the texture was just created; CreateSharedHandle only adds an NT handle.
        let h = unsafe {
            tex.cast::<IDXGIResource1>()?
                .CreateSharedHandle(None, 0x8000_0001, PCWSTR::null())?
        };
        let mut res: Option<ID3D12Resource> = None;
        // SAFETY: `h` is an NT handle to `tex`; the D3D12 device opens its own reference.
        let r = unsafe { d3d12.OpenSharedHandle(h, &mut res) };
        let _ = unsafe { CloseHandle(h) };
        r.map_err(|e| anyhow::anyhow!("NV12 slot {i} could not be opened on D3D12: {e}"))?;
        resources.push(res.ok_or_else(|| anyhow::anyhow!("NV12 slot {i} opened null"))?);
        // SAFETY: `tex` is alive; the cast just adds a reference to the same resource.
        sources.push(tex.cast::<ID3D11Resource>()?);
    }
    Ok((sources, resources))
}

/// An NVENC session that owns its API handle (unlike [`crate::Session`], which borrows it).
struct Session {
    api: Arc<Api>,
    enc: *mut c_void,
    /// The initialize params last used, with `encodeConfig` always null: a pointer to the session's
    /// own config would dangle as the session moves to the encoder thread. Each call points it at a
    /// stack copy for the duration of the API call.
    init: NV_ENC_INITIALIZE_PARAMS,
    /// The full codec configuration that is live, ready to be edited for a reconfigure.
    config: NV_ENC_CONFIG,
    /// The codec the live session encodes.
    codec: Codec,
    /// NVENC engines on this GPU (1 means split-frame encoding is impossible).
    engines: i32,
    /// What split-frame encoding was negotiated at initialization.
    split: SplitMode,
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
        Ok(Self {
            api,
            enc,
            init: unsafe { std::mem::zeroed() },
            config: unsafe { std::mem::zeroed() },
            codec: Codec::H264,
            engines: 0,
            split: SplitMode::Off,
        })
    }

    /// An encoder capability for `codec` (0 when it can't be read).
    fn cap(&self, codec: GUID, cap: NV_ENC_CAPS) -> i32 {
        let Some(get) = self.api.f.nvEncGetEncodeCaps else {
            return 0;
        };
        let mut param: NV_ENC_CAPS_PARAM = unsafe { std::mem::zeroed() };
        param.version = struct_ver(1);
        param.capsToQuery = cap;
        let mut value: i32 = 0;
        // SAFETY: the session is live for as long as `self`; `param` is a valid caps query.
        if check("capability", unsafe {
            get(self.enc, codec, &mut param, &mut value)
        })
        .is_err()
        {
            return 0;
        }
        value
    }

    /// Codecs this GPU can encode, for the startup log.
    fn codecs(&self) -> anyhow::Result<Vec<Codec>> {
        let f = &self.api.f;
        let (count_fn, list_fn) = (
            f.nvEncGetEncodeGUIDCount
                .ok_or_else(|| anyhow::anyhow!("no GUID count"))?,
            f.nvEncGetEncodeGUIDs
                .ok_or_else(|| anyhow::anyhow!("no GUID list"))?,
        );
        let mut n = 0u32;
        // SAFETY: valid session; writes one u32.
        check("codec count", unsafe { count_fn(self.enc, &mut n) })?;
        let mut guids = vec![crate::guid(0, 0, 0, [0; 8]); n as usize];
        let mut got = 0u32;
        // SAFETY: the buffer holds `n` GUIDs.
        check("codec list", unsafe {
            list_fn(self.enc, guids.as_mut_ptr(), n, &mut got)
        })?;
        guids.truncate(got as usize);
        Ok([Codec::H264, Codec::Hevc, Codec::Av1]
            .into_iter()
            .filter(|c| guids.iter().any(|g| crate::same(g, &c.guid())))
            .collect())
    }

    unsafe fn initialize(mut self, cfg: &Config, options: &EncoderOptions) -> anyhow::Result<Self> {
        let f = &self.api.f;
        let codec = cfg.codec.guid();
        let preset = preset_guid(cfg.preset);
        let bframes = cfg.effective_bframes();
        let tuning = tuning_info(cfg.tuning);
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
        apply_rate_control(&mut c, cfg);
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
        init.enableEncodeAsync = 0;
        init.enablePTD = 1;
        init.encodeConfig = &mut c;
        init.tuningInfo = tuning;
        // Split-frame encoding: one picture's strips across the GPU's NVENC engines. The SDK field
        // is `splitEncodeMode` (there is no `enableSplitEncoding`); H.264 cannot be split at all.
        let engines = self.cap(codec, _NV_ENC_CAPS_NV_ENC_CAPS_NUM_ENCODER_ENGINES);
        let (mode, split, detail) = split_choice(cfg.codec, options.split_encode, engines);
        init.set_splitEncodeMode(mode);
        let initialize = f
            .nvEncInitializeEncoder
            .ok_or_else(|| anyhow::anyhow!("no initialise entry"))?;
        check("initialise", initialize(self.enc, &mut init))
            .map_err(|e| anyhow::anyhow!("{e}: {}", self.last_error()))?;
        // Keep enough state to reconfigure later, without a self-referential pointer.
        self.init = init;
        self.init.encodeConfig = std::ptr::null_mut();
        self.config = c;
        self.codec = cfg.codec;
        self.engines = engines;
        self.split = split;
        log::info!(
            "GPU encoder: split-frame encoding {:?} ({detail}; NVENC engines: {engines})",
            split
        );
        self.log_startup(cfg.codec);
        Ok(self)
    }

    /// Logs the API/driver versions and the capabilities the encoder will use. Called on the encoder
    /// thread (through [`Worker::prepare`]) so `nvidia-smi` never delays the render thread.
    fn log_startup(&self, codec: Codec) {
        let guid = codec.guid();
        log::info!(
            "GPU encoder: nvEncodeAPI {}.{} (Ferrous built against {}.{}); driver: {}",
            self.api.driver_version.0,
            self.api.driver_version.1,
            NVENCAPI_MAJOR_VERSION,
            NVENCAPI_MINOR_VERSION,
            driver_description()
        );
        let codecs = self
            .codecs()
            .map(|c| format!("{c:?}"))
            .unwrap_or_else(|e| format!("unavailable ({e})"));
        log::info!(
            "GPU encoder: caps for {:?}: {} NVENC engine(s), max {} B-frames, look-ahead {}, \
             temporal AQ {}, in-place bitrate {}, in-place rate-control mode {}, max {}x{}; \
             codecs {}",
            codec,
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_NUM_ENCODER_ENGINES),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_NUM_MAX_BFRAMES),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_LOOKAHEAD),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_TEMPORAL_AQ),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_DYN_RCMODE_CHANGE),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_WIDTH_MAX),
            self.cap(guid, _NV_ENC_CAPS_NV_ENC_CAPS_HEIGHT_MAX),
            codecs
        );
    }

    /// Applies a new rate-control recipe to the live session with `nvEncReconfigureEncoder`.
    ///
    /// Returns [`Reconfigured::NeedsReinit`] (leaving the session untouched) when the driver has no
    /// in-place bitrate/rate-control support or rejects the change.
    unsafe fn reconfigure(&mut self, cfg: &Config) -> anyhow::Result<Reconfigured> {
        let f = &self.api.f;
        let codec = cfg.codec.guid();
        let lookahead = cfg.effective_lookahead_depth();
        let bframes = cfg.effective_bframes();
        let mut c = self.config;
        apply_rate_control(&mut c, cfg);
        c.frameIntervalP = bframes as i32 + 1;
        if self.cap(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE) == 0 {
            log::info!("GPU encoder: this driver has no in-place bitrate change; reinitialising");
            return Ok(Reconfigured::NeedsReinit);
        }
        if c.rcParams.rateControlMode != self.config.rcParams.rateControlMode
            && self.cap(codec, _NV_ENC_CAPS_NV_ENC_CAPS_SUPPORT_DYN_RCMODE_CHANGE) == 0
        {
            log::info!(
                "GPU encoder: this driver can't change rate-control mode in place; reinitialising"
            );
            return Ok(Reconfigured::NeedsReinit);
        }
        let mut init = self.init;
        init.encodeConfig = &mut c;
        let mut r: NV_ENC_RECONFIGURE_PARAMS = std::mem::zeroed();
        r.version = struct_ver(2) | (1 << 31);
        r.reInitEncodeParams = init;
        // Restart rate control and encode the next picture as an IDR, as FFmpeg does when it
        // rewrites a bitrate: the VBV buffer fills cleanly and no picture mixes two recipes.
        r.set_resetEncoder(1);
        r.set_forceIDR(1);
        let reconfigure = f
            .nvEncReconfigureEncoder
            .ok_or_else(|| anyhow::anyhow!("no reconfigure entry"))?;
        let status = reconfigure(self.enc, &mut r);
        if status != _NVENCSTATUS_NV_ENC_SUCCESS {
            let message = self.last_error();
            if status == _NVENCSTATUS_NV_ENC_ERR_INVALID_PARAM
                || status == _NVENCSTATUS_NV_ENC_ERR_UNSUPPORTED_PARAM
            {
                log::warn!(
                    "GPU encoder: driver refused the in-place change ({message}); reinitialising"
                );
                return Ok(Reconfigured::NeedsReinit);
            }
            anyhow::bail!("NVENC reconfigure failed (status {status}): {message}");
        }
        self.config = c;
        log::info!(
            "GPU encoder: reconfigured in place to {:?} (look-ahead {lookahead}, B-frames {bframes}); \
             next picture is an IDR",
            cfg.rate
        );
        Ok(Reconfigured::Reconfigured)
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

/// NVIDIA tuning enum for a [`Config`].
fn tuning_info(tuning: Tuning) -> NV_ENC_TUNING_INFO {
    match tuning {
        Tuning::Hq => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY,
        Tuning::Ll => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_LOW_LATENCY,
        Tuning::Ull => NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
    }
}

/// Writes the rate-control part of `cfg` into a full NVENC config. Used both for a fresh session
/// and for a live reconfigure, so the two can never drift apart.
fn apply_rate_control(c: &mut NV_ENC_CONFIG, cfg: &Config) {
    let lookahead = cfg.effective_lookahead_depth();
    let rc = &mut c.rcParams;
    // Clear the fields a different rate-control mode may leave behind, so a reconfigure produces
    // the same config a fresh session would.
    rc.vbvBufferSize = 0;
    rc.vbvInitialDelay = 0;
    rc.targetQuality = 0;
    rc.lookaheadDepth = 0;
    rc.set_enableLookahead(0);
    rc.set_enableTemporalAQ(0);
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
    // Spatial AQ: on by default, strength 8 (NVIDIA's own default) unless asked otherwise.
    rc.set_enableAQ(u32::from(cfg.aq));
    if cfg.aq {
        rc.set_aqStrength(u32::from(cfg.aq_strength.clamp(1, 15)));
    }
    if lookahead > 0 {
        rc.set_enableLookahead(1);
        rc.lookaheadDepth = lookahead as u16;
        rc.set_enableTemporalAQ(1);
    }
    // Two-pass analysis, explicitly chosen now instead of implied by the preset.
    rc.multiPass = match cfg.multipass {
        Multipass::Off => _NV_ENC_MULTI_PASS_NV_ENC_MULTI_PASS_DISABLED,
        Multipass::Qres => _NV_ENC_MULTI_PASS_NV_ENC_TWO_PASS_QUARTER_RESOLUTION,
        Multipass::Full => _NV_ENC_MULTI_PASS_NV_ENC_TWO_PASS_FULL_RESOLUTION,
    };
}

/// How many NVENC surfaces (registered inputs + bitstream buffers) the session needs.
///
/// This follows FFmpeg's `nvenc.c`: at least four, `frameIntervalP * 2 * 2` for PBB groups and the
/// GPU's NVENC engines, and with look-ahead `look-ahead + frameIntervalP + 1 + 4` so the encoder
/// can fill its pipeline without the client running out of output buffers. Running out matters:
/// after `nvEncEncodePicture` returns `NV_ENC_ERR_NEED_MORE_INPUT`, locking that picture's bitstream
/// buffer is not allowed (the SDK says the client must keep feeding input; the driver returns
/// `NV_ENC_ERR_INVALID_PARAM`, status 8, if it is locked anyway). The old `4 + look-ahead +
/// B-frames` pool was too small for P6/P7 full-resolution multipass and produced exactly that.
fn surface_count(lookahead: u32, bframes: u32) -> usize {
    let interval = bframes as usize + 1;
    let mut surfaces = 4.max(interval * 2 * 2);
    if lookahead > 0 {
        surfaces = surfaces.max(lookahead as usize + interval + 1 + 4);
    }
    surfaces.min(MAX_SURFACES)
}

/// Upper bound for the surface pool (memory): FFmpeg's own ceiling for registered frames is 64, but
/// 32 already covers the deepest legal look-ahead (20) with 4 B-frames at 4:2:0 10-bit.
const MAX_SURFACES: usize = 32;

/// Chooses the `splitEncodeMode` value for the requested policy and the GPU's engine count.
///
/// The SDK has no `enableSplitEncoding` flag: split-frame encoding is the `splitEncodeMode` bitfield
/// of [`NV_ENC_INITIALIZE_PARAMS`], and the header says it is not applicable to H.264. `Auto` maps
/// to the driver's own auto mode (it splits only when the preset, tuning and resolution suit), `On`
/// forces it across whatever engines exist, and `Off` disables both paths.
fn split_choice(codec: Codec, want: SplitEncode, engines: i32) -> (u32, SplitMode, &'static str) {
    if codec == Codec::H264 {
        return (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_DISABLE_MODE,
            SplitMode::Off,
            "off: not applicable to H.264",
        );
    }
    match want {
        SplitEncode::Off => (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_DISABLE_MODE,
            SplitMode::Off,
            "off: configured",
        ),
        SplitEncode::On if engines > 1 => (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_AUTO_FORCED_MODE,
            SplitMode::Forced,
            "forced, strip count chosen by the driver",
        ),
        SplitEncode::On => (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_DISABLE_MODE,
            SplitMode::Off,
            "off: the GPU has a single NVENC engine",
        ),
        SplitEncode::Auto if engines > 1 => (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_AUTO_MODE,
            SplitMode::Auto,
            "driver auto",
        ),
        SplitEncode::Auto => (
            _NV_ENC_SPLIT_ENCODE_MODE_NV_ENC_SPLIT_DISABLE_MODE,
            SplitMode::Off,
            "off: the GPU has a single NVENC engine",
        ),
    }
}

/// The installed GPU driver, asked once per process (no NVML dependency for a log line).
///
/// `nvidia-smi` costs tens of milliseconds, so this runs on the encoder thread, never the render
/// thread, and the answer is cached.
fn driver_description() -> &'static str {
    use std::sync::OnceLock;
    static DRIVER: OnceLock<String> = OnceLock::new();
    DRIVER.get_or_init(|| {
        let output = std::process::Command::new("nvidia-smi")
            .args(["--query-gpu=driver_version,name", "--format=csv,noheader"])
            .output();
        match output {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout);
                let first = text.lines().next().unwrap_or("").trim();
                if first.is_empty() {
                    "unknown (nvidia-smi printed nothing)".into()
                } else {
                    first.replace(", ", " / ")
                }
            }
            _ => "unknown (nvidia-smi unavailable)".into(),
        }
    })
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

/// One NVENC input (NV12 texture) in the picture pool.
struct NvFrame {
    /// Kept alive for the registered handle and the output view.
    _tex: ID3D11Texture2D,
    /// The video-processor output view (BGRA path only: the shared NV12 path copies in).
    _view: Option<ID3D11VideoProcessorOutputView>,
    /// The same texture as a base resource, for the NV12 -> NV12 copy.
    resource: ID3D11Resource,
    registered: *mut c_void,
    /// The mapped handle while any submitted picture still reads this texture.
    mapped: *mut c_void,
    mapped_fmt: NV_ENC_BUFFER_FORMAT,
}

/// A bitstream buffer, the output of exactly one submitted picture.
struct OutSlot {
    bitstream: *mut c_void,
    /// Input entry submitted with this encode call. Only a fallback for releasing the input: with
    /// B-frames NVENC can emit a different picture on the call, so [`Worker::pending`] maps the
    /// output's own timestamp to the input that actually produced it.
    input: usize,
}
/// A deliberately slow, jittery encoder, for the slot-count measurement only (zero in production
/// and in every other test). Milliseconds of extra encode time, varied per picture.
#[cfg(test)]
pub(crate) static TEST_ENCODE_JITTER_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
fn test_jitter(pts: u64) {
    let base = TEST_ENCODE_JITTER_MS.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    // One long stall in the middle of the measurement, with short encodes around it: that is what
    // makes the pipeline depth matter (a sustained slow encoder just lowers the frame rate).
    let hash = pts.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let ms = if pts % 240 == 120 {
        base * 30
    } else {
        base / 2 + (hash >> 33) % base.max(1)
    };
    std::thread::sleep(Duration::from_millis(ms));
}

/// Submission/output bookkeeping.
///
/// NVENC must not be asked to lock a bitstream buffer before the pipeline that owns it is primed:
/// after `nvEncEncodePicture` returns `NV_ENC_ERR_NEED_MORE_INPUT` the picture is still queued and
/// `nvEncLockBitstream` on it fails with `NV_ENC_ERR_INVALID_PARAM` (status 8) - the failure the
/// stream audit saw with P7 + full-resolution multipass. Neither the SDK nor FFmpeg/OBS key
/// readiness off the encode status (a SUCCESS can emit one or several queued pictures), so both
/// reference implementations prime the whole surface pool first: with `N` surfaces, no output is
/// locked until `N - 1` pictures are in flight ("output in the worst case will only start when the
/// surface buffer is completely full"). Locking then blocks in the driver until that picture is
/// ready. [`Worker::encode`] follows the same rule.
#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    /// Pictures handed to `nvEncEncodePicture` so far.
    submitted: u64,
    /// Pictures whose output has been handed to the sink.
    collected: u64,
}

impl Progress {
    /// Pictures submitted but not yet collected.
    fn in_flight(&self) -> u64 {
        self.submitted - self.collected
    }

    /// True once enough pictures are queued for the driver to have finished the oldest one.
    fn primed(&self, surfaces: usize) -> bool {
        self.in_flight() + 1 >= surfaces as u64
    }
}

/// The encoder thread's half.
struct Worker {
    enc: Session,
    context: ID3D11DeviceContext,
    context4: ID3D11DeviceContext4,
    /// BGRA canvas conversion or shared NV12 copy.
    feed: Feed,
    ready11: ID3D11Fence,
    free11: ID3D11Fence,
    frames: Vec<NvFrame>,
    /// For each input entry, how many submitted pictures still read it. An entry is free for a new
    /// conversion (or for reuse) only at zero; repeats add a reference to the picture they repeat.
    input_refs: Vec<u32>,
    /// Bitstream buffers, rotated in submission order.
    outs: Vec<OutSlot>,
    /// Which input entry each submitted picture reads, keyed by the picture's input timestamp.
    /// NVENC may emit a picture on a later encode call (B-frames), so collection matches the
    /// output's own timestamp instead of assuming call order.
    pending: Vec<(u64, usize)>,
    /// How many pictures have been submitted/collected, and which outputs may be locked (the
    /// output slot is the collected count modulo the pool size).
    progress: Progress,
    /// Input pool entry holding the latest picture, for repeats.
    last_input: Option<usize>,
    first: bool,
    /// Input timestamp of the first picture: packet timestamps count from it.
    first_pts: Option<u64>,
    bframes: u32,
    /// The sink refused a packet: the output has stopped (a normal end, not an error).
    ended: bool,
    stats: Arc<Stats>,
    sink: Sink,
    output: (u32, u32),
    /// Thread priority to apply before the first picture.
    priority: Priority,
    _slots11: Vec<ID3D11Texture2D>,
    _device: ID3D11Device,
    _api: Arc<Api>,
}

impl Worker {
    /// Runs once on the encoder thread, before any picture: raises its priority and logs the
    /// API/driver/caps (which may spawn `nvidia-smi`, so it must not run on the render thread).
    fn prepare(&mut self) {
        let level = match self.priority.effective() {
            Priority::High => THREAD_PRIORITY_HIGHEST,
            Priority::Normal | Priority::Auto => THREAD_PRIORITY_NORMAL,
        };
        // SAFETY: `GetCurrentThread` is a pseudo-handle for the calling thread and always valid;
        // the priority is a plain scheduler hint.
        let r = unsafe { SetThreadPriority(GetCurrentThread(), level) };
        match r {
            Ok(()) => log::info!(
                "GPU encoder: worker priority {:?} (THREAD_PRIORITY_{}); NVENC has no session \
                 priority parameter, so this is the OS scheduler's",
                self.priority.effective(),
                if level == THREAD_PRIORITY_HIGHEST {
                    "HIGHEST"
                } else {
                    "NORMAL"
                }
            ),
            Err(e) => log::warn!("GPU encoder: couldn't set the worker thread priority: {e}"),
        }
        let codec = self.enc.codec;
        self.enc.log_startup(codec);
    }

    fn run(&mut self, rx: Receiver<Job>) {
        let mut next_pts: Option<u64> = None;
        for job in rx {
            let pts = match job {
                Job::Reconfigure { config, reply } => {
                    // SAFETY: the session lives on this thread and no picture is being submitted.
                    let r = unsafe { self.enc.reconfigure(&config) };
                    // `self.bframes` (the DTS reorder offset) intentionally stays at the session's
                    // initial depth: the plan only lets the depth shrink, so keeping the larger
                    // offset is safe and keeps DTS monotonic.
                    if matches!(r, Ok(Reconfigured::Reconfigured)) {
                        self.stats.reconfigures.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = reply.send(r);
                    continue;
                }
                Job::Frame { pts, .. } | Job::Repeat { pts } => pts,
            };
            // Ticks the render thread couldn't send (it was behind): repeat, so timing stays exact.
            if let Some(n) = next_pts {
                for missing in n..pts {
                    if let Err(e) = self.repeat(missing) {
                        return self.stats.fail(e);
                    }
                }
            }
            let r = match job {
                Job::Frame { slot, ready, pts } => self.frame(slot, ready, pts),
                Job::Repeat { pts } => self.repeat(pts),
                Job::Reconfigure { .. } => Ok(()), // handled above
            };
            if let Err(e) = r {
                return self.stats.fail(e);
            }
            next_pts = Some(pts + 1);
            if self.ended {
                log::info!("GPU encoder: output finished");
                // The sink asked us to stop, but NVENC may still hold look-ahead and B-frame
                // pictures: flush them (bounded by what was submitted) before winding down.
                if let Err(e) = self.flush() {
                    log::warn!("GPU encoder flush: {e}");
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

    fn frame(&mut self, slot: usize, ready: u64, pts: u64) -> anyhow::Result<()> {
        self.make_room()?;
        // A new picture needs an input entry no submitted picture is still reading. The natural
        // choice is the one this submission count would land on; if that is in flight (because
        // repeats kept using it) take the next free one.
        let start = (self.progress.submitted % self.frames.len() as u64) as usize;
        let i = free_input(&self.input_refs, start)
            .ok_or_else(|| anyhow::anyhow!("no free input picture"))?;
        // Normally already unmapped (its references reached zero), but never convert into a
        // texture NVENC still has mapped.
        self.unmap_input(i)?;
        // SAFETY: all objects belong to this device; the stream struct's views are released below.
        unsafe {
            self.context4.Wait(&self.ready11, ready)?;
            match &self.feed {
                Feed::Canvas { vctx, vp, views } => {
                    let view = views.get(slot).ok_or_else(|| {
                        anyhow::anyhow!(
                            "canvas slot {slot} is out of range ({} slots)",
                            views.len()
                        )
                    })?;
                    let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                        Enable: true.into(),
                        pInputSurface: ManuallyDrop::new(Some(view.clone())),
                        ..Default::default()
                    };
                    let streams = [stream];
                    let out_view = self.frames[i]._view.as_ref().ok_or_else(|| {
                        anyhow::anyhow!("input {i} has no video-processor output view")
                    })?;
                    let r = vctx.VideoProcessorBlt(vp, out_view, 0, &streams);
                    let [mut stream] = streams;
                    ManuallyDrop::drop(&mut stream.pInputSurface);
                    r?;
                }
                Feed::SharedNv12(feed) => {
                    let src = feed.resources.get(slot).ok_or_else(|| {
                        anyhow::anyhow!(
                            "shared NV12 slot {slot} is out of range ({} slots)",
                            feed.resources.len()
                        )
                    })?;
                    // The keyed mutex (when the producer made one) fences the copy; otherwise the
                    // ready-fence wait above is the whole handshake.
                    let keyed = feed.keyed.get(slot).and_then(|k| k.as_ref());
                    if let Some(keyed) = keyed {
                        // SAFETY: the mutex guards the shared texture; key 0 covers the surface.
                        // Wait without a bound: the producer releases it once its render is queued.
                        keyed.AcquireSync(0, u32::MAX)?;
                    }
                    // SAFETY: both textures are NV12 at the output size on this device; the source
                    // was written before the ready fence reached `ready`.
                    self.context.CopyResource(&self.frames[i].resource, src);
                    if let Some(keyed) = keyed {
                        // SAFETY: released exactly once, after the copy was queued in order.
                        keyed.ReleaseSync(0)?;
                    }
                    self.stats.nv12_copies.fetch_add(1, Ordering::Relaxed);
                }
            }
            // The slot may be overwritten once the conversion (or copy) above has run.
            self.context4.Signal(&self.free11, ready)?;
            self.context.Flush();
        }
        self.encode(i, pts)?;
        self.last_input = Some(i);
        self.stats.frames.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn repeat(&mut self, pts: u64) -> anyhow::Result<()> {
        let Some(i) = self.last_input else {
            return Ok(());
        };
        self.make_room()?;
        // Encode the registered input surface again instead of copying it into another pool entry:
        // its mapping is kept alive while pictures reference it, so consecutive repeats share one.
        // Only the bitstream slot rotates.
        self.encode(i, pts)?;
        self.stats.repeats.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Every bitstream slot may be waiting for output; collect the oldest before reusing it.
    ///
    /// Locking blocks until the driver has the picture, so this cannot fail just because the
    /// encoder is momentarily behind (only a real NVENC error is returned).
    fn make_room(&mut self) -> anyhow::Result<()> {
        while self.progress.in_flight() >= self.outs.len() as u64 {
            self.collect_one()?;
        }
        Ok(())
    }

    /// Maps an input entry for encoding (reusing a live mapping).
    fn map_input(&mut self, i: usize) -> anyhow::Result<()> {
        if !self.frames[i].mapped.is_null() {
            return Ok(());
        }
        let map = self
            .enc
            .api
            .f
            .nvEncMapInputResource
            .ok_or_else(|| anyhow::anyhow!("no map entry"))?;
        // SAFETY: the texture was registered with this session, and no picture is reading it yet.
        unsafe {
            let mut m: NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
            m.version = struct_ver(4);
            m.registeredResource = self.frames[i].registered;
            check("map input", map(self.enc.enc, &mut m))?;
            self.frames[i].mapped = m.mappedResource;
            self.frames[i].mapped_fmt = m.mappedBufferFmt;
        }
        Ok(())
    }

    /// Unmaps an input entry once no submitted picture reads it any more.
    fn unmap_input(&mut self, i: usize) -> anyhow::Result<()> {
        let mapped = self.frames[i].mapped;
        if mapped.is_null() {
            return Ok(());
        }
        let unmap = self
            .enc
            .api
            .f
            .nvEncUnmapInputResource
            .ok_or_else(|| anyhow::anyhow!("no unmap entry"))?;
        // SAFETY: the handle came from mapping this entry and has not been unmapped since.
        unsafe { check("unmap input", unmap(self.enc.enc, mapped))? };
        self.frames[i].mapped = std::ptr::null_mut();
        Ok(())
    }

    /// Submits one picture reading input entry `i`, into the next bitstream slot.
    fn encode(&mut self, i: usize, pts: u64) -> anyhow::Result<()> {
        #[cfg(test)]
        test_jitter(pts);
        let out = output_slot(self.progress.submitted, self.outs.len());
        self.map_input(i)?;
        let encode = self
            .enc
            .api
            .f
            .nvEncEncodePicture
            .ok_or_else(|| anyhow::anyhow!("no encode entry"))?;
        // SAFETY: the input is mapped for this session and the bitstream slot has been collected.
        unsafe {
            let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
            p.version = struct_ver(7) | (1 << 31);
            p.inputWidth = self.output.0;
            p.inputHeight = self.output.1;
            p.inputPitch = self.output.0;
            p.inputBuffer = self.frames[i].mapped;
            p.outputBitstream = self.outs[out].bitstream;
            p.bufferFmt = self.frames[i].mapped_fmt;
            p.pictureStruct = _NV_ENC_PIC_STRUCT_NV_ENC_PIC_STRUCT_FRAME;
            p.inputTimeStamp = pts;
            p.frameIdx = pts as u32;
            if self.first {
                p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_FORCEIDR;
                self.first = false;
            }
            let s = encode(self.enc.enc, &mut p);
            if s != _NVENCSTATUS_NV_ENC_SUCCESS && s != _NVENCSTATUS_NV_ENC_ERR_NEED_MORE_INPUT {
                check("encode", s)
                    .map_err(|e| anyhow::anyhow!("{e}: {}", self.enc.last_error()))?;
            }
        }
        self.outs[out].input = i;
        self.pending.push((pts, i));
        self.input_refs[i] += 1;
        self.progress.submitted += 1;
        // Keep one surface free. The first lock waits until N-1 pictures are queued (the encoder's
        // output delay, see [`Progress`]); `collect_one` then blocks until the driver has the
        // picture, so it never locks a picture the API has not finished.
        if self.progress.primed(self.outs.len()) {
            self.collect_one()?;
        }
        Ok(())
    }

    /// Waits for the oldest submitted picture's output, hands it to the sink and releases its input.
    ///
    /// The caller must have primed the pipeline ([`Progress::primed`]), otherwise the driver may
    /// reject the lock with `NV_ENC_ERR_INVALID_PARAM`.
    fn collect_one(&mut self) -> anyhow::Result<()> {
        let out = output_slot(self.progress.collected, self.outs.len());
        let bitstream = self.outs[out].bitstream;
        let f = &self.enc.api.f;
        let (lock, unlock) = (
            f.nvEncLockBitstream
                .ok_or_else(|| anyhow::anyhow!("no lock entry"))?,
            f.nvEncUnlockBitstream
                .ok_or_else(|| anyhow::anyhow!("no unlock entry"))?,
        );
        // SAFETY: the pipeline is primed to N-1 pictures, so locking waits for (and returns) the
        // oldest output; a buffer whose picture has not been produced is never touched here.
        let (keep_going, output_pts) = unsafe {
            let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            l.version = struct_ver(2) | (1 << 31);
            l.outputBitstream = bitstream;
            let status = lock(self.enc.enc, &mut l);
            if status != _NVENCSTATUS_NV_ENC_SUCCESS {
                anyhow::bail!(
                    "NVENC lock bitstream failed (status {status}) for collected {}/{}, \
                     slot {}/{}, fill {}: {}",
                    self.progress.collected,
                    self.progress.submitted,
                    out,
                    self.outs.len(),
                    self.progress.submitted - self.progress.collected,
                    self.enc.last_error()
                );
            }
            let output_pts = l.outputTimeStamp;
            let data = std::slice::from_raw_parts(
                l.bitstreamBufferPtr as *const u8,
                l.bitstreamSizeInBytes as usize,
            );
            self.stats
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            let base = *self.first_pts.get_or_insert(l.outputTimeStamp);
            let pts = l.outputTimeStamp.saturating_sub(base);
            // Decode order count, held back by the reordering delay so dts never passes pts.
            let dts = self.progress.collected as i64 - i64::from(self.bframes);
            let keyframe = l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_IDR
                || l.pictureType == _NV_ENC_PIC_TYPE_NV_ENC_PIC_TYPE_I;
            let ok = data.is_empty()
                || (self.sink)(crate::Packet {
                    data,
                    pts,
                    dts,
                    keyframe,
                });
            check("unlock bitstream", unlock(self.enc.enc, bitstream))?;
            (ok, output_pts)
        };
        self.progress.collected += 1;
        // Release the input the *output picture* used, which is not necessarily the input handed
        // to NVENC on this call: with B-frames the encoder emits pictures in a different order.
        let input = match self
            .pending
            .iter()
            .position(|&(pending_pts, _)| pending_pts == output_pts)
        {
            Some(k) => self.pending.remove(k).1,
            None => {
                debug_assert!(false, "no input recorded for output timestamp {output_pts}");
                self.outs[out].input
            }
        };
        // This picture no longer reads its input: once nothing else does, the mapping can go and
        // the texture can be converted into again (or re-mapped by a later repeat).
        if self.input_refs[input] > 0 {
            self.input_refs[input] -= 1;
        }
        if self.input_refs[input] == 0 {
            self.unmap_input(input)?;
        }
        if !keep_going {
            self.ended = true;
        }
        Ok(())
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        let f = &self.enc.api.f;
        if let Some(encode) = f.nvEncEncodePicture {
            // SAFETY: an end-of-stream picture with no input tells NVENC to finish everything pending.
            let status = unsafe {
                let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
                p.version = struct_ver(7) | (1 << 31);
                p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_EOS;
                encode(self.enc.enc, &mut p)
            };
            // EOS drains the encoder's pipeline, so every queued picture can now be locked. As in
            // FFmpeg's flush, a NEED_MORE_INPUT here would mean the driver wants more input that
            // will never come; warn instead of locking buffers it has not finished.
            if status != _NVENCSTATUS_NV_ENC_SUCCESS
                && status != _NVENCSTATUS_NV_ENC_ERR_NEED_MORE_INPUT
            {
                log::warn!(
                    "GPU encoder: end-of-stream picture failed (status {status}): {}",
                    self.enc.last_error()
                );
            }
        }
        // Drain every picture the driver finished (look-ahead and B-frames included). Bounded: each
        // iteration advances `collected`, so this also runs when the sink already asked us to stop.
        while self.progress.collected < self.progress.submitted {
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
            for fr in &self.frames {
                if !fr.mapped.is_null() {
                    if let Some(u) = f.nvEncUnmapInputResource {
                        u(self.enc.enc, fr.mapped);
                    }
                }
                if let Some(u) = f.nvEncUnregisterResource {
                    u(self.enc.enc, fr.registered);
                }
            }
            for out in &self.outs {
                if let Some(d) = f.nvEncDestroyBitstreamBuffer {
                    d(self.enc.enc, out.bitstream);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{free_input, free_slot, output_slot, surface_count, Progress, MAX_SURFACES};

    #[test]
    fn free_slot_scans_past_the_busy_rotation_start() {
        // The slot we'd copy into next (1) is still held by the encoder; slot 2 is free.
        assert_eq!(free_slot(&[1, 3, 1], 1, 1), Some(2));
    }

    #[test]
    fn free_slot_prefers_the_rotation_start() {
        assert_eq!(free_slot(&[0, 0, 0], 5, 2), Some(2));
        assert_eq!(free_slot(&[0, 0, 0], 5, 1), Some(1));
    }

    #[test]
    fn free_slot_is_none_only_when_all_slots_are_busy() {
        assert_eq!(free_slot(&[4, 4, 4], 3, 0), None);
        assert_eq!(free_slot(&[4, 3, 4], 3, 0), Some(1));
        assert_eq!(free_slot(&[], 0, 0), None);
    }

    #[test]
    fn free_input_skips_entries_still_read_by_submitted_pictures() {
        // A repeat keeps the last picture's input referenced while the others rotate.
        let refs = [1, 0, 2, 0];
        assert_eq!(free_input(&refs, 0), Some(1));
        assert_eq!(free_input(&refs, 2), Some(3));
        assert_eq!(free_input(&refs, 3), Some(3));
    }

    #[test]
    fn free_input_is_none_when_every_entry_is_referenced() {
        assert_eq!(free_input(&[1, 1, 1], 0), None);
        assert_eq!(free_input(&[], 0), None);
    }

    #[test]
    fn bitstream_slots_rotate_in_submission_order() {
        // Repeats and frames share the same counter, so output order is preserved.
        let slots: Vec<usize> = (0..7).map(|s| output_slot(s, 4)).collect();
        assert_eq!(slots, [0, 1, 2, 3, 0, 1, 2]);
    }

    #[test]
    fn output_stays_queued_until_the_pipeline_is_primed() {
        // With eight surfaces (BF=2, no look-ahead), locking before seven pictures are in flight
        // is what returns NV_ENC_ERR_INVALID_PARAM: the driver is still building its first PBB
        // group. This is OBS's `output_delay = buf_count - 1` / FFmpeg's `async_depth`.
        let mut p = Progress::default();
        for _ in 0..6 {
            p.submitted += 1;
        }
        assert_eq!(p.in_flight(), 6);
        assert!(!p.primed(8));
        p.submitted += 1;
        assert!(p.primed(8), "seven in flight primes an eight-surface pool");
        p.collected += 1;
        assert!(!p.primed(8));
        // Once primed, every new submission opens exactly one output.
        p.submitted += 1;
        assert!(p.primed(8));
        // A bigger pool waits longer (look-ahead and multi-pass hold more pictures).
        assert!(!p.primed(28));
    }

    #[test]
    fn surface_pool_matches_ffmpeg_and_covers_the_worst_case() {
        // FFmpeg: max(4, frameIntervalP * 2 * 2) without look-ahead.
        assert_eq!(surface_count(0, 0), 4);
        assert_eq!(surface_count(0, 2), 12);
        assert_eq!(surface_count(0, 4), 20);
        // With look-ahead: look-ahead + frameIntervalP + 1 + 4.
        assert_eq!(surface_count(20, 2), 28);
        assert_eq!(surface_count(8, 0), 14);
        // Never beyond the memory cap.
        assert_eq!(surface_count(31, 4), MAX_SURFACES);
    }
}

/// Hardware check for the repeat/input-reference path, driving the real D3D11 + NVENC session.
///
/// Needs an NVIDIA GPU with NVENC, so it is ignored by default. Run it on such a machine with:
///
/// ```text
/// cargo test -p ferrous-nvenc --lib -- --ignored --nocapture
/// ```
#[cfg(test)]
mod hardware {
    use std::mem::ManuallyDrop;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows::core::{IUnknown, Interface, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_UNKNOWN, DXGI_RATIONAL,
        DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1,
    };

    use super::{
        Api, Codec, Config, EncoderOptions, GpuEncoder, InputMode, Multipass, Priority, Rate,
        Reconfigured, SharedNv12, SplitEncode, SplitMode, Tuning, TEST_ENCODE_JITTER_MS,
    };

    const W: u32 = 320;
    const H: u32 = 240;
    const REAL_FRAMES: usize = 30;

    #[derive(Clone, Debug)]
    struct OwnedPacket {
        data: Vec<u8>,
        pts: u64,
        dts: i64,
        keyframe: bool,
    }

    /// Opens a D3D12 device on the NVIDIA adapter (falling back to the default adapter).
    fn open_device() -> anyhow::Result<ID3D12Device> {
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }?;
        for i in 0..16u32 {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                break;
            };
            let desc = unsafe { adapter.GetDesc1() }?;
            if desc.VendorId == 0x10DE {
                let name = String::from_utf16_lossy(&desc.Description);
                eprintln!("hardware: using {}", name.trim_end_matches('\0'));
                let adapter: IUnknown = adapter.cast()?;
                let mut device = None;
                unsafe {
                    D3D12CreateDevice(Some(&adapter), D3D_FEATURE_LEVEL_11_0, &mut device)?;
                }
                return device.ok_or_else(|| anyhow::anyhow!("D3D12CreateDevice returned null"));
            }
        }
        let mut device = None;
        unsafe {
            D3D12CreateDevice(None::<&IUnknown>, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        }
        device.ok_or_else(|| anyhow::anyhow!("no D3D12 device"))
    }

    /// A transition barrier. Its resource is held in `ManuallyDrop` (as the ABI requires), so call
    /// [`drop_barrier_resource`] once the barrier has been recorded.
    fn transition(
        resource: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
        after: D3D12_RESOURCE_STATES,
    ) -> D3D12_RESOURCE_BARRIER {
        D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(resource.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: before,
                    StateAfter: after,
                }),
            },
        }
    }

    fn drop_barrier_resource(barrier: &mut D3D12_RESOURCE_BARRIER) {
        // SAFETY: every barrier this module builds is a transition barrier.
        unsafe {
            let transition = &mut *barrier.Anonymous.Transition;
            ManuallyDrop::drop(&mut transition.pResource);
        }
    }

    struct SlotUpload {
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        upload: ID3D12Resource,
    }

    /// Writes a synthetic BGRA picture into a shared canvas slot on the D3D12 queue, then signals
    /// the encoder's ready fence. This is the stand-in for the compositor's canvas copy.
    struct Uploader {
        queue: ID3D12CommandQueue,
        ready: ID3D12Fence,
        slots: Vec<ID3D12Resource>,
        rows: Vec<SlotUpload>,
        width: u32,
        height: u32,
        row_pitch: u32,
        size: u64,
    }

    impl Uploader {
        unsafe fn new(device: &ID3D12Device, enc: &GpuEncoder) -> anyhow::Result<Self> {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    ..Default::default()
                })?;
            // The canvas slots are created at the encoder's input size; take the size from them so
            // the same harness can drive 320x240 or a full HD frame.
            let (width, height) = {
                let desc = unsafe { enc.slot_resources()[0].GetDesc() };
                (desc.Width as u32, desc.Height)
            };
            let row_pitch = (width * 4 + 255) & !255;
            let size = row_pitch as u64 * height as u64;
            let mut rows = Vec::new();
            for _ in 0..enc.slot_resources().len() {
                let allocator: ID3D12CommandAllocator =
                    device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
                let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                    0,
                    D3D12_COMMAND_LIST_TYPE_COPY,
                    &allocator,
                    None::<&ID3D12PipelineState>,
                )?;
                list.Close()?;
                let mut upload = None;
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES {
                        Type: D3D12_HEAP_TYPE_UPLOAD,
                        ..Default::default()
                    },
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Alignment: 0,
                        Width: size,
                        Height: 1,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_UNKNOWN,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        Flags: D3D12_RESOURCE_FLAG_NONE,
                    },
                    D3D12_RESOURCE_STATE_GENERIC_READ,
                    None,
                    &mut upload,
                )?;
                let upload = upload.ok_or_else(|| anyhow::anyhow!("no upload buffer"))?;
                rows.push(SlotUpload {
                    allocator,
                    list,
                    upload,
                });
            }
            Ok(Self {
                queue,
                ready: enc.ready_fence().clone(),
                slots: enc.slot_resources().to_vec(),
                rows,
                width,
                height,
                row_pitch,
                size,
            })
        }

        fn submit(&mut self, slot: usize, grey: u8, value: u64) -> anyhow::Result<()> {
            let mut pixels = vec![0u8; (self.width * 4 * self.height) as usize];
            for px in pixels.as_chunks_mut::<4>().0 {
                *px = [grey, grey, grey, 255];
            }
            self.submit_pixels(slot, &pixels, value)
        }

        /// Uploads a BGRA picture (row-major, `width * 4` bytes a row) into a canvas slot.
        fn submit_pixels(&mut self, slot: usize, pixels: &[u8], value: u64) -> anyhow::Result<()> {
            assert_eq!(
                pixels.len(),
                (self.width * self.height * 4) as usize,
                "a canvas picture is W*H*4 BGRA bytes"
            );
            let row = &mut self.rows[slot];
            // SAFETY: the upload buffer lives as long as `row`; the copy is recorded below.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                row.upload.Map(0, None, Some(&mut ptr))?;
                let bytes = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), self.size as usize);
                let stride = (self.width * 4) as usize;
                for y in 0..self.height as usize {
                    let line = &mut bytes[y * self.row_pitch as usize..][..stride];
                    line.copy_from_slice(&pixels[y * stride..][..stride]);
                }
                row.upload.Unmap(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: 0,
                        End: self.size as usize,
                    }),
                );

                row.allocator.Reset()?;
                row.list
                    .Reset(&row.allocator, None::<&ID3D12PipelineState>)?;
                let mut barriers = [
                    transition(
                        &self.slots[slot],
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    ),
                    transition(
                        &self.slots[slot],
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                ];
                row.list.ResourceBarrier(&barriers[..1]);
                let mut src = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: ManuallyDrop::new(Some(row.upload.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                Width: self.width,
                                Height: self.height,
                                Depth: 1,
                                RowPitch: self.row_pitch,
                            },
                        },
                    },
                };
                let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: ManuallyDrop::new(Some(self.slots[slot].clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: 0,
                    },
                };
                row.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                ManuallyDrop::drop(&mut src.pResource);
                ManuallyDrop::drop(&mut dst.pResource);
                row.list.ResourceBarrier(&barriers[1..]);
                for barrier in &mut barriers {
                    drop_barrier_resource(barrier);
                }
                row.list.Close()?;
                let lists = [Some(row.list.cast::<ID3D12CommandList>()?)];
                self.queue.ExecuteCommandLists(&lists);
                self.ready.Signal(value)?;
            }
            Ok(())
        }
    }

    fn acquire(enc: &mut GpuEncoder) -> super::Pending {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if enc.stats.failed.load(Ordering::Relaxed) {
                panic!("encoder failed: {}", enc.stats.error.lock());
            }
            if let Some(p) = enc.begin() {
                return p;
            }
            assert!(enc.is_alive(), "encoder thread stopped");
            assert!(
                Instant::now() < deadline,
                "no canvas slot became free within 30s"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits until the worker has submitted `pictures` pictures to NVENC (frames + repeats).
    fn wait_pictures(enc: &GpuEncoder, pictures: u64) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if enc.stats.failed.load(Ordering::Relaxed) {
                panic!("encoder failed: {}", enc.stats.error.lock());
            }
            let done = enc.stats.frames.load(Ordering::Relaxed)
                + enc.stats.repeats.load(Ordering::Relaxed);
            if done >= pictures {
                return;
            }
            assert!(enc.is_alive(), "encoder thread stopped");
            assert!(
                Instant::now() < deadline,
                "encoder produced {done} of {pictures} pictures within 30s"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn grey(frame: usize) -> u8 {
        // A distinct level per real frame: repeats must reproduce the previous level, and the
        // next real frame must move to a visibly different one.
        (16 + (frame as u32 * 32) % 224) as u8
    }

    fn ffmpeg_available() -> bool {
        Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// Decodes the stream to raw grey and returns the mean luma of each decoded frame.
    fn decoded_means(stream: &Path) -> anyhow::Result<Vec<f64>> {
        let raw = stream.with_extension("gray");
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-xerror"])
            .arg("-f")
            .arg("h264")
            .arg("-i")
            .arg(stream)
            .args(["-fps_mode", "passthrough", "-pix_fmt", "gray"])
            .arg("-f")
            .arg("rawvideo")
            .arg("-y")
            .arg(&raw)
            .output()?;
        if !output.status.success() {
            anyhow::bail!(
                "ffmpeg decode failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let data = std::fs::read(&raw)?;
        let _ = std::fs::remove_file(&raw);
        let frame = (W * H) as usize;
        if frame == 0 || data.len() % frame != 0 {
            anyhow::bail!(
                "decoded {} bytes, not a whole number of {W}x{H} frames",
                data.len()
            );
        }
        Ok(data
            .chunks_exact(frame)
            .map(|pixels| pixels.iter().map(|&b| b as f64).sum::<f64>() / frame as f64)
            .collect())
    }

    /// The result of one end-to-end run: packets, which PTS carried a real frame, and counters.
    struct Run {
        packets: Vec<OwnedPacket>,
        real: Vec<(u64, usize)>,
        expected_pictures: u64,
        frames: u64,
        repeats: u64,
    }

    fn config(lookahead: bool, bframes: u32) -> Config {
        Config {
            codec: Codec::H264,
            input: (W, H),
            output: (W, H),
            fps: 30,
            rate: Rate::Cqp(18),
            preset: 5,
            keyframe_interval_frames: 15,
            lookahead_depth: if lookahead { 20 } else { 0 },
            aq: true,
            aq_strength: 8,
            multipass: Multipass::Off,
            bframes,
            b_ref: false,
            tuning: Tuning::Hq,
        }
    }

    /// Pushes `n` real pictures through `enc`, one per PTS, waiting for each to reach the encoder.
    fn feed(enc: &mut GpuEncoder, uploader: &mut Uploader, start_pts: u64, n: u64) {
        for k in 0..n {
            let pts = start_pts + k;
            let pending = acquire(enc);
            uploader
                .submit(pending.slot, grey(k as usize), pending.value)
                .expect("upload a canvas frame");
            enc.submitted(pending, pts);
            wait_pictures(enc, pts + 1);
        }
    }

    fn sleep_until(t: Instant) {
        let now = Instant::now();
        if t > now {
            std::thread::sleep(t - now);
        }
    }

    /// Extra, deliberately uneven encode time for the slot-count measurement.
    struct Jitter;

    impl Jitter {
        fn set(ms: u64) -> Self {
            TEST_ENCODE_JITTER_MS.store(ms, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for Jitter {
        fn drop(&mut self) {
            TEST_ENCODE_JITTER_MS.store(0, Ordering::Relaxed);
        }
    }

    /// One slot-count run: how many pictures were repeats and how long each real picture took from
    /// submission to its packet.
    struct SlotRun {
        slots: usize,
        frames: u64,
        repeats: u64,
        skipped: u64,
        mean_latency_ms: f64,
        max_latency_ms: f64,
    }

    /// Feeds a fixed 60 fps schedule without ever waiting for a canvas slot (the way the renderer
    /// runs), with a jittery encoder, and counts the repeats the worker had to insert.
    fn measure_slots(device: &ID3D12Device, slots: usize, ticks: u64) -> SlotRun {
        let _jitter = Jitter::set(10);
        let arrivals: Arc<Mutex<Vec<Option<Instant>>>> =
            Arc::new(Mutex::new(vec![None; ticks as usize]));
        let sink_arrivals = arrivals.clone();
        let sink: crate::Sink = Box::new(move |p| {
            // PTS 0 is the warm-up picture; the measured schedule starts at 1.
            if let Some(i) = p.pts.checked_sub(1) {
                if let Some(slot) = sink_arrivals.lock().unwrap().get_mut(i as usize) {
                    *slot = Some(Instant::now());
                }
            }
            true
        });
        // SAFETY: `device` outlives the encoder (dropped before the test returns).
        let mut enc = unsafe {
            GpuEncoder::new_with(
                device,
                config(false, 0),
                EncoderOptions {
                    slots,
                    ..Default::default()
                },
                sink,
            )
        }
        .expect("in-process NVENC session");
        let mut uploader = unsafe { Uploader::new(device, &enc) }.expect("canvas uploader");

        // One warm-up picture: the worker's one-time startup (driver log, nvidia-smi) and the first
        // encode must not be charged to the slot-count measurement.
        let pending = acquire(&mut enc);
        uploader
            .submit(pending.slot, grey(0), pending.value)
            .expect("upload the warm-up frame");
        enc.submitted(pending, 0);
        wait_pictures(&enc, 1);
        let stats = enc.stats.clone();
        stats.frames.store(0, Ordering::Relaxed);
        stats.repeats.store(0, Ordering::Relaxed);
        stats.skipped.store(0, Ordering::Relaxed);

        let mut submitted_at: Vec<Option<Instant>> = vec![None; ticks as usize];
        let period = Duration::from_micros(16_667);
        let start = Instant::now();
        for pts in 1..=ticks {
            sleep_until(start + period * (pts - 1) as u32);
            if let Some(p) = enc.begin() {
                uploader
                    .submit(p.slot, grey(pts as usize), p.value)
                    .expect("upload a canvas frame");
                enc.submitted(p, pts);
                submitted_at[pts as usize - 1] = Some(Instant::now());
            }
            enc.tick(pts);
        }
        // The queue may have been full on the last tick; make sure the final picture is delivered.
        let deadline = Instant::now() + Duration::from_secs(10);
        while enc.sent_pts.is_none_or(|s| s < ticks) && Instant::now() < deadline {
            enc.tick(ticks);
            std::thread::sleep(Duration::from_millis(1));
        }
        wait_pictures(&enc, ticks);
        let frames = stats.frames.load(Ordering::Relaxed);
        let repeats = stats.repeats.load(Ordering::Relaxed);
        let skipped = stats.skipped.load(Ordering::Relaxed);
        drop(enc);

        let arrivals = Arc::try_unwrap(arrivals)
            .expect("sink released")
            .into_inner()
            .unwrap();
        let mut latencies: Vec<f64> = submitted_at
            .iter()
            .zip(&arrivals)
            .filter_map(|(sent, arrived)| Some(((*arrived)? - (*sent)?).as_secs_f64() * 1000.0))
            .collect();
        latencies.sort_by(|a, b| a.total_cmp(b));
        let mean = if latencies.is_empty() {
            f64::NAN
        } else {
            latencies.iter().sum::<f64>() / latencies.len() as f64
        };
        let max = latencies.last().copied().unwrap_or(f64::NAN);
        SlotRun {
            slots,
            frames,
            repeats,
            skipped,
            mean_latency_ms: mean,
            max_latency_ms: max,
        }
    }

    /// Feeds the moving grey pattern through the real encoder: 30 real frames, two explicit repeat
    /// bursts, and one PTS gap the worker fills with a catch-up burst; then flushes on drop.
    fn run(device: &ID3D12Device, config: Config) -> Run {
        let packets: Arc<Mutex<Vec<OwnedPacket>>> = Arc::default();
        let sink_packets = packets.clone();
        let sink: crate::Sink = Box::new(move |p| {
            sink_packets.lock().unwrap().push(OwnedPacket {
                data: p.data.to_vec(),
                pts: p.pts,
                dts: p.dts,
                keyframe: p.keyframe,
            });
            true
        });

        // SAFETY: `device` is live and stays alive until after the encoder is dropped.
        let mut enc = unsafe { GpuEncoder::new(device, config, sink) }
            .expect("in-process NVENC session on the NVIDIA GPU");
        let stats = enc.stats.clone();
        // SAFETY: same live device.
        let mut uploader = unsafe { Uploader::new(device, &enc) }.expect("canvas uploader");

        let mut next_pts = 0u64;
        let mut real: Vec<(u64, usize)> = Vec::new();
        for frame in 0..REAL_FRAMES {
            // A burst of repeats (the audit's gap catch-up case) is a PTS jump the worker fills.
            let pts = if frame == 22 { next_pts + 6 } else { next_pts };

            let pending = acquire(&mut enc);
            uploader
                .submit(pending.slot, grey(frame), pending.value)
                .expect("upload a canvas frame");
            enc.submitted(pending, pts);
            assert_eq!(
                enc.sent_pts,
                Some(pts),
                "frame {frame} at pts {pts} was not queued"
            );
            real.push((pts, frame));
            wait_pictures(&enc, pts + 1);
            next_pts = pts + 1;

            // Explicit `Job::Repeat`s, as `GpuEncoder::tick` produces them for a static scene.
            let repeats = match frame {
                9 => 2,
                14 => 5,
                _ => 0,
            };
            for _ in 0..repeats {
                let pts = next_pts;
                enc.tick(pts);
                assert_eq!(
                    enc.sent_pts,
                    Some(pts),
                    "repeat at pts {pts} was not queued"
                );
                wait_pictures(&enc, pts + 1);
                next_pts = pts + 1;
            }
        }

        let expected_pictures = next_pts;
        drop(enc); // joins the worker and flushes NVENC's look-ahead / B-frame pictures

        assert!(
            !stats.failed.load(Ordering::Relaxed),
            "encoder failed: {}",
            stats.error.lock()
        );
        // `begin()` adds to `skipped` whenever it cannot hand out a canvas slot; the test waits
        // and retries instead of dropping the picture, so that counter is slot pressure, not loss.
        assert_eq!(
            stats.frames.load(Ordering::Relaxed) as usize,
            REAL_FRAMES,
            "every real frame should be encoded"
        );
        assert_eq!(expected_pictures, 43, "30 frames + 2 + 5 + 6 repeats");
        assert_eq!(
            stats.repeats.load(Ordering::Relaxed),
            expected_pictures - REAL_FRAMES as u64,
            "exactly the explicit + gap-catch-up repeats should be encoded"
        );

        let packets = Arc::try_unwrap(packets)
            .expect("sink released")
            .into_inner()
            .unwrap();
        assert_eq!(
            packets.len() as u64,
            expected_pictures,
            "one packet per submitted/repeated picture (PTS 0..{expected_pictures})"
        );
        assert!(
            packets[0].keyframe,
            "the first packet must be a keyframe (FORCEIDR)"
        );

        Run {
            packets,
            real,
            expected_pictures,
            frames: stats.frames.load(Ordering::Relaxed),
            repeats: stats.repeats.load(Ordering::Relaxed),
        }
    }

    /// Flags the PTS values that carry a real frame (the rest are repeats, including catch-up).
    fn real_pts(run: &Run) -> Vec<bool> {
        let mut is_real = vec![false; run.packets.len()];
        for (pts, _) in &run.real {
            let slot = is_real
                .get_mut(*pts as usize)
                .unwrap_or_else(|| panic!("real frame pts {pts} was never produced"));
            assert!(!*slot, "two real frames at pts {pts}");
            *slot = true;
        }
        assert_eq!(
            is_real.iter().filter(|&&r| r).count(),
            run.real.len(),
            "a real frame's PTS was replaced by a repeat"
        );
        is_real
    }

    /// For each display PTS, the PTS of the real frame it should show.
    fn source_pts(run: &Run) -> Vec<usize> {
        let mut source = vec![0usize; run.packets.len()];
        let mut next = 0usize;
        let mut current = run.real.first().map(|r| r.0 as usize).unwrap_or(0);
        for (p, slot) in source.iter_mut().enumerate() {
            if next < run.real.len() && run.real[next].0 as usize == p {
                current = p;
                next += 1;
            }
            *slot = current;
        }
        assert_eq!(next, run.real.len(), "a real frame's PTS was replaced");
        source
    }

    /// The grey level each display PTS should show.
    fn expected_greys(run: &Run) -> Vec<u8> {
        let mut greys = vec![0u8; run.packets.len()];
        let mut next = 0usize;
        let mut current = grey(run.real.first().map(|r| r.1).unwrap_or(0));
        for (p, slot) in greys.iter_mut().enumerate() {
            if next < run.real.len() && run.real[next].0 as usize == p {
                current = grey(run.real[next].1);
                next += 1;
            }
            *slot = current;
        }
        greys
    }

    /// Decodes the stream with FFmpeg and checks the pictures: every PTS must show its source real
    /// frame (repeats reproduce it), and a real frame must move to a new picture. This catches a
    /// repeat using the wrong input surface, or a repeat corrupting the following frame.
    fn check_pictures(run: &Run) {
        if !ffmpeg_available() {
            eprintln!("ffmpeg not found: skipped the decoded-picture checks");
            return;
        }
        let stream =
            std::env::temp_dir().join(format!("ferrous-nvenc-repeat-{}.h264", std::process::id()));
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&stream).expect("create stream");
            for p in &run.packets {
                file.write_all(&p.data).expect("write stream");
            }
        }
        let means = decoded_means(&stream).expect("decode the H.264 stream");
        let _ = std::fs::remove_file(&stream);
        assert_eq!(
            means.len() as u64,
            run.expected_pictures,
            "FFmpeg must decode every submitted/repeated picture"
        );

        // FFmpeg emits decoded pictures in display order, so frame i is display PTS i.
        let is_real = real_pts(run);
        let source = source_pts(run);
        let greys = expected_greys(run);
        let mut errors = Vec::new();
        for i in 0..means.len() {
            let source_delta = (means[i] - means[source[i]]).abs();
            if source_delta > 5.0 {
                errors.push(format!(
                    "pts {i} (real={}) mean {:.2} does not match its source pts {} \
                     (grey {}): {:.2}, delta {source_delta:.2}",
                    is_real[i], means[i], source[i], greys[source[i]], means[source[i]]
                ));
            }
            if i > 0 {
                let delta = (means[i] - means[i - 1]).abs();
                if is_real[i] && delta < 12.0 {
                    errors.push(format!(
                        "real frame at pts {i} repeated the previous picture \
                         (mean delta {delta:.2})"
                    ));
                } else if !is_real[i] && delta > 5.0 {
                    errors.push(format!(
                        "repeat at pts {i} did not reproduce the last picture \
                         (mean delta {delta:.2})"
                    ));
                }
            }
        }
        if !errors.is_empty() {
            eprintln!("decoded picture mismatch; expected grey / decoded mean per display PTS:");
            for (i, mean) in means.iter().enumerate() {
                let delta = if i == 0 {
                    0.0
                } else {
                    (mean - means[i - 1]).abs()
                };
                eprintln!(
                    "  pts {i:2} real={:5} grey={:3} mean={:8.2} delta={delta:6.2}",
                    is_real[i], greys[i], mean
                );
            }
            panic!("{}", errors.join("\n"));
        }

        let repeat_delta = (1..means.len())
            .filter(|&i| !is_real[i])
            .map(|i| (means[i] - means[i - 1]).abs())
            .fold(0.0, f64::max);
        let real_delta = (1..means.len())
            .filter(|&i| is_real[i])
            .map(|i| (means[i] - means[i - 1]).abs())
            .fold(f64::INFINITY, f64::min);
        eprintln!(
            "hardware: FFmpeg decoded {} pictures; repeats move {repeat_delta:.2} grey levels, \
             real frames move at least {real_delta:.2}",
            means.len()
        );
    }

    /// Serialises the hardware tests: one NVENC session at a time keeps the run deterministic.
    static HARDWARE: Mutex<()> = Mutex::new(());
    /// Captures the crate's `log` output so the hardware tests can show (and assert) the startup
    /// log even though the test harness has no logger installed.
    static CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    struct CaptureLogger;

    impl log::Log for CaptureLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.target().starts_with("ferrous_nvenc")
        }

        fn log(&self, record: &log::Record) {
            if self.enabled(record.metadata()) {
                CAPTURED
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(record.args().to_string());
            }
        }

        fn flush(&self) {}
    }

    static CAPTURE_LOGGER: CaptureLogger = CaptureLogger;

    fn capture_logs() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let _ = log::set_logger(&CAPTURE_LOGGER);
            log::set_max_level(log::LevelFilter::Trace);
        });
        CAPTURED.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn repeat_reencodes_the_last_registered_input() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");

        let run = run(&device, config(false, 0));
        eprintln!(
            "hardware: {} real frames, {} repeats, {} packets, first keyframe = {}, \
             first packet starts {:02x?}",
            run.frames,
            run.repeats,
            run.packets.len(),
            run.packets[0].keyframe,
            &run.packets[0].data[..run.packets[0].data.len().min(5)]
        );

        // No B-frames: decode order is display order, so PTS and DTS both advance by one.
        for (i, p) in run.packets.iter().enumerate() {
            assert!(!p.data.is_empty(), "empty packet at pts {i}");
            assert_eq!(p.pts, i as u64, "PTS order must be preserved");
            assert_eq!(p.dts, i as i64, "DTS must advance once per picture");
            assert!(p.dts <= p.pts as i64, "DTS must not pass PTS");
        }
        check_pictures(&run);
    }

    /// The input-reference bookkeeping is stressed with look-ahead and B-frames, where NVENC keeps
    /// the input surfaces (and their references) alive the longest. Decode order differs from
    /// display order here, so PTS is checked as a permutation while DTS stays monotonic.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn repeat_holds_up_with_bframes_and_lookahead() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");

        let run = run(&device, config(true, 2));
        eprintln!(
            "hardware (look-ahead, 2 B-frames): {} real frames, {} repeats, {} packets",
            run.frames,
            run.repeats,
            run.packets.len()
        );
        eprintln!(
            "hardware: first PTS in decode (sink) order {:?}",
            run.packets
                .iter()
                .take(12)
                .map(|p| p.pts)
                .collect::<Vec<_>>()
        );

        let mut seen = vec![false; run.packets.len()];
        let mut last_dts = i64::MIN;
        for p in &run.packets {
            assert!(!p.data.is_empty(), "empty packet at pts {}", p.pts);
            assert!(p.dts > last_dts, "DTS must increase in decode order");
            last_dts = p.dts;
            assert!(p.dts <= p.pts as i64, "DTS must not pass PTS");
            let slot = seen
                .get_mut(p.pts as usize)
                .unwrap_or_else(|| panic!("pts {} out of range", p.pts));
            assert!(!*slot, "pts {} appeared twice", p.pts);
            *slot = true;
        }
        assert!(
            seen.iter().all(|&s| s),
            "every display PTS must appear exactly once"
        );
        check_pictures(&run);
    }

    /// Requests every newly-exposed recipe knob through the real encoder: tuning HQ/LL/ULL,
    /// spatial AQ on/off and strengths, look-ahead 8/16/20 and multipass qres/full. Each must open a
    /// session and encode a full picture run (small size, so this stays a smoke test; the HD cost
    /// and quality of these modes live in the stream-settings benchmark).
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn encoding_modes_are_accepted() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        #[allow(clippy::type_complexity)] // a literal table of named mode edits
        let modes: Vec<(&str, Box<dyn Fn(&mut Config)>)> = vec![
            ("tuning ll", Box::new(|c| c.tuning = Tuning::Ll)),
            ("tuning ull", Box::new(|c| c.tuning = Tuning::Ull)),
            ("aq off", Box::new(|c| c.aq = false)),
            ("aq strength 1", Box::new(|c| c.aq_strength = 1)),
            ("aq strength 15", Box::new(|c| c.aq_strength = 15)),
            ("look-ahead 8", Box::new(|c| c.lookahead_depth = 8)),
            ("look-ahead 16", Box::new(|c| c.lookahead_depth = 16)),
            ("look-ahead 20", Box::new(|c| c.lookahead_depth = 20)),
            (
                "multipass qres",
                Box::new(|c| c.multipass = Multipass::Qres),
            ),
            (
                "multipass full",
                Box::new(|c| c.multipass = Multipass::Full),
            ),
            (
                "ll + full + la20 + aq15",
                Box::new(|c| {
                    c.tuning = Tuning::Ll;
                    c.multipass = Multipass::Full;
                    c.lookahead_depth = 20;
                    c.aq_strength = 15;
                }),
            ),
        ];
        for (label, patch) in modes {
            let mut cfg = config(false, 1);
            patch(&mut cfg);
            encode_flood(&device, cfg, 40, label);
        }
        // Fewer pictures than the look-ahead pipeline depth: EOS must still flush them all even
        // though the output pipeline never primed.
        let mut short = config(false, 1);
        short.lookahead_depth = 20;
        encode_flood(&device, short, 6, "short look-ahead 20");
    }

    /// Reconfigures the bitrate of a live session mid-stream: the packets must continue with the
    /// same PTS numbering (a reinit would restart at 0), the encoder thread must stay alive, and
    /// the stream must still produce one packet per frame. Run both without and with B-frames and
    /// look-ahead, where pictures are in flight when the session is reconfigured. Prints the
    /// session-init and reconfigure times and checks that a structural change says "reinit" without
    /// disturbing the live session.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn reconfigure_bitrate_mid_stream() {
        const FRAMES: u64 = 48;
        const CHANGE_AT: u64 = 24;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");

        for (lookahead, bframes) in [(false, 0), (true, 2)] {
            let packets: Arc<Mutex<Vec<OwnedPacket>>> = Arc::default();
            let sink_packets = packets.clone();
            let sink: crate::Sink = Box::new(move |p| {
                sink_packets.lock().unwrap().push(OwnedPacket {
                    data: p.data.to_vec(),
                    pts: p.pts,
                    dts: p.dts,
                    keyframe: p.keyframe,
                });
                true
            });
            let mut cfg = Config {
                rate: Rate::Cbr(4000),
                ..config(lookahead, bframes)
            };
            let init_start = Instant::now();
            // SAFETY: `device` is live for the whole test.
            let mut enc = unsafe {
                GpuEncoder::new_with(&device, cfg.clone(), EncoderOptions::default(), sink)
            }
            .expect("in-process NVENC session");
            let init_time = init_start.elapsed();
            let stats = enc.stats.clone();
            let mut uploader = unsafe { Uploader::new(&device, &enc) }.expect("canvas uploader");

            // A structural change is refused up front, leaving the live session alone.
            let structural = Config {
                output: ((W / 2) & !1, (H / 2) & !1),
                ..cfg.clone()
            };
            assert_eq!(
                enc.reconfigure(structural).expect("structural plan"),
                Reconfigured::NeedsReinit
            );
            assert_eq!(
                enc.config.output,
                (W, H),
                "a refused reconfigure must not change the live config"
            );

            let mut reconfigure_time = Duration::ZERO;
            for pts in 0..FRAMES {
                if pts == CHANGE_AT {
                    // Exercise every new in-place knob at once: bitrate, AQ strength, multipass
                    // mode and (for the look-ahead run) a shallower depth.
                    let strength = if lookahead { 5 } else { 12 };
                    let depth = if lookahead { 8 } else { 0 };
                    let new = Config {
                        rate: Rate::Cbr(1500),
                        aq_strength: strength,
                        multipass: Multipass::Qres,
                        lookahead_depth: depth,
                        ..cfg.clone()
                    };
                    let start = Instant::now();
                    let outcome = enc.reconfigure(new.clone()).expect("live reconfigure");
                    reconfigure_time = start.elapsed();
                    assert_eq!(
                        outcome,
                        Reconfigured::Reconfigured,
                        "rate-control-only changes must not create a new session"
                    );
                    cfg = new;
                    assert_eq!(enc.config.rate, Rate::Cbr(1500));
                    assert_eq!(enc.config.aq_strength, strength);
                    assert_eq!(enc.config.multipass, Multipass::Qres);
                    assert_eq!(enc.config.lookahead_depth, depth);
                    assert_eq!(stats.reconfigures.load(Ordering::Relaxed), 1);
                    assert!(
                        enc.is_alive(),
                        "the encoder thread must survive a reconfigure"
                    );
                }
                let pending = acquire(&mut enc);
                uploader
                    .submit(pending.slot, grey(pts as usize), pending.value)
                    .expect("upload a canvas frame");
                enc.submitted(pending, pts);
                wait_pictures(&enc, pts + 1);
            }
            assert!(
                !stats.failed.load(Ordering::Relaxed),
                "encoder failed: {}",
                stats.error.lock()
            );
            let packets = {
                drop(enc); // flush look-ahead / B-frame pictures, releasing the sink
                Arc::try_unwrap(packets)
                    .expect("sink released")
                    .into_inner()
                    .unwrap()
            };

            assert_eq!(
                stats.frames.load(Ordering::Relaxed),
                FRAMES,
                "every frame after the reconfigure must still be encoded"
            );
            assert_eq!(packets.len() as u64, FRAMES, "one packet per picture");
            let mut seen = vec![false; FRAMES as usize];
            let mut last_dts = i64::MIN;
            for p in &packets {
                assert!(!p.data.is_empty(), "empty packet at pts {}", p.pts);
                assert!(
                    p.pts < FRAMES,
                    "PTS restarted at {} across the reconfigure",
                    p.pts
                );
                assert!(!seen[p.pts as usize], "pts {} appeared twice", p.pts);
                seen[p.pts as usize] = true;
                assert!(
                    p.dts > last_dts,
                    "decode order must stay monotonic across a reconfigure"
                );
                last_dts = p.dts;
            }
            assert!(seen.iter().all(|&s| s), "a PTS was lost in the reconfigure");
            // `resetEncoder` + `forceIDR` makes the first picture after the change an IDR.
            let key = packets
                .iter()
                .position(|p| p.pts >= CHANGE_AT && p.keyframe)
                .expect("the reconfigure must force a keyframe");
            assert!(
                packets[key].pts <= CHANGE_AT + 1,
                "the forced IDR is at pts {}, not next to the reconfigure",
                packets[key].pts
            );
            eprintln!(
                "hardware (look-ahead {lookahead}, {bframes} B-frames): session init \
                 {init_time:?}, in-place reconfigure {reconfigure_time:?} at frame {CHANGE_AT} \
                 of {FRAMES}, keyframe at pts {}, {} packets continuous",
                packets[key].pts,
                packets.len()
            );
        }
    }

    /// Requests split-frame encoding off, on and auto, and checks what the session negotiated.
    /// Split encoding is not applicable to H.264, so HEVC is used to exercise it.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn split_encode_modes() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        let cfg = Config {
            codec: Codec::Hevc,
            ..config(false, 0)
        };
        for want in [SplitEncode::Off, SplitEncode::On, SplitEncode::Auto] {
            // SAFETY: `device` outlives the encoder.
            let sink: crate::Sink = Box::new(|_| true);
            let mut enc = unsafe {
                GpuEncoder::new_with(
                    &device,
                    cfg.clone(),
                    EncoderOptions {
                        split_encode: want,
                        ..Default::default()
                    },
                    sink,
                )
            }
            .expect("in-process NVENC session");
            let mut uploader = unsafe { Uploader::new(&device, &enc) }.expect("canvas uploader");
            feed(&mut enc, &mut uploader, 0, 4);
            let expected = if enc.engines <= 1 {
                SplitMode::Off
            } else {
                match want {
                    SplitEncode::Off => SplitMode::Off,
                    SplitEncode::On => SplitMode::Forced,
                    SplitEncode::Auto => SplitMode::Auto,
                }
            };
            eprintln!(
                "hardware: split {want:?} -> {:?} ({} NVENC engines)",
                enc.split, enc.engines
            );
            assert_eq!(enc.split, expected, "split mode for {want:?}");
            drop(enc);
        }
    }

    /// The worker's priority is applied even though NVENC has no session-priority API. Also forces
    /// the startup log (driver version + caps) to run before the test ends.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn worker_priority_and_startup_log() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        capture_logs();
        for (asked, expected) in [
            (Priority::Auto, Priority::High),
            (Priority::Normal, Priority::Normal),
        ] {
            let sink: crate::Sink = Box::new(|_| true);
            // SAFETY: `device` outlives the encoder.
            let mut enc = unsafe {
                GpuEncoder::new_with(
                    &device,
                    config(false, 0),
                    EncoderOptions {
                        priority: asked,
                        ..Default::default()
                    },
                    sink,
                )
            }
            .expect("in-process NVENC session");
            let mut uploader = unsafe { Uploader::new(&device, &enc) }.expect("canvas uploader");
            feed(&mut enc, &mut uploader, 0, 2);
            eprintln!("hardware: priority {asked:?} -> {:?}", enc.priority);
            assert_eq!(enc.priority, expected);
            drop(enc);
        }
        let logs = CAPTURED.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for line in &logs {
            eprintln!("log: {line}");
        }
        for (what, needle) in [
            ("the loaded encoder API version", "nvEncodeAPI"),
            ("the driver description", "driver:"),
            ("the capability summary", "caps for"),
            ("split-frame encoding", "split-frame encoding"),
            ("the worker priority", "worker priority"),
        ] {
            assert!(
                logs.iter().any(|l| l.contains(needle)),
                "the startup log never mentioned {what} ({needle:?})"
            );
        }
    }

    /// Measures the repeat rate at 3, 4 and 6 shared canvas slots with a deliberately jittery
    /// encoder. The render loop never waits for a slot: when `begin()` has none, the frame is
    /// skipped and the worker turns that PTS into a repeat, exactly as the compositor does.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn slot_count_repeat_rate() {
        const TICKS: u64 = 240;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");

        let runs: Vec<SlotRun> = [3usize, 4, 6]
            .into_iter()
            .map(|slots| measure_slots(&device, slots, TICKS))
            .collect();
        eprintln!(
            "hardware: slots repeat-rate measurement (4 s at 60 fps, 5-14 ms pictures with one \
             300 ms stall, 320x240)"
        );
        eprintln!("  slots  frames  repeats  skipped  mean ms  max ms");
        for r in &runs {
            eprintln!(
                "  {:5}  {:6}  {:7}  {:7}  {:7.2}  {:6.2}",
                r.slots, r.frames, r.repeats, r.skipped, r.mean_latency_ms, r.max_latency_ms
            );
        }
        for r in &runs {
            assert_eq!(
                r.frames + r.repeats,
                TICKS,
                "every display PTS must be encoded at {} slots",
                r.slots
            );
        }
        let three = &runs[0];
        let six = &runs[2];
        assert!(
            six.repeats <= three.repeats,
            "six slots ({} repeats) should not repeat more than three ({} repeats)",
            six.repeats,
            three.repeats
        );
        // The extra slots must not cost a large amount of latency; a few frames is the trade.
        eprintln!(
            "hardware: default is {} slots; 6 slots added {:.2} ms mean latency over 3",
            crate::DEFAULT_SLOTS,
            six.mean_latency_ms - three.mean_latency_ms
        );
    }

    /// Drives an encoder as fast as its canvas slots allow (the way the stream benchmark does) and
    /// checks that every submitted picture produced exactly one packet and nothing failed.
    fn encode_flood(device: &ID3D12Device, cfg: Config, frames: u64, label: &str) {
        let surfaces =
            super::surface_count(cfg.effective_lookahead_depth(), cfg.effective_bframes());
        let packets = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let sink_packets = packets.clone();
        let sink_label = label.to_string();
        let sink: crate::Sink = Box::new(move |p| {
            assert!(
                !p.data.is_empty(),
                "{}: empty packet at pts {}",
                sink_label,
                p.pts
            );
            sink_packets.fetch_add(1, Ordering::Relaxed);
            true
        });
        // SAFETY: `device` outlives the encoder.
        let mut enc = unsafe { GpuEncoder::new(device, cfg, sink) }
            .unwrap_or_else(|e| panic!("{label}: NVENC session: {e}"));
        let stats = enc.stats.clone();
        let mut uploader = unsafe { Uploader::new(device, &enc) }
            .unwrap_or_else(|e| panic!("{label}: canvas uploader: {e}"));
        let start = Instant::now();
        for pts in 0..frames {
            let pending = acquire(&mut enc);
            uploader
                .submit(pending.slot, grey(pts as usize), pending.value)
                .unwrap_or_else(|e| panic!("{label}: upload: {e}"));
            enc.submitted(pending, pts);
        }
        drop(enc);
        let secs = start.elapsed().as_secs_f64();
        assert!(
            !stats.failed.load(Ordering::Relaxed),
            "{label}: {}",
            stats.error.lock()
        );
        assert_eq!(
            stats.frames.load(Ordering::Relaxed),
            frames,
            "{label}: every submitted picture must be encoded"
        );
        let packets = packets.load(Ordering::Relaxed);
        assert_eq!(packets, frames, "{label}: one packet per picture");
        eprintln!(
            "hardware: {label} {frames} frames, {:.1} fps ({surfaces} surfaces)",
            packets as f64 / secs
        );
    }

    /// Regression for the stream audit's P6/P7 + full-resolution multipass failure: the in-process
    /// encoder used to lock a bitstream buffer after `NV_ENC_ERR_NEED_MORE_INPUT` and fail with
    /// `NVENC lock bitstream failed (status 8)`. Covers both presets and both multipass modes at
    /// 1080p and 1440p, plus a recording-shaped P7 session with look-ahead.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn p6_p7_multipass_encodes_hd() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        for (w, h, kbps) in [(1920u32, 1080u32, 12000u32), (2560, 1440, 25000)] {
            for preset in [6u8, 7] {
                for multipass in [Multipass::Qres, Multipass::Full] {
                    let cfg = Config {
                        codec: Codec::H264,
                        input: (w, h),
                        output: (w, h),
                        fps: 60,
                        rate: Rate::Cbr(kbps),
                        preset,
                        keyframe_interval_frames: 120,
                        lookahead_depth: 0,
                        aq: true,
                        aq_strength: 8,
                        multipass,
                        bframes: 2,
                        b_ref: false,
                        tuning: Tuning::Hq,
                    };
                    encode_flood(
                        &device,
                        cfg,
                        300,
                        &format!("p{preset} {multipass:?} {w}x{h}"),
                    );
                }
            }
            // The recording shape: quality target, look-ahead and full-resolution multipass.
            let cfg = Config {
                codec: Codec::H264,
                input: (w, h),
                output: (w, h),
                fps: 60,
                rate: Rate::Quality(20),
                preset: 7,
                keyframe_interval_frames: 120,
                lookahead_depth: 20,
                aq: true,
                aq_strength: 8,
                multipass: Multipass::Full,
                bframes: 2,
                b_ref: false,
                tuning: Tuning::Hq,
            };
            encode_flood(
                &device,
                cfg,
                240,
                &format!("recording p7 Full la20 {w}x{h}"),
            );
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Shared NV12 input: a synthetic compositor picture, the copy, its quality and its cost.
    // ---------------------------------------------------------------------------------------------

    /// Opens a D3D11 device on the same adapter as `device`, the way the encoder does internally.
    fn open_d3d11(device: &ID3D12Device) -> anyhow::Result<(ID3D11Device, ID3D11DeviceContext)> {
        let luid = unsafe { device.GetAdapterLuid() };
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }?;
        let adapter: IDXGIAdapter = unsafe { factory.EnumAdapterByLuid(luid) }?;
        let mut d3d11 = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d11),
                None,
                Some(&mut context),
            )?;
        }
        Ok((
            d3d11.ok_or_else(|| anyhow::anyhow!("no D3D11 device"))?,
            context.ok_or_else(|| anyhow::anyhow!("no D3D11 context"))?,
        ))
    }

    fn create_texture(
        device: &ID3D11Device,
        desc: &D3D11_TEXTURE2D_DESC,
    ) -> anyhow::Result<ID3D11Texture2D> {
        let mut tex = None;
        unsafe { device.CreateTexture2D(desc, None, Some(&mut tex))? };
        tex.ok_or_else(|| anyhow::anyhow!("no texture"))
    }

    fn bgra_desc(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
            MiscFlags: 0,
        }
    }

    fn nv12_desc(width: u32, height: u32, shared: bool) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
            MiscFlags: if shared {
                (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32
            } else {
                0
            },
        }
    }

    fn staging_nv12_desc(width: u32, height: u32) -> D3D11_TEXTURE2D_DESC {
        D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..nv12_desc(width, height, false)
        }
    }

    /// A detailed, deterministic BGRA picture: a two-axis gradient with a moving 16 px checker so
    /// both luma and chroma change every frame and every block.
    fn test_pattern(width: u32, height: u32, frame: usize) -> Vec<u8> {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let f = frame as u32;
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 255) / width.max(1) + f * 7) % 256;
                let g = ((y * 255) / height.max(1) + f * 11) % 256;
                let b = ((x / 16 + y / 16 + f) % 2) * 160 + 40;
                let i = ((y * width + x) * 4) as usize;
                pixels[i] = b as u8;
                pixels[i + 1] = g as u8;
                pixels[i + 2] = r as u8;
                pixels[i + 3] = 255;
            }
        }
        pixels
    }

    /// One shared NV12 texture the producer writes and the encoder copies.
    struct Nv12Slot {
        tex: ID3D11Texture2D,
        handle: HANDLE,
        view: ID3D11VideoProcessorOutputView,
    }

    /// Stands in for the compositor: converts a BGRA picture to NV12 on its own D3D11 device with
    /// the same BT.709 limited-range recipe the encoder uses, then signals the encoder's ready
    /// fence. The encoder therefore sees exactly the NV12 a video-processor pass would have made.
    struct Nv12Producer {
        _device: ID3D11Device,
        device5: ID3D11Device5,
        context: ID3D11DeviceContext,
        context4: ID3D11DeviceContext4,
        ready: Option<ID3D11Fence>,
        bgra: ID3D11Texture2D,
        slots: Vec<Nv12Slot>,
        vctx: ID3D11VideoContext1,
        vp: ID3D11VideoProcessor,
        in_view: ID3D11VideoProcessorInputView,
        width: u32,
        height: u32,
    }

    impl Nv12Producer {
        unsafe fn new(
            device: &ID3D12Device,
            width: u32,
            height: u32,
            slots: usize,
        ) -> anyhow::Result<Self> {
            let (d3d11, context) = open_d3d11(device)?;
            let device5: ID3D11Device5 = d3d11.cast()?;
            let context4: ID3D11DeviceContext4 = context.cast()?;
            let vdev: ID3D11VideoDevice = d3d11.cast()?;
            let vctx: ID3D11VideoContext1 = context.cast()?;
            let bgra = create_texture(&d3d11, &bgra_desc(width, height))?;
            let rate = DXGI_RATIONAL {
                Numerator: 30,
                Denominator: 1,
            };
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: width,
                InputHeight: height,
                OutputFrameRate: rate,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            };
            let vp_enum = vdev.CreateVideoProcessorEnumerator(&content)?;
            let vp = vdev.CreateVideoProcessor(&vp_enum, 0)?;
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            vctx.VideoProcessorSetStreamColorSpace1(
                &vp,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            vctx.VideoProcessorSetOutputColorSpace1(
                &vp,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut in_view = None;
            vdev.CreateVideoProcessorInputView(&bgra, &vp_enum, &in_desc, Some(&mut in_view))?;
            let mut nv12 = Vec::new();
            for _ in 0..slots {
                let tex = create_texture(&d3d11, &nv12_desc(width, height, true))?;
                let handle = tex.cast::<IDXGIResource1>()?.CreateSharedHandle(
                    None,
                    super::GENERIC_ALL,
                    PCWSTR::null(),
                )?;
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut view = None;
                vdev.CreateVideoProcessorOutputView(&tex, &vp_enum, &out_desc, Some(&mut view))?;
                nv12.push(Nv12Slot {
                    tex,
                    handle,
                    view: view.ok_or_else(|| anyhow::anyhow!("no NV12 output view"))?,
                });
            }
            Ok(Self {
                _device: d3d11,
                device5,
                context,
                context4,
                ready: None,
                bgra,
                slots: nv12,
                vctx,
                vp,
                in_view: in_view.ok_or_else(|| anyhow::anyhow!("no BGRA input view"))?,
                width,
                height,
            })
        }

        fn handles(&self) -> Vec<HANDLE> {
            self.slots.iter().map(|s| s.handle).collect()
        }

        /// Opens the encoder's ready fence on the producer's device, so `submit` can signal it.
        fn connect(&mut self, d3d12: &ID3D12Device, enc: &GpuEncoder) -> anyhow::Result<()> {
            let h = unsafe {
                d3d12.CreateSharedHandle(
                    enc.ready_fence(),
                    None,
                    super::GENERIC_ALL,
                    PCWSTR::null(),
                )?
            };
            let mut out = None;
            let r = unsafe { self.device5.OpenSharedFence(h, &mut out) };
            let _ = unsafe { CloseHandle(h) };
            r?;
            self.ready = Some(out.ok_or_else(|| anyhow::anyhow!("no shared ready fence"))?);
            Ok(())
        }

        /// Renders frame `frame` into shared slot `slot` and signals the ready fence at `value`.
        fn submit(&mut self, slot: usize, frame: usize, value: u64) -> anyhow::Result<()> {
            let pixels = test_pattern(self.width, self.height, frame);
            let ready = self
                .ready
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("the producer was not connected to the encoder"))?;
            unsafe {
                self.context.UpdateSubresource(
                    &self.bgra,
                    0,
                    None,
                    pixels.as_ptr().cast(),
                    self.width * 4,
                    0,
                );
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: ManuallyDrop::new(Some(self.in_view.clone())),
                    ..Default::default()
                };
                let streams = [stream];
                let r = self
                    .vctx
                    .VideoProcessorBlt(&self.vp, &self.slots[slot].view, 0, &streams);
                let [mut stream] = streams;
                ManuallyDrop::drop(&mut stream.pInputSurface);
                r?;
                self.context4.Signal(ready, value)?;
                self.context.Flush();
            }
            Ok(())
        }

        /// Reads a slot back as NV12 bytes (luma plane, then the interleaved chroma plane).
        fn read_back(&self, slot: usize) -> anyhow::Result<Vec<u8>> {
            let staging =
                create_texture(&self._device, &staging_nv12_desc(self.width, self.height))?;
            let mut mapped = unsafe { std::mem::zeroed::<D3D11_MAPPED_SUBRESOURCE>() };
            unsafe {
                self.context.CopyResource(&staging, &self.slots[slot].tex);
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pitch = mapped.RowPitch as usize;
                let rows = self.height as usize + self.height as usize / 2;
                let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows);
                let out = bytes.to_vec();
                self.context.Unmap(&staging, 0);
                Ok(out)
            }
        }
    }

    impl Drop for Nv12Producer {
        fn drop(&mut self) {
            for slot in &self.slots {
                let _ = unsafe { CloseHandle(slot.handle) };
            }
        }
    }

    /// Decodes a stream to raw grey frames, one `W * H` buffer per display picture.
    fn decoded_grey_frames(stream: &Path) -> anyhow::Result<Vec<Vec<u8>>> {
        let raw = stream.with_extension("gray");
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-xerror"])
            .arg("-f")
            .arg("h264")
            .arg("-i")
            .arg(stream)
            .args(["-fps_mode", "passthrough", "-pix_fmt", "gray"])
            .arg("-f")
            .arg("rawvideo")
            .arg("-y")
            .arg(&raw)
            .output()?;
        if !output.status.success() {
            anyhow::bail!(
                "ffmpeg decode failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let data = std::fs::read(&raw)?;
        let _ = std::fs::remove_file(&raw);
        let frame = (W * H) as usize;
        if frame == 0 || data.len() % frame != 0 {
            anyhow::bail!(
                "decoded {} bytes, not a whole number of {W}x{H} frames",
                data.len()
            );
        }
        Ok(data.chunks_exact(frame).map(<[u8]>::to_vec).collect())
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len());
        let mse = a
            .iter()
            .zip(b)
            .map(|(&x, &y)| {
                let d = f64::from(x) - f64::from(y);
                d * d
            })
            .sum::<f64>()
            / a.len() as f64;
        if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }
    }

    fn write_stream(packets: &[OwnedPacket], tag: &str) -> std::path::PathBuf {
        let stream =
            std::env::temp_dir().join(format!("ferrous-nvenc-{tag}-{}.h264", std::process::id()));
        use std::io::Write;
        let mut file = std::fs::File::create(&stream).expect("create stream");
        for p in packets {
            file.write_all(&p.data).expect("write stream");
        }
        stream
    }

    fn packet_sink() -> (crate::Sink, Arc<Mutex<Vec<OwnedPacket>>>) {
        let packets: Arc<Mutex<Vec<OwnedPacket>>> = Arc::default();
        let sink_packets = packets.clone();
        let sink: crate::Sink = Box::new(move |p| {
            sink_packets.lock().unwrap().push(OwnedPacket {
                data: p.data.to_vec(),
                pts: p.pts,
                dts: p.dts,
                keyframe: p.keyframe,
            });
            true
        });
        (sink, packets)
    }

    /// A near-lossless recipe keeps the decoded picture close to its input, so a per-byte comparison
    /// between the two input paths is meaningful rather than hidden by quantisation noise.
    fn losslessish_config() -> Config {
        Config {
            rate: Rate::Cqp(1),
            keyframe_interval_frames: 15,
            ..config(false, 0)
        }
    }

    /// Feeds `frames` detailed pictures through the BGRA canvas path and returns the packets.
    fn run_canvas_pattern(
        device: &ID3D12Device,
        cfg: Config,
        frames: usize,
    ) -> anyhow::Result<Vec<OwnedPacket>> {
        let (sink, packets) = packet_sink();
        // SAFETY: `device` outlives the encoder.
        let mut enc = unsafe { GpuEncoder::new(device, cfg, sink) }?;
        assert_eq!(enc.input_mode(), InputMode::Canvas);
        let mut uploader = unsafe { Uploader::new(device, &enc) }?;
        for k in 0..frames {
            let pending = acquire(&mut enc);
            uploader.submit_pixels(pending.slot, &test_pattern(W, H, k), pending.value)?;
            enc.submitted(pending, k as u64);
            wait_pictures(&enc, k as u64 + 1);
        }
        drop(enc);
        Ok(Arc::try_unwrap(packets)
            .expect("sink released")
            .into_inner()
            .unwrap())
    }

    /// Feeds the same pictures through the shared NV12 path. Returns the packets and the encoder.
    fn run_nv12_pattern(
        device: &ID3D12Device,
        cfg: Config,
        frames: usize,
        repeats: &[(usize, u64)],
    ) -> anyhow::Result<(Vec<OwnedPacket>, u64)> {
        let slots = crate::DEFAULT_SLOTS;
        // SAFETY: the producer and the encoder share only handles/fences and the device is live.
        let mut producer = unsafe { Nv12Producer::new(device, W, H, slots) }?;
        let (sink, packets) = packet_sink();
        let shared = SharedNv12 {
            handles: producer.handles(),
        };
        // SAFETY: same live device; the handles stay alive in `producer`.
        let mut enc = unsafe {
            GpuEncoder::new_with_shared_nv12(device, cfg, EncoderOptions::default(), &shared, sink)
        }?;
        assert_eq!(
            enc.input_mode(),
            InputMode::SharedNv12,
            "the shared NV12 handles must be accepted"
        );
        producer.connect(device, &enc)?;
        let mut pts = 0u64;
        for k in 0..frames {
            let pending = acquire(&mut enc);
            producer.submit(pending.slot, k, pending.value)?;
            enc.submitted(pending, pts);
            wait_pictures(&enc, pts + 1);
            pts += 1;
            let extra = repeats
                .iter()
                .find(|(at, _)| *at == k)
                .map(|(_, n)| *n)
                .unwrap_or(0);
            for _ in 0..extra {
                enc.tick(pts);
                wait_pictures(&enc, pts + 1);
                pts += 1;
            }
        }
        let copies = enc.stats.nv12_copies.load(Ordering::Relaxed);
        assert_eq!(
            enc.stats.frames.load(Ordering::Relaxed) as usize,
            frames,
            "every real picture must be encoded"
        );
        drop(enc);
        assert!(
            !packets.lock().unwrap().is_empty(),
            "the sink must have received packets"
        );
        let packets = Arc::try_unwrap(packets)
            .expect("sink released")
            .into_inner()
            .unwrap();
        assert_eq!(packets.len() as u64, pts, "one packet per submission");
        Ok((packets, copies))
    }

    /// Feeds the same detailed pictures through both input paths and decodes both streams: the
    /// encoder must produce pictures that differ by at most one luma LSB at PSNR >= 45 dB, with the
    /// frame count and PTS unchanged.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn shared_nv12_matches_the_canvas_path() {
        const FRAMES: usize = 12;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        assert!(ffmpeg_available(), "this test decodes with FFmpeg");
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");

        let cfg = losslessish_config();
        let canvas = run_canvas_pattern(&device, cfg.clone(), FRAMES).expect("BGRA canvas run");
        let (nv12, copies) = run_nv12_pattern(&device, cfg, FRAMES, &[]).expect("shared NV12 run");
        assert_eq!(copies, FRAMES as u64, "every picture is a NV12 copy");
        assert_eq!(canvas.len(), FRAMES, "one packet per canvas picture");
        assert_eq!(nv12.len(), FRAMES, "one packet per shared NV12 picture");
        for (k, packet) in nv12.iter().enumerate() {
            assert_eq!(packet.pts, k as u64, "PTS must stay continuous");
            assert!(!packet.data.is_empty(), "empty packet at pts {k}");
        }

        let canvas_stream = write_stream(&canvas, "canvas");
        let nv12_stream = write_stream(&nv12, "nv12");
        let canvas_frames = decoded_grey_frames(&canvas_stream).expect("decode the canvas stream");
        let nv12_frames = decoded_grey_frames(&nv12_stream).expect("decode the NV12 stream");
        let _ = std::fs::remove_file(&canvas_stream);
        let _ = std::fs::remove_file(&nv12_stream);
        assert_eq!(canvas_frames.len(), FRAMES);
        assert_eq!(nv12_frames.len(), FRAMES);

        let mut worst_psnr = f64::INFINITY;
        let mut worst_delta = 0u8;
        for (k, (a, b)) in canvas_frames.iter().zip(&nv12_frames).enumerate() {
            let psnr = psnr(a, b);
            let delta = a
                .iter()
                .zip(b)
                .map(|(&x, &y)| x.abs_diff(y))
                .max()
                .unwrap_or(0);
            eprintln!(
                "hardware: shared NV12 vs canvas, picture {k}: PSNR {psnr:.2} dB, max delta {delta}"
            );
            worst_psnr = worst_psnr.min(psnr);
            worst_delta = worst_delta.max(delta);
        }
        eprintln!(
            "hardware: shared NV12 matches the BGRA canvas path over {FRAMES} pictures \
             (worst PSNR {worst_psnr:.2} dB, worst luma delta {worst_delta}); {copies} NV12 copies"
        );
        assert!(
            worst_psnr >= 45.0,
            "the shared NV12 path drifted from the canvas path (PSNR {worst_psnr:.2} dB)"
        );
        assert!(
            worst_delta <= 1,
            "the shared NV12 path differs by {worst_delta} luma LSBs"
        );
    }

    /// The NV12 -> NV12 copy itself is byte-exact across devices: open the producer's shared
    /// texture on a second D3D11 device, copy it, read both back and compare every luma/chroma byte.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn shared_nv12_copy_is_byte_exact() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        // SAFETY: one producer texture and a second device that opens its handle.
        let mut producer = unsafe { Nv12Producer::new(&device, W, H, 1) }.expect("NV12 producer");
        let handle = producer.handles()[0];
        // This test signs the picture with a local D3D11 fence (no encoder session is involved).
        producer.ready = Some({
            let mut fence = None;
            unsafe {
                producer
                    .device5
                    .CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)
            }
            .expect("producer fence");
            fence.expect("producer fence")
        });
        producer
            .submit(0, 3, 1)
            .expect("render the shared NV12 picture");
        let fence = producer.ready.as_ref().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while unsafe { fence.GetCompletedValue() } < 1 {
            assert!(
                Instant::now() < deadline,
                "the producer's blit never finished"
            );
            std::thread::sleep(Duration::from_millis(1));
        }

        // Open the same texture on a second D3D11 device, exactly as the encoder does.
        let (second, second_context) = open_d3d11(&device).expect("second D3D11 device");
        let device1: ID3D11Device1 = second.cast().expect("ID3D11Device1");
        let opened: ID3D11Texture2D =
            unsafe { device1.OpenSharedResource1(handle) }.expect("open the shared NV12 texture");
        let dst = create_texture(&second, &nv12_desc(W, H, false)).expect("destination");
        unsafe { second_context.CopyResource(&dst, &opened) };

        // Read the source (producer device) and the copy (second device) back as NV12 bytes.
        let source_bytes = producer.read_back(0).expect("read the source");
        let staging =
            create_texture(&second, &staging_nv12_desc(W, H)).expect("staging for the copy");
        let mut mapped = unsafe { std::mem::zeroed::<D3D11_MAPPED_SUBRESOURCE>() };
        let copied_bytes = unsafe {
            second_context.CopyResource(&staging, &dst);
            second_context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map the copy");
            let pitch = mapped.RowPitch as usize;
            let rows = H as usize + H as usize / 2;
            let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows);
            let out = bytes.to_vec();
            second_context.Unmap(&staging, 0);
            out
        };
        assert_eq!(
            source_bytes.len(),
            copied_bytes.len(),
            "both NV12 readbacks must have the same row pitch"
        );
        let delta = source_bytes
            .iter()
            .zip(&copied_bytes)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert_eq!(
            delta, 0,
            "NV12 -> NV12 copy changed a byte (max delta {delta})"
        );
        eprintln!(
            "hardware: NV12 -> NV12 copy is byte-exact across devices ({} bytes, 1 frame)",
            copied_bytes.len()
        );
    }

    /// The shared path must still respect repeats and PTS: two explicit repeats and a PTS gap are
    /// filled without dropping a picture, and the real frames are NV12 copies.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn shared_nv12_repeats_and_pts_stay_continuous() {
        const FRAMES: usize = 8;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        let (packets, copies) =
            run_nv12_pattern(&device, config(false, 0), FRAMES, &[(3, 2), (5, 3)])
                .expect("shared NV12 run");
        assert_eq!(copies, FRAMES as u64, "only real pictures are copied");
        let expected = FRAMES as u64 + 2 + 3;
        assert_eq!(packets.len() as u64, expected, "one packet per picture");
        let mut last_dts = i64::MIN;
        for (k, packet) in packets.iter().enumerate() {
            assert_eq!(packet.pts, k as u64, "PTS must stay continuous");
            assert!(!packet.data.is_empty(), "empty packet at pts {k}");
            assert!(packet.dts > last_dts, "DTS must increase in decode order");
            last_dts = packet.dts;
        }
        eprintln!(
            "hardware: shared NV12 kept {expected} pictures ({FRAMES} copies + 5 repeats) with \
             continuous PTS/DTS"
        );
    }

    /// A shared NV12 input that cannot be opened (a null handle here) must not fail the session:
    /// the encoder logs the reason and falls back to the BGRA canvas path, which keeps working.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn shared_nv12_falls_back_to_canvas() {
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        capture_logs();
        let (sink, packets) = packet_sink();
        let shared = SharedNv12 {
            handles: vec![HANDLE::default()],
        };
        // SAFETY: `device` outlives the encoder; the invalid handle must be refused, not used.
        let mut enc = unsafe {
            GpuEncoder::new_with_shared_nv12(
                &device,
                config(false, 0),
                EncoderOptions::default(),
                &shared,
                sink,
            )
        }
        .expect("the session must survive an unusable shared NV12 input");
        assert_eq!(
            enc.input_mode(),
            InputMode::Canvas,
            "an invalid handle must fall back to the canvas path"
        );
        assert_eq!(
            enc.slot_resources().len(),
            crate::DEFAULT_SLOTS,
            "the fallback must build the normal BGRA slots"
        );
        let stats = enc.stats.clone();
        let mut uploader = unsafe { Uploader::new(&device, &enc) }.expect("canvas uploader");
        feed(&mut enc, &mut uploader, 0, 6);
        drop(enc);
        assert!(
            !stats.failed.load(Ordering::Relaxed),
            "fallback encoder failed: {}",
            stats.error.lock()
        );
        assert_eq!(stats.frames.load(Ordering::Relaxed), 6);
        assert_eq!(stats.nv12_copies.load(Ordering::Relaxed), 0);
        assert_eq!(packets.lock().unwrap().len(), 6);
        let logs = CAPTURED.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logs.iter()
                .any(|l| l.contains("shared NV12 input unavailable")),
            "the fallback must log why it happened; logs: {logs:?}"
        );
        eprintln!("hardware: invalid shared NV12 input fell back to the BGRA canvas");
    }

    /// Measures the GPU work on the encoder thread: the BGRA -> NV12 video-processor blit versus the
    /// NV12 -> NV12 copy, batched so submission overhead is not charged per frame. The sizes match
    /// Ferrous's presets (1080p, 1440p, 4K).
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn nv12_copy_vs_video_processor_cost() {
        const WARMUP: usize = 20;
        const ITERS: usize = 60;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        let (d3d11, context) = open_d3d11(&device).expect("D3D11 device");
        let device5: ID3D11Device5 = d3d11.cast().expect("ID3D11Device5");
        let context4: ID3D11DeviceContext4 = context.cast().expect("ID3D11DeviceContext4");
        let vdev: ID3D11VideoDevice = d3d11.cast().expect("ID3D11VideoDevice");
        let vctx: ID3D11VideoContext1 = context.cast().expect("ID3D11VideoContext1");

        eprintln!("hardware: encoder-thread GPU cost, {WARMUP} warm-up + {ITERS} pictures");
        eprintln!("    size            BGRA->NV12 VP    NV12->NV12 copy   speedup");
        for (w, h) in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
            let bgra = create_texture(&d3d11, &bgra_desc(w, h)).expect("BGRA source");
            let pixels = vec![128u8; (w * h * 4) as usize];
            unsafe {
                context.UpdateSubresource(&bgra, 0, None, pixels.as_ptr().cast(), w * 4, 0);
            }
            let rate = DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            };
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: w,
                InputHeight: h,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
            };
            let (vp_enum, vp) = unsafe {
                let vp_enum = vdev
                    .CreateVideoProcessorEnumerator(&content)
                    .expect("video processor enumerator");
                let vp = vdev
                    .CreateVideoProcessor(&vp_enum, 0)
                    .expect("video processor");
                vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
                vctx.VideoProcessorSetStreamColorSpace1(
                    &vp,
                    0,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
                vctx.VideoProcessorSetOutputColorSpace1(
                    &vp,
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                );
                (vp_enum, vp)
            };
            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut in_view = None;
            unsafe {
                vdev.CreateVideoProcessorInputView(&bgra, &vp_enum, &in_desc, Some(&mut in_view))
                    .expect("input view");
            }
            let in_view = in_view.expect("input view");
            let mut nv12_src = Vec::new();
            let mut nv12_dst = Vec::new();
            let mut nv12_views = Vec::new();
            for _ in 0..4 {
                let src = create_texture(&d3d11, &nv12_desc(w, h, false)).expect("NV12 source");
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut view = None;
                unsafe {
                    vdev.CreateVideoProcessorOutputView(&src, &vp_enum, &out_desc, Some(&mut view))
                        .expect("output view");
                }
                let view = view.expect("view");
                // Make each source texture valid NV12 so the copy reads real bytes.
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: ManuallyDrop::new(Some(in_view.clone())),
                    ..Default::default()
                };
                let streams = [stream];
                unsafe {
                    vctx.VideoProcessorBlt(&vp, &view, 0, &streams)
                        .expect("warm-up blit");
                    let [mut stream] = streams;
                    ManuallyDrop::drop(&mut stream.pInputSurface);
                }
                nv12_src.push(src);
                nv12_views.push(view);
                nv12_dst.push(
                    create_texture(&d3d11, &nv12_desc(w, h, false)).expect("NV12 destination"),
                );
            }

            let fence: ID3D11Fence = {
                let mut fence = None;
                unsafe { device5.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) }
                    .expect("benchmark fence");
                fence.expect("benchmark fence")
            };
            let mut value = 0u64;
            let mut run = |op: &mut dyn FnMut(usize)| {
                let settle = |value: u64| {
                    unsafe {
                        context4.Signal(&fence, value).expect("signal");
                        context.Flush();
                    }
                    let deadline = Instant::now() + Duration::from_secs(30);
                    while unsafe { fence.GetCompletedValue() } < value {
                        assert!(Instant::now() < deadline, "the benchmark GPU work stalled");
                        std::hint::spin_loop();
                    }
                };
                for i in 0..WARMUP {
                    op(i % 4);
                }
                // Drain the warm-up before timing: otherwise its GPU work is charged to the first
                // measured picture and the first size looks slower than the bigger ones.
                value += 1;
                settle(value);
                let start = Instant::now();
                for i in 0..ITERS {
                    op(i % 4);
                }
                value += 1;
                settle(value);
                start.elapsed().as_secs_f64() * 1e6 / ITERS as f64
            };

            let vp_us = run(&mut |i| {
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: ManuallyDrop::new(Some(in_view.clone())),
                    ..Default::default()
                };
                let streams = [stream];
                unsafe {
                    vctx.VideoProcessorBlt(&vp, &nv12_views[i], 0, &streams)
                        .expect("VP blit");
                    let [mut stream] = streams;
                    ManuallyDrop::drop(&mut stream.pInputSurface);
                }
            });
            let copy_us = run(&mut |i| unsafe {
                context.CopyResource(&nv12_dst[i], &nv12_src[i]);
            });

            let nv12_mb = f64::from(w) * f64::from(h) * 1.5 / 1e6;
            eprintln!(
                "    {:>4}x{:<4}      {:>8.1} us      {:>8.1} us    {:>5.2}x  \
                 ({:.2} MB NV12/frame)",
                w,
                h,
                vp_us,
                copy_us,
                vp_us / copy_us,
                nv12_mb
            );
            assert!(
                copy_us < vp_us,
                "the NV12 copy ({copy_us:.1} us) must cost less than the video-processor blit \
                 ({vp_us:.1} us) at {w}x{h}"
            );
        }
    }

    /// Writes NV12 pictures into the encoder-owned shared ring from a D3D12 copy queue and signals
    /// the encoder's ready fence, exactly as the compositor would. The ring is created on D3D11 (the
    /// proven sharing direction) and exposed to D3D12 by the encoder.
    struct D3D12Nv12Writer {
        queue: ID3D12CommandQueue,
        allocator: ID3D12CommandAllocator,
        list: ID3D12GraphicsCommandList,
        upload: ID3D12Resource,
        /// Plane 0 (luma) and plane 1 (interleaved chroma): D3D12 gives each NV12 plane its own
        /// subresource and footprint.
        layouts: [D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
        total: usize,
        width: u32,
        height: u32,
    }

    impl D3D12Nv12Writer {
        unsafe fn new(device: &ID3D12Device, width: u32, height: u32) -> anyhow::Result<Self> {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(width),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            };
            let mut layouts =
                [unsafe { std::mem::zeroed::<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>() }; 2];
            let mut rows = [0u32; 2];
            let mut row_sizes = [0u64; 2];
            let mut total = 0u64;
            device.GetCopyableFootprints(
                &desc,
                0,
                2,
                0,
                Some(layouts.as_mut_ptr()),
                Some(rows.as_mut_ptr()),
                Some(row_sizes.as_mut_ptr()),
                Some(&mut total),
            );
            let mut upload = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_UPLOAD,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Alignment: 0,
                    Width: total,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                },
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut upload,
            )?;
            let upload = upload.ok_or_else(|| anyhow::anyhow!("no upload buffer"))?;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    ..Default::default()
                })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_COPY,
                &allocator,
                None::<&ID3D12PipelineState>,
            )?;
            list.Close()?;
            Ok(Self {
                queue,
                allocator,
                list,
                upload,
                layouts,
                total: total as usize,
                width,
                height,
            })
        }

        /// Fills `target` (the encoder's NV12 ring slot) with frame `frame` and signals `ready`.
        fn write(
            &mut self,
            target: &ID3D12Resource,
            frame: usize,
            value: u64,
            ready: &ID3D12Fence,
        ) -> anyhow::Result<()> {
            let f = frame as u32;
            unsafe {
                let mut ptr = std::ptr::null_mut();
                self.upload.Map(0, None, Some(&mut ptr))?;
                let bytes = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), self.total);
                bytes.fill(0);
                // Luma plane.
                let luma = &self.layouts[0];
                let luma_pitch = luma.Footprint.RowPitch as usize;
                let luma_start = luma.Offset as usize;
                for y in 0..self.height as usize {
                    let row = &mut bytes[luma_start + y * luma_pitch..][..self.width as usize];
                    for (x, v) in row.iter_mut().enumerate() {
                        *v = (16 + ((x as u32 * 219 / self.width + f * 9) % 220)) as u8;
                    }
                }
                // Interleaved chroma plane, half the height.
                let chroma = &self.layouts[1];
                let chroma_pitch = chroma.Footprint.RowPitch as usize;
                let chroma_start = chroma.Offset as usize;
                let chroma_rows = self.height as usize / 2;
                for y in 0..chroma_rows {
                    let row =
                        &mut bytes[chroma_start + y * chroma_pitch..][..(self.width as usize & !1)];
                    for (x, v) in row.iter_mut().enumerate() {
                        *v = if x % 2 == 0 {
                            (96 + ((x as u32 / 2 + f) % 64)) as u8
                        } else {
                            (160 - ((y as u32 + f) % 64)) as u8
                        };
                    }
                }
                self.upload.Unmap(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: 0,
                        End: self.total,
                    }),
                );

                self.allocator.Reset()?;
                self.list
                    .Reset(&self.allocator, None::<&ID3D12PipelineState>)?;
                let mut to_dest = transition(
                    target,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                );
                let mut to_common = transition(
                    target,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COMMON,
                );
                self.list.ResourceBarrier(&[to_dest.clone()]);
                for (plane, layout) in self.layouts.iter().enumerate() {
                    let mut src = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(self.upload.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: *layout,
                        },
                    };
                    let mut dst = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(target.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            SubresourceIndex: plane as u32,
                        },
                    };
                    self.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                    ManuallyDrop::drop(&mut src.pResource);
                    ManuallyDrop::drop(&mut dst.pResource);
                }
                self.list.ResourceBarrier(&[to_common.clone()]);
                drop_barrier_resource(&mut to_dest);
                drop_barrier_resource(&mut to_common);
                self.list.Close()?;
                let lists = [Some(self.list.cast::<ID3D12CommandList>()?)];
                self.queue.ExecuteCommandLists(&lists);
                ready.Signal(value)?;
            }
            Ok(())
        }
    }

    /// The compositor-shaped case: the encoder allocates the NV12 ring on D3D11, exposes it to
    /// D3D12, the renderer writes NV12 into it and the encoder copies NV12 -> NV12 and encodes.
    #[test]
    #[ignore = "needs an NVIDIA GPU with NVENC"]
    fn shared_nv12_slots_from_d3d12_compositor() {
        const FRAMES: u64 = 8;
        let _guard = HARDWARE.lock().unwrap_or_else(|poison| poison.into_inner());
        assert!(
            Api::load().is_ok(),
            "this test needs the NVIDIA NVENC driver"
        );
        let device = open_device().expect("D3D12 device on an NVIDIA adapter");
        capture_logs();
        let (sink, packets) = packet_sink();
        // SAFETY: `device` outlives the encoder; the ring it creates is shared with this device.
        let mut enc = unsafe {
            GpuEncoder::new_with_nv12_slots(
                &device,
                losslessish_config(),
                EncoderOptions::default(),
                sink,
            )
        }
        .expect("in-process NVENC session");
        let logs = CAPTURED.lock().unwrap_or_else(|p| p.into_inner()).clone();
        for line in &logs {
            eprintln!("log: {line}");
        }
        assert_eq!(
            enc.input_mode(),
            InputMode::SharedNv12,
            "the encoder's own NV12 ring must share to D3D12"
        );
        assert_eq!(
            enc.nv12_resources().len(),
            crate::DEFAULT_SLOTS,
            "one D3D12 NV12 resource per slot"
        );
        let stats = enc.stats.clone();
        let mut writer = unsafe { D3D12Nv12Writer::new(&device, W, H) }.expect("D3D12 NV12 writer");
        for pts in 0..FRAMES {
            let pending = acquire(&mut enc);
            let target = enc.nv12_resources()[pending.slot].clone();
            writer
                .write(&target, pts as usize, pending.value, enc.ready_fence())
                .expect("write the compositor NV12 picture");
            enc.submitted(pending, pts);
            wait_pictures(&enc, pts + 1);
        }
        drop(enc);
        assert!(
            !stats.failed.load(Ordering::Relaxed),
            "encoder failed: {}",
            stats.error.lock()
        );
        assert_eq!(
            stats.nv12_copies.load(Ordering::Relaxed),
            FRAMES,
            "every picture must be a NV12 copy"
        );
        let packets = Arc::try_unwrap(packets)
            .expect("sink released")
            .into_inner()
            .unwrap();
        assert_eq!(packets.len() as u64, FRAMES);
        for (k, p) in packets.iter().enumerate() {
            assert_eq!(p.pts, k as u64, "PTS must stay continuous");
            assert!(!p.data.is_empty(), "empty packet at pts {k}");
        }
        eprintln!(
            "hardware: a D3D12 compositor wrote {FRAMES} pictures into the encoder's NV12 ring \
             ({FRAMES} NV12 copies, continuous PTS)"
        );
    }
}
