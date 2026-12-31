//! NV12 to BGRA on the GPU, into the shared texture ring the compositor opens.
//!
//! Media files and cameras both hand over an NV12 picture on a D3D11 device (an `IMFDXGIBuffer`). A
//! decoder surface cannot be shared with the compositor as-is: it carries no NT handle and the
//! compositor opens shared frames as `Bgra8Unorm`. This module converts that picture **once on the
//! GPU** with the D3D11 video processor into the next free slot of a shared BGRA ring (the same ring
//! contract [`crate::gpu_ring`] uses for display capture) and publishes it as
//! [`VideoFrame::from_gpu`] with the ring's shared fence: nothing crosses PCIe and the CPU only
//! issues the GPU work.
//!
//! A sample that isn't a GPU picture (a software decoder, or a camera driver that refused the
//! device manager) is reported as [`GpuPublish::NoGpu`], and the caller keeps its CPU path. The
//! conversion is BT.709 limited-range NV12 to full-range BGRA, the same conversion
//! `ferrous_core::nv12_to_bgra` makes from the memory path; a test compares the shared picture with
//! the CPU converter (at most 10 LSB worst channel, 2 mean: the video processor's own rounding).

use std::collections::VecDeque;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::gpu_ring::Ring;

/// Published pictures the decoder may not reuse yet: the decoder's sample, the video-processor input
/// view made from it, and the event query that says the GPU has finished reading it. Three is enough
/// to keep the decoder one or two frames ahead of the compositor without growing an unbounded pool.
const MAX_HELD: usize = 3;

/// What a GPU publish produced.
pub(crate) enum GpuPublish {
    /// The picture is in a shared ring slot. The held surface must be queued until the GPU is done
    /// with it ([`HeldQueue::push`]).
    Published(VideoFrame, Held),
    /// Every shared slot is held by the consumer: skip this picture.
    Busy,
    /// No GPU picture (a software sample or a failed conversion): read it into memory instead.
    NoGpu,
}

/// Converts a decoded sample into a shared frame. Split from the players so both the media and the
/// camera path use one conversion, and so the refusal path (a decoder or driver that hands over a
/// software picture) can be tested without a file or a camera.
///
/// `fps` is the canvas rate the picture is published at (it only describes the stream to the video
/// processor); `0` means unknown and becomes 30.
pub(crate) unsafe fn publish_gpu_sample(
    device: Option<&ID3D11Device>,
    ctx: Option<&ID3D11DeviceContext>,
    gpu: &mut Option<GpuOut>,
    size: (u32, u32),
    fps: u32,
    sample: &IMFSample,
) -> GpuPublish {
    let Ok(buffer) = sample.GetBufferByIndex(0) else {
        return GpuPublish::NoGpu;
    };
    // A software decoder's (or a device-manager-refusing camera's) picture can't be shared: read it
    // into memory.
    let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() else {
        return GpuPublish::NoGpu;
    };
    let (Some(device), Some(ctx)) = (device, ctx) else {
        return GpuPublish::NoGpu;
    };
    let (w, h) = size;
    if w == 0 || h == 0 {
        return GpuPublish::NoGpu;
    }
    let mut raw = std::ptr::null_mut();
    // SAFETY: the buffer owns the resource; the reference is released with `tex`.
    if dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).is_err() || raw.is_null() {
        return GpuPublish::NoGpu;
    }
    // SAFETY: `GetResource` returned an owned reference to an `ID3D11Texture2D`.
    let tex = ID3D11Texture2D::from_raw(raw);
    let Ok(sub) = dxgi.GetSubresourceIndex() else {
        return GpuPublish::NoGpu;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `tex` is live for this call.
    tex.GetDesc(&mut desc);
    if desc.Format != DXGI_FORMAT_NV12
        || (desc.Width as usize) < w as usize
        || (desc.Height as usize) < h as usize
    {
        return GpuPublish::NoGpu;
    }
    // A new size (a type change mid-file, or a camera resolution change) needs its own conversion
    // and ring.
    if gpu.as_ref().is_none_or(|g| g.size != (w, h)) {
        match GpuOut::new(device, ctx, w, h, fps) {
            Ok(g) => *gpu = Some(g),
            Err(e) => {
                log::warn!("GPU conversion unavailable: {e:#}");
                return GpuPublish::NoGpu;
            }
        }
    }
    let g = gpu.as_mut().expect("made above");
    match g.publish(device, ctx, sample, &tex, sub) {
        Ok(Some((frame, held))) => GpuPublish::Published(frame, held),
        // Every shared slot is held: a skipped picture, not a failure.
        Ok(None) => GpuPublish::Busy,
        Err(e) => {
            log::warn!("GPU conversion failed: {e:#}");
            *gpu = None;
            GpuPublish::NoGpu
        }
    }
}

