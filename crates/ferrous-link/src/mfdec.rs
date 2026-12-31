//! Windows' Media Foundation video decoder, used through Direct3D 11 so the work happens on the GPU's
//! video engine (DXVA: NVDEC on NVIDIA, the equivalents on AMD and Intel).
//!
//! The decoder is asked for NV12 and hands each picture back as a Direct3D texture; the texture is copied
//! to a CPU-readable one and from there into an NV12 buffer. With "Keep Link pictures on the GPU" on, the
//! texture is instead converted to BGRA by the video processor and shared with the compositor, so the
//! picture never visits memory - and, since AUDIT-LINK-FULL L10, never copied either: the blit writes the
//! ring slot itself (`GpuOut::publish`) instead of a private texture that the ring then copies.
//!
//! Whether a picture may stay on the GPU is decided for **every picture** by [`crate::gpu_path`]
//! (AUDIT-LINK-FULL C8/L9): a picture that cannot be published falls back to the memory path for that
//! picture and the next one retries on a bounded schedule; the decoder's adapter is compared with the
//! compositor's LUID for every picture and repaired at a keyframe; repeated failures stop the attempts
//! with a counter and a published state instead of a silent downgrade for the session.
//!
//! `FERROUS_GPU_STATS=1` logs the shape of the path every five seconds:
//! `link gpu: vp blits 1.00/frame, slot copies 0.00/frame, direct 1.00/frame, ring 4x8.29 MB, ...`.

use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use windows::core::{Interface, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::gpu_path::{GpuPath, MAX_CONSECUTIVE_FAILURES};
use crate::native::{Decoded, PictureDecoder};
use crate::tsdemux::{AccessUnit, VideoCodec};

/// Media Foundation hardware decoder.
pub struct MfDecoder {
    /// The device, the transform and the manager that binds one to the other; replaced when the
    /// compositor turns out to draw on another adapter (see `repair_adapter`).
    parts: Parts,
    codec: VideoCodec,
    w: u32,
    h: u32,
    pts: i64,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// Converts to colour on the GPU and shares the picture, made at the first picture kept on the GPU.
    gpu: Option<GpuOut>,
    /// C8/L9: whether this picture may stay on the GPU, the retry schedule and the counters the engine
    /// publishes. Shared with the status reader (`crate::gpu_path::statuses`).
    path: Arc<Mutex<GpuPath>>,
    /// `FERROUS_GPU_STATS=1`: when the last line was printed and the counters it covered.
    stats: Option<Stats>,
}

/// One decoder device and the Media Foundation transform bound to it.
struct Parts {
    mft: IMFTransform,
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    /// Kept alive: the decoder borrows the device through it.
    _manager: IMFDXGIDeviceManager,
    /// The adapter the device is on (as the ring reports it), compared with the compositor's every
    /// picture.
    luid: Option<i64>,
    /// For the pictures that are read back; the others settle in the ring.
    settle: Option<ferrous_nvenc::settle::Source>,
}

/// NV12 to BGRA on the decoder's own device, into textures the compositor opens directly.
struct GpuOut {
    vdev: ID3D11VideoDevice,
    /// The video context the blit is issued on (queried once, not per frame).
    vctx: ID3D11VideoContext,
    venum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    ring: crate::gpu_ring::Ring,
    /// One output view per ring slot (L10): the blit writes the slot itself, so no copy follows. Empty
    /// when the driver refused one and [`Self::target`] is in use instead.
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    /// The pre-L10 shape, kept as a one-line fallback: a private BGRA target that the ring then copies.
    /// A driver that refuses a video processor output view on a shared texture degrades to today's
    /// behaviour instead of failing the whole GPU path.
    target: Option<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
    /// Input views of the decoder's textures (it reuses a small pool), by texture and array slice.
    views: Vec<((usize, u32), ID3D11VideoProcessorInputView)>,
}

/// Which output path a [`GpuOut`] is built with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Blit into the ring slot (L10).
    Direct,
    /// Blit into the ring slot, or fall back to a private target when the driver refuses (production).
    DirectFirst,
    /// Blit into a private target and copy into the ring (behaviour before L10).
    Copy,
}

/// One published picture and how it was made.
pub(crate) struct Published {
    pub frame: VideoFrame,
    /// The ring slot it was blitted into (the direct path), `None` when it was copied into one. The
    /// tests use it to prove a held slot is never handed out again; publishing itself does not.
    #[allow(dead_code)]
    pub slot: Option<usize>,
    /// The blit wrote the slot itself, so no `CopyResource` followed.
    pub direct: bool,
}

