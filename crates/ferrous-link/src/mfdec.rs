//! Windows' Media Foundation video decoder, used through Direct3D 11 so the work happens on the GPU's
//! video engine (DXVA: NVDEC on NVIDIA, the equivalents on AMD and Intel).
//!
//! The decoder is asked for NV12 and hands each picture back as a Direct3D texture; the texture is copied
//! to a CPU-readable one and from there into an NV12 buffer. With "Keep Link pictures on the GPU" on, the
//! texture is instead converted to BGRA by the video processor and shared with the compositor, so the
//! picture never visits memory (see `publish_shared`); a picture that finds every shared texture in
//! use is skipped, and any real API failure there falls back to the memory path.

use std::mem::ManuallyDrop;

use anyhow::{anyhow, bail, Context};
use ferrous_core::VideoFrame;
use windows::core::{Interface, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::native::{Decoded, PictureDecoder};
use crate::tsdemux::{AccessUnit, VideoCodec};

pub struct MfDecoder {
    mft: IMFTransform,
    ctx: ID3D11DeviceContext,
    device: ID3D11Device,
    /// Kept alive: the decoder borrows the device through it.
    _manager: IMFDXGIDeviceManager,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    w: u32,
    h: u32,
    pts: i64,
    /// The adapter the decoder's device is on, when it was made on a chosen one (see `crate::set_gpu_frames`).
    luid: Option<i64>,
    /// Converts to colour on the GPU and shares the picture, made when pictures are first kept on the GPU.
    gpu: Option<GpuOut>,
    gpu_failed: bool,
}

/// NV12 to BGRA on the decoder's own device, into textures the compositor opens directly.
struct GpuOut {
    vdev: ID3D11VideoDevice,
    /// The video context the blit is issued on (queried once, not per frame).
    vctx: ID3D11VideoContext,
    venum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    bgra: ID3D11Texture2D,
    out_view: ID3D11VideoProcessorOutputView,
    ring: crate::gpu_ring::Ring,
    /// Input views of the decoder's textures (it reuses a small pool), by texture and array slice.
    views: Vec<((usize, u32), ID3D11VideoProcessorInputView)>,
}

// The decoder is built on the thread that uses it and never moved after.
unsafe impl Send for MfDecoder {}

fn size_attr(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

impl MfDecoder {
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
        unsafe {
            let mut device = None;
            let mut ctx = None;
            // On the compositor's adapter when pictures are to be kept on the GPU, so it can open them.
            let luid = crate::gpu_frames();
            let adapter = luid.and_then(|l| adapter_by_luid(l));
            let luid = adapter.as_ref().and(luid);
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
            let manager: IMFDXGIDeviceManager =
                manager.ok_or_else(|| anyhow!("no device manager"))?;
            manager.ResetDevice(&device, token)?;

            let subtype = match codec {
                VideoCodec::H264 => MFVideoFormat_H264,
                VideoCodec::Hevc => MFVideoFormat_HEVC,
            };
            let mft = find_decoder(subtype)
                .with_context(|| format!("Windows has no {codec:?} decoder"))?;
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
            Ok(Self {
                mft,
                ctx,
                device,
                _manager: manager,
                staging: None,
                w,
                h,
                pts: 0,
                luid,
                gpu: None,
                gpu_failed: false,
            })
        }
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
                    .mft
                    .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
                let sample = ManuallyDrop::take(&mut out.pSample);
                let _events = ManuallyDrop::take(&mut out.pEvents);
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        // The stream's real size became known: pick the output format again.
                        set_nv12_output(&self.mft)?;
                        continue;
                    }
                    Err(e) => return Err(anyhow!(e).context("decoding failed")),
                }
                let Some(sample) = sample else { continue };
                if let Some(v) = self.read(&sample, take)? {
                    emit(v);
                }
            }
        }
    }

    /// Copies a decoded NV12 texture out to memory, cropped to the announced size. `None` means the
    /// picture was skipped (every shared GPU texture is still in use), not that decoding failed.
    fn read(
        &mut self,
        sample: &IMFSample,
        take: &mut dyn FnMut(usize) -> Vec<u8>,
    ) -> anyhow::Result<Option<Decoded>> {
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
            // Kept on the GPU: converted to colour there and shared, never visiting memory.
            if self.luid.is_some() && self.luid == crate::gpu_frames() && !self.gpu_failed {
                match self.publish_shared(&tex, sub) {
                    Ok(Some(f)) => return Ok(Some(Decoded::Gpu(f))),
                    // No free shared texture (the compositor is holding them): skip this picture
                    // rather than turn zero-copy off for the rest of the session.
                    Ok(None) => return Ok(None),
                    Err(e) => {
                        log::warn!("Link picture on the GPU failed ({e:#}); reading pictures into memory instead");
                        self.gpu_failed = true;
                        self.gpu = None;
                    }
                }
            }
            let staging = match &self.staging {
                Some((t, sw, sh)) if (*sw, *sh) == (desc.Width, desc.Height) => t.clone(),
                _ => {
                    let sd = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut t = None;
                    self.device.CreateTexture2D(&sd, None, Some(&mut t))?;
                    let t = t.ok_or_else(|| anyhow!("no staging texture"))?;
                    self.staging = Some((t.clone(), desc.Width, desc.Height));
                    t
                }
            };
            self.ctx
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, sub, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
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
            self.ctx.Unmap(&staging, 0);
            Ok(Some(Decoded::Nv12(v)))
        }
    }

    /// Converts the decoded texture to BGRA with the video processor (BT.709 limited range, like the
    /// compositor's own conversion) and publishes it through the shared ring. `None` means every
    /// shared texture is still held by the consumer: a skipped picture, not a failure.
    unsafe fn publish_shared(
        &mut self,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> anyhow::Result<Option<VideoFrame>> {
        let (w, h) = (self.w, self.h);
        if self.gpu.is_none() {
            self.gpu = Some(GpuOut::new(&self.device, &self.ctx, w, h)?);
        }
        let g = self.gpu.as_mut().expect("made above");
        let key = (tex.as_raw() as usize, sub);
        let view = match g.views.iter().find(|(k, _)| *k == key) {
            Some((_, v)) => v.clone(),
            None => {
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
                let mut v = None;
                g.vdev
                    .CreateVideoProcessorInputView(tex, &g.venum, &desc, Some(&mut v))?;
                let v = v.ok_or_else(|| anyhow!("no input view"))?;
                if g.views.len() >= 64 {
                    g.views.clear();
                }
                g.views.push((key, v.clone()));
                v
            }
        };
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(view)),
            ..Default::default()
        };
        let streams = [stream];
        let r = g.vctx.VideoProcessorBlt(&g.vp, &g.out_view, 0, &streams);
        let [mut stream] = streams;
        ManuallyDrop::drop(&mut stream.pInputSurface);
        r?;
        Ok(g.ring.publish(&self.ctx, &g.bgra)?)
    }
}

impl GpuOut {
    unsafe fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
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
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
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
        let bgra = bgra.ok_or_else(|| anyhow!("no BGRA texture"))?;
        let odesc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut out_view = None;
        vdev.CreateVideoProcessorOutputView(&bgra, &venum, &odesc, Some(&mut out_view))?;
        let ring = crate::gpu_ring::Ring::new(device, ctx, w, h)?;
        Ok(Self {
            vdev,
            vctx: vctx.cast()?,
            venum,
            vp,
            bgra,
            out_view: out_view.ok_or_else(|| anyhow!("no output view"))?,
            ring,
            views: Vec::new(),
        })
    }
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
                match self.mft.ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    // Full: take what is ready, then offer it again.
                    Err(e) if e.code() == MF_E_NOTACCEPTING && tries < 4 => {
                        tries += 1;
                        self.drain(take, emit)?;
                    }
                    Err(e) => return Err(anyhow!(e).context("the decoder wouldn't take a picture")),
                }
            }
            self.drain(take, emit)
        }
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            let _ = MFShutdown();
        }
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