/// Whether the source's own type is BT.709 limited SDR. A type that doesn't say (many files and
/// almost every camera) keeps the GPU path: the memory path already treats everything the same way,
/// so the two match.
pub(crate) fn sdr_709_ok(t: &IMFMediaType) -> bool {
    // SAFETY: plain attribute reads on a live media type.
    unsafe {
        let known_709 = |v: u32, ok: i32, unknown: i32| v == ok as u32 || v == unknown as u32;
        t.GetUINT32(&MF_MT_TRANSFER_FUNCTION)
            .ok()
            .is_none_or(|v| known_709(v, MFVideoTransFunc_709.0, MFVideoTransFunc_Unknown.0))
            && t.GetUINT32(&MF_MT_VIDEO_PRIMARIES)
                .ok()
                .is_none_or(|v| known_709(v, MFVideoPrimaries_BT709.0, MFVideoPrimaries_Unknown.0))
    }
}

/// One picture the source may not reuse yet: its sample (which owns the surface), the video
/// processor input view made from that surface, and an event query that completes once the GPU has
/// finished reading it. The sample is released only after the query completes, so the decoder cannot
/// write a new frame into a surface that is still being converted.
pub(crate) struct Held {
    _sample: IMFSample,
    _input: ID3D11VideoProcessorInputView,
    query: ID3D11Query,
}

/// The samples the GPU may still be reading, oldest first. Textures belong to the ring (released by
/// the frame's guard); this only owns the source surfaces the conversion input views point at.
#[derive(Default)]
pub(crate) struct HeldQueue {
    held: VecDeque<Held>,
}

impl HeldQueue {
    /// How many source surfaces are still held (the stats line, and the bound).
    pub(crate) fn len(&self) -> usize {
        self.held.len()
    }

    /// Drops held samples whose GPU read has finished (a non-blocking query). Called without a
    /// context when the device is gone: nothing can be reading them any more.
    pub(crate) fn reap(&mut self, ctx: Option<&ID3D11DeviceContext>) {
        let Some(ctx) = ctx else {
            self.held.clear();
            return;
        };
        while let Some(held) = self.held.front() {
            let mut done = BOOL(0);
            // SAFETY: the query belongs to this context; `done` is a correctly sized out-parameter.
            let got = unsafe {
                ctx.GetData(
                    &held.query,
                    Some(&mut done as *mut BOOL as *mut _),
                    std::mem::size_of::<BOOL>() as u32,
                    0,
                )
            };
            if got.is_ok() && done.as_bool() {
                self.held.pop_front();
            } else {
                break;
            }
        }
    }

    /// Queues `held`, first waiting (briefly) for the oldest one so the source can't run more than
    /// [`MAX_HELD`] pictures ahead of the compositor. A GPU that never finishes is a broken device:
    /// the caller fails the GPU path over to its CPU copy.
    pub(crate) fn push(&mut self, ctx: &ID3D11DeviceContext, held: Held) -> anyhow::Result<()> {
        if self.held.len() >= MAX_HELD {
            if let Err(e) = self.wait_for_room(ctx) {
                // Keep the sample held even though the caller is failing the GPU path: the
                // blit may still be reading it, and dropping it here would let the decoder
                // reuse the surface mid-conversion. It is reaped once the query completes.
                self.held.push_back(held);
                return Err(e);
            }
        }
        self.held.push_back(held);
        Ok(())
    }