/// Why a picture could not be published as a shared GPU texture.
enum PublishError {
    /// Every ring slot is still referenced by a consumer. Not a GPU fault: the picture goes to memory
    /// and the next one tries again (C8/L9).
    SlotsBusy,
    /// A Direct3D call failed.
    Device(anyhow::Error),
}

impl std::fmt::Debug for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SlotsBusy => f.write_str("every shared texture is still in use"),
            Self::Device(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<windows::core::Error> for PublishError {
    fn from(e: windows::core::Error) -> Self {
        Self::Device(e.into())
    }
}

impl From<anyhow::Error> for PublishError {
    fn from(e: anyhow::Error) -> Self {
        Self::Device(e)
    }
}

// The decoder is built on the thread that uses it and never moved after.
unsafe impl Send for MfDecoder {}

fn size_attr(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

impl MfDecoder {
    /// Creates a decoder for `codec` at `w` x `h`.
    pub fn new(codec: VideoCodec, w: u32, h: u32) -> anyhow::Result<Self> {
        // SAFETY: plain initialisation calls. Already initialised on this thread is fine (S_FALSE).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Media Foundation didn't start")?;
        }
        // The decoder's Drop shuts Media Foundation down; a failed build has no decoder to do it.
        Self::build(codec, w, h).inspect_err(|_| {
            // SAFETY: balances the MFStartup above.
            unsafe {
                let _ = MFShutdown();
            }
        })
    }

    fn build(codec: VideoCodec, w: u32, h: u32) -> anyhow::Result<Self> {
        // On the compositor's adapter when it wants pictures kept on the GPU, so it can open them - but
        // this is a *first* guess, not a decision: `repair_adapter` re-checks it for every picture.
        let adapter = crate::gpu_frames().and_then(|l| unsafe { adapter_by_luid(l) });
        let parts = unsafe { Parts::open(codec, w, h, adapter) }?;
        let path = Arc::new(Mutex::new(GpuPath::new(parts.luid)));
        crate::gpu_path::register(&path);
        Ok(Self {
            parts,
            codec,
            w,
            h,
            pts: 0,
            staging: None,
            gpu: None,
            path,
            stats: Stats::from_env(),
        })
    }

    /// Takes every picture the decoder has ready.
    fn drain(
        &mut self,
        take: &mut dyn FnMut(usize) -> Vec<u8>,
        emit: &mut dyn FnMut(Decoded),
    ) -> anyhow::Result<()> {
        unsafe {
            loop {
                let mut out = MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(None),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                };
                let mut status = 0u32;
                let r = self
                    .mft()
                    .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
                let sample = ManuallyDrop::take(&mut out.pSample);
                let _events = ManuallyDrop::take(&mut out.pEvents);
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        // The stream's real size became known: pick the output format again.
                        set_nv12_output(self.mft())?;
                        continue;
                    }
                    Err(e) => return Err(anyhow!(e).context("decoding failed")),
                }
                let Some(sample) = sample else { continue };
                let v = self.read(&sample, take)?;
                emit(v);
            }
        }
    }

    fn mft(&self) -> &IMFTransform {
        &self.parts.mft
    }

    /// Copies a decoded NV12 texture out to memory, cropped to the announced size - or keeps it on the
    /// GPU when [`crate::gpu_path`] says this picture may stay there.
    fn read(
        &mut self,
        sample: &IMFSample,
        take: &mut dyn FnMut(usize) -> Vec<u8>,
    ) -> anyhow::Result<Decoded> {
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() else {
                bail!("the decoder gave a software picture, not a GPU one");
            };
            let mut raw = std::ptr::null_mut();
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let tex = ID3D11Texture2D::from_raw(raw);
            let sub = dxgi.GetSubresourceIndex()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_NV12 || desc.Width < self.w || desc.Height < self.h {
                bail!(
                    "the decoded picture ({}x{}) is smaller than the stream announced ({}x{})",
                    desc.Width,
                    desc.Height,
                    self.w,
                    self.h
                );
            }
            // C8/L9: decided for this picture, not once for the session.
            let now = Instant::now();
            if self.path.lock().wants_gpu(crate::gpu_frames(), now) {
                match self.publish_shared(&tex, sub) {
                    Ok(Published { frame, direct, .. }) => {
                        self.path.lock().published(direct);
                        return Ok(Decoded::Gpu(frame));
                    }
                    Err(PublishError::SlotsBusy) => {
                        // A consumer is a few pictures behind: this one is read back, the next tries
                        // the GPU path again, and nothing about the path is considered broken.
                        self.path.lock().slot_busy();
                    }
                    Err(PublishError::Device(e)) => {
                        let (attempt, gave_up) = {
                            let mut p = self.path.lock();
                            p.failed(now, format!("{e:#}"));
                            (p.consecutive(), p.gave_up())
                        };
                        // A failed conversion can leave the processor or its textures in a bad state:
                        // make them again for the next picture.
                        self.gpu = None;
                        if gave_up {
                            log::warn!(
                                "Link pictures on the GPU keep failing ({e:#}); reading them into \
                                 memory for the rest of this session after {attempt} tries in a row \
                                 (a new compositor device tries again)"
                            );
                        } else if attempt == 1 {
                            log::warn!(
                                "Link picture on the GPU failed ({e:#}); reading this one into \
                                 memory and retrying the GPU path"
                            );
                        } else {
                            log::info!(
                                "Link picture on the GPU failed again ({e:#}); retry {attempt} of \
                                 {MAX_CONSECUTIVE_FAILURES}"
                            );
                        }
                    }
                }
            }
            self.path.lock().in_memory();
            let staging = match &self.staging {
                Some((t, sw, sh)) if (*sw, *sh) == (desc.Width, desc.Height) => t.clone(),
                _ => {
                    let sd = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut t = None;
                    self.parts.device.CreateTexture2D(&sd, None, Some(&mut t))?;
                    let t = t.ok_or_else(|| anyhow!("no staging texture"))?;
                    self.staging = Some((t.clone(), desc.Width, desc.Height));
                    t
                }
            };
            self.parts
                .ctx
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, sub, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.parts
                .ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let (w, h) = (self.w as usize, self.h as usize);
            let pitch = mapped.RowPitch as usize;
            let base = mapped.pData as *const u8;
            let mut v = take(w * h * 3 / 2);
            v.resize(w * h * 3 / 2, 0);
            for y in 0..h {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), v.as_mut_ptr().add(y * w), w);
            }
            // The chroma plane follows the luma plane in the texture's full (aligned) height.
            let uv = base.add(pitch * desc.Height as usize);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(
                    uv.add(y * pitch),
                    v.as_mut_ptr().add(w * h + y * w),
                    w,
                );
            }
            self.parts.ctx.Unmap(&staging, 0);
            if let Some(settle) = &mut self.parts.settle {
                settle.done();
            }
            Ok(Decoded::Nv12(v))
        }
    }

    /// Publishes the decoded texture as a shared BGRA picture (made on the decoder's own device, whose
    /// adapter [`GpuPath::wants_gpu`] has already matched to the compositor's).
    unsafe fn publish_shared(
        &mut self,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> Result<Published, PublishError> {
        if self.gpu.is_none() {
            self.gpu = Some(GpuOut::new(
                &self.parts.device,
                &self.parts.ctx,
                self.w,
                self.h,
            )?);
        }
        let ctx = self.parts.ctx.clone();
        self.gpu
            .as_mut()
            .expect("made above")
            .publish(&ctx, tex, sub)
    }

    /// C8/L9: the compositor can move to another adapter (a device rebuild) or answer only after this
    /// decoder was opened. Rebuild the decoder's device there - **at a keyframe only**, so the fresh
    /// Media Foundation decoder starts clean, exactly like a receiver joining the stream.
    unsafe fn repair_adapter(&mut self, au: &AccessUnit) {
        let Some(luid) = self.path.lock().rebuild_wanted() else {
            return;
        };
        if !is_keyframe(au.codec, &au.data) {
            return;
        }
        let now = Instant::now();
        let Some(adapter) = adapter_by_luid(luid) else {
            self.path
                .lock()
                .failed(now, format!("no adapter with LUID {luid:#x}"));
            return;
        };
        let parts = match Parts::open(self.codec, self.w, self.h, Some(adapter)) {
            Ok(parts) => parts,
            Err(e) => {
                self.path.lock().failed(
                    now,
                    format!("rebuilding the decoder on {luid:#x} failed: {e:#}"),
                );
                return;
            }
        };
        let actual = parts.luid;
        self.parts.close();
        self.parts = parts;
        self.gpu = None;
        self.staging = None;
        if actual == Some(luid) {
            self.path.lock().rebuilt(actual);
            log::info!("Link decoder rebuilt on the compositor's adapter ({luid:#x})");
        } else {
            let mut p = self.path.lock();
            p.set_device(actual);
            p.failed(
                now,
                format!("the decoder landed on adapter {actual:x?}, not {luid:#x}"),
            );
        }
    }

    /// `FERROUS_GPU_STATS=1`: one line every five seconds with the path's shape (L9 and L10 counters).
    fn log_stats(&mut self) {
        let Some(stats) = self.stats.as_mut() else {
            return;
        };
        if stats.last.elapsed() < Duration::from_secs(5) {
            return;
        }
        let st = self.path.lock().status(crate::gpu_frames(), Instant::now());
        let counts = Counts {
            pictures: st.on_gpu + st.in_memory,
            on_gpu: st.on_gpu,
            in_memory: st.in_memory,
            direct: st.direct,
            copies: st.copies,
            slot_busy: st.slot_busy,
            failures: st.failures,
        };
        let line = counts.since(stats.last_counts, self.w, self.h);
        if let Some(line) = line {
            log::info!("{line} (state {})", st.state);
        }
        stats.last = Instant::now();
        stats.last_counts = counts;
    }
}

