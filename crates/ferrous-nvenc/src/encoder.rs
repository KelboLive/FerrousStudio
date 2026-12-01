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

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::atomic::Ordering;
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
const SLOTS: usize = 3;
/// GENERIC_ALL, for shared handles.
const GENERIC_ALL: u32 = 0x1000_0000;

enum Job {
    /// The canvas is in `slot` once the ready fence reaches `ready`.
    Frame { slot: usize, ready: u64, pts: u64 },
    /// No new picture this tick (a static scene): encode the previous one again.
    Repeat { pts: u64 },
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
    tx: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    pub stats: Arc<Stats>,
    pub config: Config,
}

/// A frame the render thread is about to copy into a slot.
pub struct Pending {
    pub slot: usize,
    pub value: u64,
}

/// The first render slot at or after `start` that the encoder has finished with, if any.
///
/// Scanning (rather than only looking at `start`) matters when the slot in hand happens to be the
/// one the encoder still holds: another of the three is often free and a frame can be drawn into
/// it instead of being skipped.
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
    /// Sets up the shared slots, the D3D11 device on the same GPU and the NVENC session.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device.
    pub unsafe fn new(d3d12: &ID3D12Device, config: Config, sink: Sink) -> anyhow::Result<Self> {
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
        let lookahead = if config.lookahead { 20 } else { 0 };
        let bframes = if config.codec == Codec::Av1 {
            0
        } else {
            config.bframes.min(4)
        };
        let pool = 4 + lookahead as usize + bframes as usize;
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
        let mut frames = Vec::new();
        let mut outs = Vec::new();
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
            frames.push(NvFrame {
                _tex: tex,
                view: view.ok_or_else(|| anyhow::anyhow!("no output view"))?,
                registered,
                mapped: std::ptr::null_mut(),
                mapped_fmt: _NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12,
            });
            outs.push(OutSlot {
                bitstream: enc.bitstream_buffer()?,
                input: 0,
            });
        }

        let stats = Arc::new(Stats::default());
        let (tx, rx) = crossbeam_channel::bounded::<Job>(SLOTS + 2);
        let worker = Worker {
            enc,
            context: context.clone(),
            context4,
            vctx,
            vp,
            in_views,
            ready11,
            free11,
            frames,
            input_refs: vec![0; pool],
            outs,
            pending: Vec::new(),
            submitted: 0,
            collected: 0,
            last_input: None,
            first: true,
            first_pts: None,
            bframes,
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
            "GPU encoder: {:?} {}x{} -> {}x{} at {} fps, {:?}, p{}",
            config.codec,
            iw,
            ih,
            ow,
            oh,
            config.fps,
            config.rate,
            config.preset
        );
        Ok(Self {
            slots: slots12,
            last_use: [0; SLOTS],
            ready,
            free,
            value: 0,
            next: 0,
            sent_pts: None,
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
    pub fn tick(&mut self, pts: u64) {
        if self.sent_pts.is_some_and(|s| s < pts) {
            self.send(Job::Repeat { pts });
        }
    }

    fn send(&mut self, job: Job) {
        let pts = match &job {
            Job::Frame { pts, .. } | Job::Repeat { pts } => *pts,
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

/// One NVENC input (NV12 texture) in the picture pool.
struct NvFrame {
    /// Kept alive for the registered handle and the output view.
    _tex: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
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
    /// Pictures handed to NVENC, and pictures whose output has been collected (the output slot is
    /// these counts modulo the pool size).
    submitted: u64,
    collected: u64,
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
    _slots11: Vec<ID3D11Texture2D>,
    _device: ID3D11Device,
    _api: Arc<Api>,
}

impl Worker {
    fn run(&mut self, rx: Receiver<Job>) {
        let mut next_pts: Option<u64> = None;
        for job in rx {
            let pts = match job {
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
        let start = (self.submitted % self.frames.len() as u64) as usize;
        let i = free_input(&self.input_refs, start)
            .ok_or_else(|| anyhow::anyhow!("no free input picture"))?;
        // Normally already unmapped (its references reached zero), but never convert into a
        // texture NVENC still has mapped.
        self.unmap_input(i)?;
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
                .VideoProcessorBlt(&self.vp, &self.frames[i].view, 0, &streams);
            let [mut stream] = streams;
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r?;
            // The slot may be overwritten once the conversion above has run.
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
    fn make_room(&mut self) -> anyhow::Result<()> {
        while self.submitted - self.collected >= self.outs.len() as u64 {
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
        let out = output_slot(self.submitted, self.outs.len());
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
        self.submitted += 1;
        // With look-ahead NVENC holds pictures back; collect only what can no longer be pending
        // (the pool keeps one entry free for the next picture).
        while self.submitted - self.collected > (self.outs.len() as u64).saturating_sub(1) {
            self.collect_one()?;
        }
        Ok(())
    }

    /// Waits for the oldest submitted picture's output, hands it to the sink and releases its input.
    fn collect_one(&mut self) -> anyhow::Result<()> {
        if self.collected >= self.submitted {
            return Ok(());
        }
        let out = output_slot(self.collected, self.outs.len());
        let bitstream = self.outs[out].bitstream;
        let f = &self.enc.api.f;
        let (lock, unlock) = (
            f.nvEncLockBitstream
                .ok_or_else(|| anyhow::anyhow!("no lock entry"))?,
            f.nvEncUnlockBitstream
                .ok_or_else(|| anyhow::anyhow!("no unlock entry"))?,
        );
        // SAFETY: the buffer belongs to a picture submitted to this session; locking waits for it.
        let (keep_going, output_pts) = unsafe {
            let mut l: NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
            l.version = struct_ver(2) | (1 << 31);
            l.outputBitstream = bitstream;
            check("lock bitstream", lock(self.enc.enc, &mut l))?;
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
            let dts = self.collected as i64 - i64::from(self.bframes);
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
        self.collected += 1;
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
            unsafe {
                let mut p: NV_ENC_PIC_PARAMS = std::mem::zeroed();
                p.version = struct_ver(7) | (1 << 31);
                p.encodePicFlags = _NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_EOS;
                let _ = encode(self.enc.enc, &mut p);
            }
        }
        // Drain every picture still pending (look-ahead and B-frames included). Bounded: each
        // iteration advances `collected`, and there are only `submitted - collected` left, so this
        // also runs when the sink already asked us to stop.
        while self.collected < self.submitted {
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
    use super::{free_input, free_slot, output_slot};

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
    fn free_slot_is_none_only_when_all_three_are_busy() {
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

    use windows::core::{IUnknown, Interface};
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory4};

    use super::{Api, Codec, Config, GpuEncoder, Rate};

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
            let row_pitch = (W * 4 + 255) & !255;
            let size = row_pitch as u64 * H as u64;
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
                row_pitch,
                size,
            })
        }

        fn submit(&mut self, slot: usize, grey: u8, value: u64) -> anyhow::Result<()> {
            let row = &mut self.rows[slot];
            // SAFETY: the upload buffer lives as long as `row`; the copy is recorded below.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                row.upload.Map(0, None, Some(&mut ptr))?;
                let bytes = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), self.size as usize);
                for y in 0..H as usize {
                    let line = &mut bytes[y * self.row_pitch as usize..][..(W * 4) as usize];
                    for px in line.as_chunks_mut::<4>().0 {
                        px[0] = grey;
                        px[1] = grey;
                        px[2] = grey;
                        px[3] = 255;
                    }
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
                                Width: W,
                                Height: H,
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
            lookahead,
            multipass: false,
            bframes,
            b_ref: false,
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
}