    fn wait_for_room(&mut self, ctx: &ID3D11DeviceContext) -> anyhow::Result<()> {
        let deadline = Instant::now() + Duration::from_millis(50);
        loop {
            self.reap(Some(ctx));
            if self.held.len() < MAX_HELD {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("the GPU has not finished reading a decoded picture");
            }
            // SAFETY: plain flush on this device's immediate context.
            unsafe { ctx.Flush() };
            thread::sleep(Duration::from_micros(200));
        }
    }
}

/// NV12 to BGRA on the source's own device, copied into textures the compositor opens directly.
///
/// The conversion is BT.709 limited-range NV12 in, full-range opaque BGRA out: the same conversion
/// the CPU path makes (`VideoFrame::to_bgra`) and the compositor's NV12 shader approximates. The
/// picture goes straight from the decoder surface through the video processor into the ring slot; the
/// decoder sample is held until the GPU says it is done with it.
pub(crate) struct GpuOut {
    ring: Ring,
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    pub(crate) size: (u32, u32),
    /// The output view for each ring slot, made once and reused (a ring rebuild makes a new `GpuOut`).
    out_views: Vec<Option<ID3D11VideoProcessorOutputView>>,
}

impl GpuOut {
    pub(crate) fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        fps: u32,
    ) -> anyhow::Result<Self> {
        let video: ID3D11VideoDevice = device
            .cast()
            .context("the D3D11 device has no video processing")?;
        let vctx: ID3D11VideoContext = ctx
            .cast()
            .context("the D3D11 context has no video processing")?;
        let rate = DXGI_RATIONAL {
            // The content rate only describes the stream; 0 (unknown canvas) becomes 30 rather than
            // claiming a 1 fps video.
            Numerator: if fps == 0 { 30 } else { fps },
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: rate,
            OutputWidth: w,
            OutputHeight: h,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: every object is on this device, and the descriptions are locals that outlive the calls.
        unsafe {
            let enumerator = video
                .CreateVideoProcessorEnumerator(&desc)
                .context("the GPU has no video processor for NV12")?;
            let input = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12)?;
            let output = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)?;
            if input & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32 == 0
                || output & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32 == 0
            {
                bail!("the GPU video processor can't convert NV12 to BGRA");
            }
            let processor = video
                .CreateVideoProcessor(&enumerator, 0)
                .context("no GPU video processor")?;
            // BT.709 limited-range NV12 in, full-range opaque BGRA out: the same conversion the CPU
            // path makes (`VideoFrame::to_bgra`), and the pair ferrous-link's decoder asks for by name
            // (`YCBCR_STUDIO_G22_LEFT_P709` -> `RGB_FULL_G22_NONE_P709`). In the legacy bitfield, bit 2
            // is the BT.709 matrix and bit 1 is limited RGB: leaving bit 1 set compressed every channel
            // (measured against the CPU converter on synthetic NV12: 23 LSB worst, 6.6 mean, against
            // 9 LSB worst, 1.65 mean here).
            let stream_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x04 };
            let output_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x00 };
            vctx.VideoProcessorSetStreamColorSpace(&processor, 0, &stream_cs);
            vctx.VideoProcessorSetOutputColorSpace(&processor, &output_cs);
            vctx.VideoProcessorSetOutputAlphaFillMode(
                &processor,
                D3D11_VIDEO_PROCESSOR_ALPHA_FILL_MODE_OPAQUE,
                0,
            );
            vctx.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            let rect = RECT {
                left: 0,
                top: 0,
                right: w as i32,
                bottom: h as i32,
            };
            vctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&rect));
            let ring = Ring::new(device, ctx, w, h).context("no shared GPU ring")?;
            Ok(Self {
                ring,
                video,
                vctx,
                enumerator,
                processor,
                size: (w, h),
                out_views: Vec::new(),
            })
        }
    }

    /// The output view for ring slot `i`, made on first use. The ring only hands out a slot when its
    /// previous frame is released, so a cached view never aliases a picture a consumer still holds.
    fn output_view(&mut self, i: usize) -> anyhow::Result<ID3D11VideoProcessorOutputView> {
        while self.out_views.len() <= i {
            self.out_views.push(None);
        }
        if let Some(view) = &self.out_views[i] {
            return Ok(view.clone());
        }
        let texture = self.ring.slot_texture(i);
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        // SAFETY: the slot is a BGRA8 render target on this device, in a format checked above.
        unsafe {
            self.video.CreateVideoProcessorOutputView(
                &texture,
                &self.enumerator,
                &desc,
                Some(&mut view),
            )?;
        }
        let view = view.ok_or_else(|| anyhow!("no video processor output view"))?;
        self.out_views[i] = Some(view.clone());
        Ok(view)
    }

    /// Converts `texture`'s `subresource` NV12 surface into the next free shared slot and publishes it.
    /// `None` when every slot is still held by a consumer: the frame is dropped without any GPU work.
    pub(crate) fn publish(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        sample: &IMFSample,
        texture: &ID3D11Texture2D,
        subresource: u32,
    ) -> anyhow::Result<Option<(VideoFrame, Held)>> {
        let Some(slot) = self.ring.acquire() else {
            return Ok(None);
        };
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: subresource,
                },
            },
        };
        let mut input = None;
        // SAFETY: `texture` is the source surface for this sample on this device; the format was
        // checked to be NV12 before this call.
        unsafe {
            self.video.CreateVideoProcessorInputView(
                texture,
                &self.enumerator,
                &desc,
                Some(&mut input),
            )?;
        }
        let input = input.ok_or_else(|| anyhow!("no video processor input view"))?;
        let output = self.output_view(slot)?;
        let mut query = None;
        // SAFETY: a plain event query for this device; `query` receives it.
        unsafe {
            device.CreateQuery(
                &D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                },
                Some(&mut query),
            )?;
        }
        let query = query.ok_or_else(|| anyhow!("no GPU query"))?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: BOOL(1),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(input)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        // SAFETY: one enabled stream, one output view on the same device. The blit and the event query
        // are both submitted on this context; `publish_current` then signals the shared fence and
        // flushes, which orders all three for the consumer's GPU.
        let blt = unsafe {
            self.vctx
                .VideoProcessorBlt(&self.processor, &output, 0, std::slice::from_ref(&stream))
        };
        let input = unsafe { std::mem::ManuallyDrop::take(&mut stream.pInputSurface) };
        // SAFETY: a query on this context; it completes once the blit (if any) is done.
        unsafe { ctx.End(&query) };
        blt?;
        let input = input.ok_or_else(|| anyhow!("the video processor input view went missing"))?;
        let frame = self.ring.publish_current(slot, ctx)?;
        Ok(Some((
            frame,
            Held {
                _sample: sample.clone(),
                _input: input,
                query,
            },
        )))
    }
}