impl Parts {
    /// Opens a decoder device and the transform for `codec`, on `adapter` when one is named.
    unsafe fn open(
        codec: VideoCodec,
        w: u32,
        h: u32,
        adapter: Option<IDXGIAdapter>,
    ) -> anyhow::Result<Self> {
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(
            adapter.as_ref(),
            if adapter.is_some() {
                D3D_DRIVER_TYPE_UNKNOWN
            } else {
                D3D_DRIVER_TYPE_HARDWARE
            },
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
        .context("no Direct3D 11 device for decoding")?;
        let device = device.ok_or_else(|| anyhow!("no Direct3D 11 device"))?;
        let ctx = ctx.ok_or_else(|| anyhow!("no Direct3D 11 context"))?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut manager = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager: IMFDXGIDeviceManager = manager.ok_or_else(|| anyhow!("no device manager"))?;
        manager.ResetDevice(&device, token)?;

        let subtype = match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
        };
        let mft =
            find_decoder(subtype).with_context(|| format!("Windows has no {codec:?} decoder"))?;
        let attrs = mft.GetAttributes()?;
        // Hardware decoding needs a decoder that works with Direct3D 11 and unlocking it for use.
        if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
            bail!("the {codec:?} decoder can't use the GPU");
        }
        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, size_attr(w, h))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(0, &t, 0)
            .context("the decoder refused the stream's format")?;
        set_nv12_output(&mft)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        // The adapter the device actually landed on: the compositor's check, for every picture.
        let luid = crate::gpu_ring::adapter_luid(&device).ok();
        let settle = ferrous_nvenc::settle::Source::context(
            &device,
            &ctx,
            ferrous_nvenc::settle::Level::Convert,
        );
        Ok(Self {
            settle,
            mft,
            ctx,
            device,
            _manager: manager,
            luid,
        })
    }

    /// Ends the transform and releases the device. Media Foundation itself is shut down once, by the
    /// decoder's `Drop`.
    unsafe fn close(&mut self) {
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
        let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
    }
}

impl GpuOut {
    /// The production shape: blit straight into the ring slot when the driver allows it, else keep the
    /// private target and the copy (today's behaviour, and never a reason to drop to the CPU path).
    /// [`crate::gpu_path::force_copy_path`] overrides the first choice, for measurement.
    unsafe fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
    ) -> anyhow::Result<Self> {
        let mode = if crate::gpu_path::copy_path_forced() {
            Mode::Copy
        } else {
            Mode::DirectFirst
        };
        Self::open(device, ctx, w, h, mode)
    }

    unsafe fn open(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        mode: Mode,
    ) -> anyhow::Result<Self> {
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext1 = ctx.cast()?;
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
        let venum = vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = vdev.CreateVideoProcessor(&venum, 0)?;
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        vctx.VideoProcessorSetStreamColorSpace1(
            &vp,
            0,
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
        );
        vctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        // The decoder's texture is padded to its alignment: take only the announced picture.
        let rect = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&rect));
        vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&rect));
        vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&rect));
        let ring = crate::gpu_ring::Ring::new(device, ctx, w, h)?;
        let mut gpu = Self {
            vdev,
            vctx: vctx.cast()?,
            venum,
            vp,
            ring,
            out_views: Vec::new(),
            target: None,
            views: Vec::new(),
        };
        let odesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        if mode != Mode::Copy {
            let slots = crate::gpu_ring::slots();
            let mut views = Vec::with_capacity(slots);
            let mut refused = None;
            for i in 0..slots {
                let mut view = None;
                match gpu.vdev.CreateVideoProcessorOutputView(
                    &gpu.ring.slot_texture(i),
                    &gpu.venum,
                    &odesc,
                    Some(&mut view),
                ) {
                    Ok(()) => match view {
                        Some(view) => views.push(view),
                        None => {
                            refused = Some(anyhow!("no output view for ring slot {i}"));
                            break;
                        }
                    },
                    Err(e) => {
                        refused = Some(
                            anyhow!(e)
                                .context(format!("a video processor output view on ring slot {i}")),
                        );
                        break;
                    }
                }
            }
            if views.len() == slots {
                gpu.out_views = views;
                return Ok(gpu);
            }
            if mode == Mode::Direct {
                return Err(refused.unwrap_or_else(|| anyhow!("no output views")));
            }
            log::info!(
                "Link GPU pictures: the video processor won't render into a shared texture ({}); \
                 converting into a private one and copying it into the ring instead",
                refused.map(|e| format!("{e:#}")).unwrap_or_default()
            );
        }
        let bgra = {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut bgra = None;
            device.CreateTexture2D(&desc, None, Some(&mut bgra))?;
            bgra.ok_or_else(|| anyhow!("no BGRA texture"))?
        };
        let mut out_view = None;
        gpu.vdev
            .CreateVideoProcessorOutputView(&bgra, &gpu.venum, &odesc, Some(&mut out_view))?;
        gpu.target = Some((bgra, out_view.ok_or_else(|| anyhow!("no output view"))?));
        Ok(gpu)
    }

    /// Whether the blit writes the ring slot itself (L10).
    #[cfg(test)]
    fn direct(&self) -> bool {
        !self.out_views.is_empty()
    }

    /// Publishes one picture. The slot is reserved **before** the blit, so a picture that no slot can
    /// take costs no GPU work at all (the pre-L10 order blitted into the private target first).
    unsafe fn publish(
        &mut self,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> Result<Published, PublishError> {
        let view = self.input_view(tex, sub)?;
        if !self.out_views.is_empty() {
            let Some(slot) = self.ring.acquire() else {
                return Err(PublishError::SlotsBusy);
            };
            self.blit(view, &self.out_views[slot])?;
            let frame = self.ring.publish_current(slot, ctx)?;
            return Ok(Published {
                frame,
                slot: Some(slot),
                direct: true,
            });
        }
        let (target, out) = self
            .target
            .as_ref()
            .ok_or_else(|| anyhow!("no output target"))?;
        self.blit(view, out)?;
        let frame = self
            .ring
            .publish(ctx, target)?
            .ok_or(PublishError::SlotsBusy)?;
        Ok(Published {
            frame,
            slot: None,
            direct: false,
        })
    }

    /// The input view of a decoded texture (the decoder reuses a small pool, so they are cached).
    unsafe fn input_view(
        &mut self,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> Result<ID3D11VideoProcessorInputView, PublishError> {
        let key = (tex.as_raw() as usize, sub);
        if let Some((_, view)) = self.views.iter().find(|(k, _)| *k == key) {
            return Ok(view.clone());
        }
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: sub,
                },
            },
        };
        let mut view = None;
        self.vdev
            .CreateVideoProcessorInputView(tex, &self.venum, &desc, Some(&mut view))?;
        let view = view.ok_or_else(|| anyhow!("no input view"))?;
        if self.views.len() >= 64 {
            self.views.clear();
        }
        self.views.push((key, view.clone()));
        Ok(view)
    }

    /// One NV12 to BGRA conversion into `out`, on the decoder's context.
    unsafe fn blit(
        &self,
        input: ID3D11VideoProcessorInputView,
        out: &ID3D11VideoProcessorOutputView,
    ) -> windows::core::Result<()> {
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(input)),
            ..Default::default()
        };
        let streams = [stream];
        let r = self.vctx.VideoProcessorBlt(&self.vp, out, 0, &streams);
        let [mut stream] = streams;
        ManuallyDrop::drop(&mut stream.pInputSurface);
        r
    }
}