/// Test-only D3D11/media helpers shared by the media, camera and converter tests.
#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        D3D11_SDK_VERSION,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    pub(crate) fn device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        let (mut d, mut c) = (None, None);
        // SAFETY: plain device creation; failure (no GPU video engine) skips the test.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d),
                None,
                Some(&mut c),
            )
            .ok()?;
        }
        Some((d?, c?))
    }

    pub(crate) fn nv12_texture(
        device: &ID3D11Device,
        w: u32,
        h: u32,
        nv12: &[u8],
    ) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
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
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: nv12.as_ptr() as *const c_void,
            SysMemPitch: w,
            SysMemSlicePitch: w * h * 3 / 2,
        };
        let mut tex = None;
        // SAFETY: the description and initial data are valid for the call.
        unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }
            .expect("create NV12 texture");
        tex.expect("no NV12 texture")
    }

    /// Reads a BGRA texture back row by row (row padding dropped).
    pub(crate) fn read_bgra(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Vec<u8> {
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
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        let mut out = vec![0u8; (w * h * 4) as usize];
        // SAFETY: one copy then one map, each row read within the mapped pitch.
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .expect("staging texture");
            let staging = staging.expect("no staging texture");
            ctx.CopyResource(&staging, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))
                .expect("map staging");
            let pitch = m.RowPitch as usize;
            let row = w as usize * 4;
            let base = m.pData as *const u8;
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    base.add(y * pitch),
                    out[y * row..].as_mut_ptr(),
                    row,
                );
            }
            ctx.Unmap(&staging, 0);
        }
        out
    }

    pub(crate) fn open_shared(
        device: &ID3D11Device,
        frame: &VideoFrame,
    ) -> Option<ID3D11Texture2D> {
        let shared = frame.gpu.as_ref()?;
        let d1: ID3D11Device1 = device.cast().ok()?;
        // SAFETY: the handle came from `CreateSharedHandle` on a texture of this size and format and
        // stays open while the frame's guard is held.
        unsafe { d1.OpenSharedResource1(HANDLE(shared.handle as *mut _)).ok() }
    }

    /// Smooth BT.709-limited NV12, the shape a decoded frame has: luma over the whole limited range,
    /// chroma varying gently (sharp chroma would compare the converters' upsampling, not their maths).
    pub(crate) fn synthetic_nv12(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 3 / 2];
        for y in 0..h {
            for x in 0..w {
                let code = 16 + (x * 219 / (w - 1) + y * 24 / (h - 1)) as i32;
                v[y * w + x] = code.clamp(0, 255) as u8;
            }
        }
        for y in 0..h / 2 {
            for x in 0..w / 2 {
                let o = w * h + y * w + x * 2;
                v[o] = (40 + x * 160 / (w / 2 - 1)) as u8;
                v[o + 1] = (40 + y * 160 / (h / 2 - 1)) as u8;
            }
        }
        v
    }

    /// An `IMFSample` carrying a DXGI surface buffer over `tex`: the exact sample shape a camera
    /// read through the device manager (or a hardware decoder) hands over.
    pub(crate) fn dxgi_sample(
        tex: &ID3D11Texture2D,
        subresource: u32,
    ) -> (IMFSample, IMFMediaBuffer) {
        // SAFETY: `tex` outlives the buffer and sample in the caller; both returned objects are owned.
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, subresource, false)
                .expect("DXGI surface buffer");
            let sample = MFCreateSample().expect("sample");
            sample.AddBuffer(&buffer).expect("add buffer");
            (sample, buffer)
        }
    }

    /// Waits until the GPU has finished converting a published sample (the event query the publisher
    /// recorded after the blit). A consumer on another device waits on the frame's shared fence; a
    /// test reading the slot through its shared handle on this device has to ask for the conversion's
    /// completion first, because the video engine's write and the copy are different work.
    pub(crate) fn wait_for_gpu(ctx: &ID3D11DeviceContext, held: &Held) {
        unsafe {
            for _ in 0..2000 {
                let mut done = BOOL(0);
                let got = ctx.GetData(
                    &held.query,
                    Some(&mut done as *mut BOOL as *mut _),
                    std::mem::size_of::<BOOL>() as u32,
                    0,
                );
                if got.is_ok() && done.as_bool() {
                    return;
                }
                ctx.Flush();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        panic!("the GPU never finished the conversion");
    }

    /// Waits on the frame's shared fence the way a consumer does before opening the slot: a test
    /// reading the shared handle must not race the producer's GPU work.
    pub(crate) fn wait_for_frame(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        frame: &VideoFrame,
    ) {
        let Some(shared) = frame.gpu.as_ref() else {
            return;
        };
        let Some(fence_handle) = shared.fence.as_ref() else {
            return;
        };
        // SAFETY: the handle came from `CreateSharedHandle` on a fence of this device, and the wait
        // is staged on this device's immediate context.
        unsafe {
            let d5: ID3D11Device5 = device.cast().expect("ID3D11Device5");
            let mut fence = None;
            d5.OpenSharedFence::<ID3D11Fence>(HANDLE(fence_handle.handle as *mut _), &mut fence)
                .expect("open the shared fence");
            let fence = fence.expect("the shared fence");
            let c4: ID3D11DeviceContext4 = ctx.cast().expect("ID3D11DeviceContext4");
            c4.Wait(&fence, fence_handle.value)
                .expect("wait for the fence");
            ctx.Flush();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    /// The shared GPU conversion must be the CPU converter's picture, within the video processor's
    /// rounding (this branch converts with the D3D11 video processor, not main's exact shader). Fed a
    /// DXGI sample: exactly what the camera and media paths publish.
    #[test]
    fn a_dxgi_sample_publishes_the_cpu_converters_picture() {
        let _gpu = crate::gpu_test_lock::serial();
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the GPU parity test");
            return;
        };
        let (w, h) = (128u32, 64u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let (sample, _buffer) = dxgi_sample(&tex, 0);
        let mut conv = None;
        let frame = match unsafe {
            publish_gpu_sample(Some(&device), Some(&ctx), &mut conv, (w, h), 60, &sample)
        } {
            GpuPublish::Published(f, held) => {
                wait_for_gpu(&ctx, &held);
                wait_for_frame(&device, &ctx, &f);
                f
            }
            GpuPublish::Busy => panic!("the ring started full"),
            // The device exists but its shared-texture/video path does not (a GPU-less CI runner
            // reports 0x80004002 here). Production falls back to the CPU path; there is no GPU
            // picture to compare, so this is an environment skip, not a failure.
            GpuPublish::NoGpu => {
                eprintln!("no usable GPU publish path on this runner: skipping the parity test");
                return;
            }
        };
        assert_eq!((frame.width, frame.height), (w, h));
        assert!(frame.is_gpu_only(), "the picture must live on the GPU");
        let shared_tex = open_shared(&device, &frame).expect("open the shared texture");
        let gpu = read_bgra(&device, &ctx, &shared_tex, w, h);
        let mut cpu = vec![0u8; (w * h * 4) as usize];
        ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);
        let mut worst = 0i32;
        let mut sum = 0u64;
        for (g, c) in gpu
            .as_chunks::<4>()
            .0
            .iter()
            .zip(cpu.as_chunks::<4>().0.iter())
        {
            assert_eq!(g[3], 255, "the shared picture's alpha must be opaque");
            for i in 0..3 {
                let d = (g[i] as i32 - c[i] as i32).abs();
                worst = worst.max(d);
                sum += d as u64;
            }
        }
        let mean = sum as f64 / (w * h * 3) as f64;
        assert!(
            worst <= 10 && mean <= 2.0,
            "the video processor's colour is {worst} LSB from the CPU path (mean {mean:.2}); \
             max 10 and mean 2 are allowed"
        );
    }

    /// The ring stops handing out slots the consumer still holds, and reuses them once the frames are
    /// dropped: a busy ring must be bounded and must not fail the source.
    #[test]
    fn shared_ring_is_bounded_and_reuses_its_slots() {
        let _gpu = crate::gpu_test_lock::serial();
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the ring test");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let (sample, _buffer) = dxgi_sample(&tex, 0);
        let mut conv = None;
        let mut held = Vec::new();
        let mut frames = Vec::new();
        loop {
            match unsafe {
                publish_gpu_sample(Some(&device), Some(&ctx), &mut conv, (w, h), 60, &sample)
            } {
                GpuPublish::Published(f, h) => {
                    frames.push(f);
                    held.push(h);
                }
                GpuPublish::Busy => break,
                // No GPU publish path on this runner (see the parity test): skip, do not fail.
                GpuPublish::NoGpu => {
                    eprintln!("no usable GPU publish path on this runner: skipping the ring test");
                    return;
                }
            }
            assert!(
                frames.len() <= 8,
                "the ring handed out more slots than it owns"
            );
        }
        assert!(
            (2..=8).contains(&frames.len()),
            "expected a few slots, got {}",
            frames.len()
        );
        // Pictures dropped by the consumer free their slots again.
        frames.clear();
        held.clear();
        match unsafe {
            publish_gpu_sample(Some(&device), Some(&ctx), &mut conv, (w, h), 60, &sample)
        } {
            GpuPublish::Published(..) => {}
            _ => panic!("a slot wasn't freed when its frames were dropped"),
        }
    }
}