/// Whether this access unit starts a keyframe: a fresh decoder starts clean on it (H.264 IDR, HEVC
/// IDR/CRA), and the sender repeats the parameter sets before one. Only such a picture may be used to
/// rebuild the decoder's device (C8/L9).
fn is_keyframe(codec: VideoCodec, data: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let nal = i + 3;
            let Some(&head) = data.get(nal) else {
                return false;
            };
            let key = match codec {
                // H.264: forbidden_zero_bit(1) nal_ref_idc(2) nal_unit_type(5).
                VideoCodec::H264 => (head & 0x1f) == 5,
                // HEVC: forbidden(1) nal_unit_type(6) layer(6) tid(3); IDR_W_RADL 19, IDR_N_LP 20, CRA 21.
                VideoCodec::Hevc => matches!((head >> 1) & 0x3f, 19..=21),
            };
            if key {
                return true;
            }
            i = nal;
        } else {
            i += 1;
        }
    }
    false
}

/// The adapter with this LUID, if it is present.
unsafe fn adapter_by_luid(luid: i64) -> Option<IDXGIAdapter> {
    let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
    let id = windows::Win32::Foundation::LUID {
        LowPart: luid as u32,
        HighPart: (luid >> 32) as i32,
    };
    factory.EnumAdapterByLuid::<IDXGIAdapter>(id).ok()
}

impl PictureDecoder for MfDecoder {
    fn decode(
        &mut self,
        au: &AccessUnit,
        take: &mut dyn FnMut(usize) -> Vec<u8>,
        emit: &mut dyn FnMut(Decoded),
    ) -> anyhow::Result<()> {
        unsafe {
            // C8/L9: before this picture is fed, follow the compositor to another adapter if it moved.
            self.repair_adapter(au);
            let buf = MFCreateMemoryBuffer(au.data.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(au.data.as_ptr(), p, au.data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(au.data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(self.pts)?;
            self.pts += 166_666;
            let mut tries = 0;
            loop {
                match self.mft().ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    // Full: take what is ready, then offer it again.
                    Err(e) if e.code() == MF_E_NOTACCEPTING && tries < 4 => {
                        tries += 1;
                        self.drain(take, emit)?;
                    }
                    Err(e) => return Err(anyhow!(e).context("the decoder wouldn't take a picture")),
                }
            }
            self.drain(take, emit)?;
            self.log_stats();
            Ok(())
        }
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        // SAFETY: balances the MFStartup in `new`.
        unsafe {
            self.parts.close();
            let _ = MFShutdown();
        }
    }
}

/// `FERROUS_GPU_STATS=1`: the counters of the GPU path over one interval.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    pictures: u64,
    on_gpu: u64,
    in_memory: u64,
    direct: u64,
    copies: u64,
    slot_busy: u64,
    failures: u64,
}

impl Counts {
    /// The per-picture shape of the interval since `before`, or `None` when no picture was decoded.
    fn since(self, before: Self, w: u32, h: u32) -> Option<String> {
        let pictures = self.pictures.saturating_sub(before.pictures);
        if pictures == 0 {
            return None;
        }
        let per = |n: u64| n as f64 / pictures as f64;
        let delta = |now: u64, then: u64| now.saturating_sub(then);
        let (direct, copies) = (
            delta(self.direct, before.direct),
            delta(self.copies, before.copies),
        );
        Some(format!(
            "link gpu: vp blits {:.2}/frame, slot copies {:.2}/frame, direct {:.2}/frame, ring {}x{:.2} MB, \
             {pictures} pictures ({} on the gpu / {} in memory), slot busy {}, failures {}",
            per(direct + copies),
            per(copies),
            per(direct),
            crate::gpu_ring::slots(),
            f64::from(w) * f64::from(h) * 4.0 / 1e6,
            self.on_gpu,
            self.in_memory,
            delta(self.slot_busy, before.slot_busy),
            delta(self.failures, before.failures),
        ))
    }
}

struct Stats {
    last: Instant,
    last_counts: Counts,
}

impl Stats {
    fn from_env() -> Option<Self> {
        let on = std::env::var("FERROUS_GPU_STATS").is_ok_and(|v| v == "1");
        on.then(|| Self {
            last: Instant::now(),
            last_counts: Counts::default(),
        })
    }
}

unsafe fn find_decoder(subtype: GUID) -> anyhow::Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    MFTEnumEx(
        MFT_CATEGORY_VIDEO_DECODER,
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
        Some(&input),
        None,
        &mut list,
        &mut count,
    )?;
    let mut found = None;
    if !list.is_null() {
        for i in 0..count as usize {
            if found.is_none() {
                if let Some(a) = (*list.add(i)).as_ref() {
                    found = a.ActivateObject::<IMFTransform>().ok();
                }
            }
            // Release each activation object.
            std::ptr::drop_in_place(list.add(i));
        }
        CoTaskMemFree(Some(list as *const _));
    }
    found.ok_or_else(|| anyhow!("none"))
}

unsafe fn set_nv12_output(mft: &IMFTransform) -> anyhow::Result<()> {
    let mut i = 0;
    while let Ok(t) = mft.GetOutputAvailableType(0, i) {
        if t.GetGUID(&MF_MT_SUBTYPE)
            .is_ok_and(|g| g == MFVideoFormat_NV12)
        {
            mft.SetOutputType(0, &t, 0)
                .context("the decoder refused NV12 output")?;
            return Ok(());
        }
        i += 1;
    }
    bail!("the decoder can't produce NV12")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HANDLE;

    const W: u32 = 64;
    const H: u32 = 48;

    /// A D3D11 device that can run the video processor, or `None` when this machine has no adapter that
    /// can. The tree's GPU tests skip with a printed note rather than fail on a box without one.
    fn test_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            let r = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            );
            match (r, device, ctx) {
                (Ok(()), Some(device), Some(ctx)) => Some((device, ctx)),
                (Err(e), ..) => {
                    eprintln!("no Direct3D 11 device ({e}); skipping");
                    None
                }
                _ => {
                    eprintln!("no Direct3D 11 device; skipping");
                    None
                }
            }
        }
    }

    /// An NV12 texture with a luma ramp and two flat chroma planes, uploaded from the CPU.
    unsafe fn nv12_texture(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
    ) -> Option<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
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
        let mut tex = None;
        if let Err(e) = device.CreateTexture2D(&desc, None, Some(&mut tex)) {
            eprintln!("no NV12 texture here ({e}); skipping");
            return None;
        }
        let tex: ID3D11Texture2D = tex?;
        let (w, h) = (W as usize, H as usize);
        let mut bytes = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                bytes[y * w + x] = ((x * 4 + y * 3) & 0xff) as u8;
            }
        }
        for i in 0..w * h / 4 {
            bytes[w * h + i * 2] = 90;
            bytes[w * h + i * 2 + 1] = 150;
        }
        ctx.UpdateSubresource(&tex, 0, None, bytes.as_ptr() as *const _, W, W * H);
        Some(tex)
    }

    /// The BGRA pixels of a published shared frame, read back through its NT handle.
    unsafe fn pixels(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        frame: &VideoFrame,
    ) -> Vec<u8> {
        let gpu = frame.gpu.as_ref().expect("a shared GPU picture");
        let device1: ID3D11Device1 = device.cast().expect("Direct3D 11.1");
        let tex: ID3D11Texture2D = device1
            .OpenSharedResource1(HANDLE(gpu.handle as *mut _))
            .expect("the shared texture opens on the producing device");
        let desc = D3D11_TEXTURE2D_DESC {
            Width: W,
            Height: H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .unwrap();
        let staging: ID3D11Texture2D = staging.unwrap();
        ctx.CopyResource(&staging, &tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let mut out = vec![0u8; (W * H * 4) as usize];
        for y in 0..H as usize {
            std::ptr::copy_nonoverlapping(
                (mapped.pData as *const u8).add(y * mapped.RowPitch as usize),
                out.as_mut_ptr().add(y * W as usize * 4),
                W as usize * 4,
            );
        }
        ctx.Unmap(&staging, 0);
        out
    }

    /// L10: the same blit, a different destination - so the pixels must not differ at all.
    #[test]
    fn the_slot_path_and_the_copy_path_produce_the_same_pixels() {
        let Some((device, ctx)) = test_device() else {
            return;
        };
        unsafe {
            let Some(tex) = nv12_texture(&device, &ctx) else {
                return;
            };
            // The runner's decoder can report no shared-texture path (0x80004002 on a GPU-less CI
            // box); production then keeps the copy path, so this is an environment skip.
            let Ok(mut direct) = GpuOut::open(&device, &ctx, W, H, Mode::Direct) else {
                eprintln!("no shared-texture decode path on this runner; skipping");
                return;
            };
            let mut copy = GpuOut::open(&device, &ctx, W, H, Mode::Copy).expect("the copy path");
            assert!(direct.direct() && !copy.direct());
            let a = direct
                .publish(&ctx, &tex, 0)
                .expect("the direct path publishes");
            let b = copy
                .publish(&ctx, &tex, 0)
                .expect("the copy path publishes");
            assert!(a.direct && !b.direct, "each path reports which it took");
            let (pa, pb) = (
                pixels(&device, &ctx, &a.frame),
                pixels(&device, &ctx, &b.frame),
            );
            assert_eq!(pa, pb, "the same blit with a different destination");
            assert!(
                pa.as_chunks::<4>().0.iter().any(|p| p != &pa[..4]),
                "the picture is not a flat colour"
            );
        }
    }

    /// L10: a slot a consumer holds is never written again - the strong count is the lock, and the
    /// fifth picture is refused rather than overwriting a held one.
    #[test]
    fn a_slot_a_consumer_holds_is_never_written_again() {
        let Some((device, ctx)) = test_device() else {
            return;
        };
        unsafe {
            let Some(tex) = nv12_texture(&device, &ctx) else {
                return;
            };
            // See the parity test: no shared-texture path is an environment skip.
            let Ok(mut gpu) = GpuOut::open(&device, &ctx, W, H, Mode::Direct) else {
                eprintln!("no shared-texture decode path on this runner; skipping");
                return;
            };
            let held = gpu.publish(&ctx, &tex, 0).expect("the first picture");
            let slot = held.slot.expect("the direct path names its slot");
            // What a producer that reused the slot would do: overwrite it.
            let rtv = gpu.ring.slot_rtv(slot);
            ctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]);
            let scribbled = pixels(&device, &ctx, &held.frame);
            assert!(
                scribbled
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [0, 0, 0, 255]),
                "the scribble is visible in the held picture"
            );
            // The other three slots take a picture each, and every one stays held ...
            let mut held_frames = vec![held];
            for _ in 0..crate::gpu_ring::slots() - 1 {
                let f = gpu.publish(&ctx, &tex, 0).expect("a free slot");
                assert_ne!(f.slot, Some(slot), "the held slot is not handed out");
                held_frames.push(f);
            }
            // ... and the next one is refused instead of overwriting what a consumer holds.
            assert!(matches!(
                gpu.publish(&ctx, &tex, 0),
                Err(PublishError::SlotsBusy)
            ));
            assert!(gpu.ring.acquire().is_none(), "every slot is held");
            assert_eq!(
                pixels(&device, &ctx, &held_frames[0].frame),
                scribbled,
                "the picture a consumer holds did not change"
            );
            drop(held_frames);
        }
    }

    /// L10: the counter the `FERROUS_GPU_STATS=1` line prints moves from copies to direct.
    #[test]
    fn the_stats_line_counts_direct_blits_instead_of_slot_copies() {
        let before = Counts::default();
        let after = Counts {
            pictures: 60,
            on_gpu: 60,
            in_memory: 0,
            direct: 60,
            copies: 0,
            slot_busy: 0,
            failures: 0,
        };
        let line = after.since(before, 1920, 1080).expect("a full interval");
        assert!(
            line.starts_with(
                "link gpu: vp blits 1.00/frame, slot copies 0.00/frame, direct 1.00/frame"
            ),
            "{line}"
        );
        assert!(line.contains("ring 4x8.29 MB"), "{line}");
        // An interval with no picture prints nothing (the line is per picture).
        assert!(after.since(after, 1920, 1080).is_none());
    }

    #[test]
    fn a_keyframe_is_recognised_for_both_codecs() {
        assert!(is_keyframe(VideoCodec::H264, &[0, 0, 0, 1, 0x65, 0x88]));
        assert!(!is_keyframe(VideoCodec::H264, &[0, 0, 0, 1, 0x41, 0x9a]));
        assert!(!is_keyframe(VideoCodec::H264, &[0, 0, 0, 1, 0x67, 0x42]));
        assert!(is_keyframe(VideoCodec::Hevc, &[0, 0, 1, 19 << 1, 0x01]));
        assert!(is_keyframe(VideoCodec::Hevc, &[0, 0, 1, 20 << 1, 0x01]));
        assert!(is_keyframe(VideoCodec::Hevc, &[0, 0, 1, 21 << 1, 0x01]));
        assert!(!is_keyframe(VideoCodec::Hevc, &[0, 0, 1, 1 << 1, 0x01]));
        assert!(!is_keyframe(VideoCodec::H264, &[0; 8]));
    }
}
