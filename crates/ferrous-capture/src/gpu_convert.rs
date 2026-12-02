//! NV12 to BGRA on the GPU, into the shared texture ring the compositor opens.
//!
//! Media files and cameras both decode to an NV12 texture on a D3D11 device. This module turns that
//! texture into the compositor's own BGRA conversion (same integer maths, BT.709 limited) and copies
//! the result into a ring of shared textures, so the picture never crosses PCIe and the CPU only
//! issues the GPU work. A sample that isn't a GPU picture (a software decoder or a camera driver that
//! refused the device manager) is reported as [`GpuPublish::NoGpu`], and the caller keeps its CPU path.
//!
//! The conversion shader is kept in step with [`ferrous_core::nv12_to_bgra`]: a test compares the
//! shared texture's bytes with the CPU converter on the same synthetic NV12.

use anyhow::anyhow;
use ferrous_core::VideoFrame;
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D11_SRV_DIMENSION_TEXTURE2D, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::*;

use crate::gpu_ring::Ring;

/// What a GPU publish produced.
pub(crate) enum GpuPublish {
    /// The picture is in a shared ring slot.
    Published(VideoFrame),
    /// Every shared slot is held by the consumer: skip this picture.
    Busy,
    /// No GPU picture (a software sample or a failed conversion): read it into memory instead.
    NoGpu,
}

/// Turns a decoded sample into a shared frame. Split from the players so the refusal path (a decoder
/// that hands over a software picture) can be tested without a file or a camera.
pub(crate) unsafe fn publish_gpu_sample(
    device: Option<&ID3D11Device>,
    ctx: Option<&ID3D11DeviceContext>,
    gpu: &mut Option<GpuOut>,
    size: (u32, u32),
    sample: &IMFSample,
) -> GpuPublish {
    let Ok(buffer) = sample.GetBufferByIndex(0) else {
        return GpuPublish::NoGpu;
    };
    // A software decoder's picture can't be shared: read it into memory.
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
    if dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).is_err() || raw.is_null() {
        return GpuPublish::NoGpu;
    }
    let tex = ID3D11Texture2D::from_raw(raw);
    let Ok(sub) = dxgi.GetSubresourceIndex() else {
        return GpuPublish::NoGpu;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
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
        match GpuOut::new(device, ctx, w, h) {
            Ok(g) => *gpu = Some(g),
            Err(e) => {
                log::warn!("GPU conversion unavailable: {e:#}");
                return GpuPublish::NoGpu;
            }
        }
    }
    let g = gpu.as_mut().expect("made above");
    match g.publish(ctx, &tex, sub) {
        Ok(Some(f)) => GpuPublish::Published(f),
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

/// NV12 to BGRA on the decoder's own device, copied into textures the compositor opens directly.
///
/// The conversion is the compositor's own integer arithmetic (BT.709 limited, Q13), applied with
/// point sampling, so the shared picture is the same bytes `ferrous_core::nv12_to_bgra` makes from
/// the memory path: no matrix, range or chroma-upsampling drift. A copy into a shader-readable NV12
/// texture keeps it independent of what bind flags the decoder's pool happens to have.
pub(crate) struct GpuOut {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    /// The decoder's picture, copied here so it can be sampled (the decoder's own pool needn't
    /// allow shader reads) and cropped to the announced size.
    nv12: ID3D11Texture2D,
    y_view: ID3D11ShaderResourceView,
    uv_view: ID3D11ShaderResourceView,
    bgra: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    ring: Ring,
    pub(crate) size: (u32, u32),
}

// SAFETY: D3D11 objects are free-threaded and only used on the producing thread.
unsafe impl Send for GpuOut {}

/// The compositor's NV12 conversion, verbatim (Q13, BT.709 limited, chroma shared by each 2x2
/// block). Kept as integer maths so the result is byte-for-byte the CPU converter's.
const NV12_SHADER: &str = r#"
Texture2D<float> y_plane : register(t0);
Texture2D<float2> uv_plane : register(t1);
struct VsOut { float4 pos : SV_Position; };
VsOut vs(uint id : SV_VertexID) {
    VsOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
    return o;
}
float4 ps(VsOut i) : SV_Target {
    int2 p = int2(i.pos.xy);
    int yv = int(round(y_plane.Load(int3(p, 0)) * 255.0));
    int2 uv = int2(round(uv_plane.Load(int3(p >> 1, 0)) * 255.0));
    int c = (yv - 16) * 9539;
    int d = uv.x - 128;
    int e = uv.y - 128;
    int r = (c + 14688 * e + 4096) >> 13;
    int g = (c - 1747 * d - 4366 * e + 4096) >> 13;
    int b = (c + 17307 * d + 4096) >> 13;
    return float4(clamp(r, 0, 255) / 255.0, clamp(g, 0, 255) / 255.0,
                  clamp(b, 0, 255) / 255.0, 1);
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> anyhow::Result<ID3DBlob> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source buffer outlives the call; the blobs are returned owned.
    let r = unsafe {
        D3DCompile(
            NV12_SHADER.as_ptr() as *const std::ffi::c_void,
            NV12_SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b: ID3DBlob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer() as *const u8,
                    b.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_default();
        return Err(anyhow!("NV12 shader didn't compile: {e} {msg}"));
    }
    code.ok_or_else(|| anyhow!("NV12 shader: no code"))
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this memory for its lifetime.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

impl GpuOut {
    pub(crate) unsafe fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
    ) -> anyhow::Result<Self> {
        let vsb = compile(s!("vs"), s!("vs_5_0"))?;
        let psb = compile(s!("ps"), s!("ps_5_0"))?;
        let (mut vs, mut ps) = (None, None);
        let (mut nv12, mut bgra) = (None, None);
        let (mut y_view, mut uv_view, mut rtv) = (None, None, None);
        // SAFETY: objects are created from the compiled bytecode and valid descriptions.
        {
            device.CreateVertexShader(blob_bytes(&vsb), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&psb), None, Some(&mut ps))?;
            let nv_desc = D3D11_TEXTURE2D_DESC {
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
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            device.CreateTexture2D(&nv_desc, None, Some(&mut nv12))?;
            let nv12 = nv12.as_ref().ok_or_else(|| anyhow!("no NV12 texture"))?;
            // NV12's planes are read as R8 (luma) and R8G8 (chroma) views.
            let y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let uv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8_UNORM,
                ..y_desc
            };
            device.CreateShaderResourceView(nv12, Some(&y_desc), Some(&mut y_view))?;
            device.CreateShaderResourceView(nv12, Some(&uv_desc), Some(&mut uv_view))?;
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
            device.CreateTexture2D(&desc, None, Some(&mut bgra))?;
            let bgra = bgra.as_ref().ok_or_else(|| anyhow!("no BGRA texture"))?;
            device.CreateRenderTargetView(bgra, None, Some(&mut rtv))?;
        }
        Ok(Self {
            vs: vs.ok_or_else(|| anyhow!("no vertex shader"))?,
            ps: ps.ok_or_else(|| anyhow!("no pixel shader"))?,
            nv12: nv12.ok_or_else(|| anyhow!("no NV12 texture"))?,
            y_view: y_view.ok_or_else(|| anyhow!("no luma view"))?,
            uv_view: uv_view.ok_or_else(|| anyhow!("no chroma view"))?,
            bgra: bgra.ok_or_else(|| anyhow!("no BGRA texture"))?,
            rtv: rtv.ok_or_else(|| anyhow!("no render target"))?,
            ring: Ring::new(device, ctx, w, h)?,
            size: (w, h),
        })
    }

    /// Converts `tex`'s array slice `sub` to BGRA and publishes it through the shared ring.
    /// `None` means every shared slot is still held: a skipped picture, not a failure.
    pub(crate) unsafe fn publish(
        &mut self,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        sub: u32,
    ) -> anyhow::Result<Option<VideoFrame>> {
        let (w, h) = self.size;
        // Crop the decoder's padded picture into our own NV12 texture (one GPU copy).
        let src = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: w,
            bottom: h,
            back: 1,
        };
        ctx.CopySubresourceRegion(&self.nv12, 0, 0, 0, 0, tex, sub, Some(&src));
        // The compositor's conversion pass: one full-screen triangle.
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetInputLayout(None);
        ctx.VSSetShader(&self.vs, None);
        ctx.PSSetShader(&self.ps, None);
        ctx.PSSetShaderResources(
            0,
            Some(&[Some(self.y_view.clone()), Some(self.uv_view.clone())]),
        );
        ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]));
        ctx.Draw(3, 0);
        ctx.PSSetShaderResources(0, Some(&[None, None]));
        ctx.OMSetRenderTargets(None, None);
        Ok(self.ring.publish(ctx, &self.bgra)?)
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
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;

    /// The shared GPU conversion must produce exactly the CPU converter's bytes. The shader is the
    /// compositor's own integer maths, so this is a byte-for-byte gate, not a tolerance.
    #[test]
    fn synthetic_nv12_matches_the_cpu_converter_exactly_through_the_shared_ring() {
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the GPU parity test");
            return;
        };
        let (w, h) = (128u32, 64u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let mut conv = unsafe { GpuOut::new(&device, &ctx, w, h) }.expect("video processor");
        let frame = unsafe { conv.publish(&ctx, &tex, 0) }
            .expect("publish")
            .expect("a free ring slot");
        assert_eq!((frame.width, frame.height), (w, h));
        let shared_tex = open_shared(&device, &frame).expect("open the shared texture");
        let gpu = read_bgra(&device, &ctx, &shared_tex, w, h);
        let mut cpu = vec![0u8; (w * h * 4) as usize];
        ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);

        let mut worst = 0i32;
        for (g, c) in gpu
            .as_chunks::<4>()
            .0
            .iter()
            .zip(cpu.as_chunks::<4>().0.iter())
        {
            assert_eq!(g[3], 255, "the shared picture's alpha must be opaque");
            for i in 0..3 {
                worst = worst.max((g[i] as i32 - c[i] as i32).abs());
            }
        }
        assert_eq!(
            worst, 0,
            "the shared GPU picture must be byte-for-byte the CPU converter's"
        );
    }

    /// The camera path's exact sample shape: an `IMFSample` carrying a DXGI surface buffer. The
    /// shared picture must be the CPU conversion of that sample's NV12, byte for byte.
    #[test]
    fn a_dxgi_sample_publishes_the_camera_paths_shared_picture() {
        let _mf = crate::mfcam::MfSession::start().expect("Media Foundation");
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the DXGI sample test");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        // SAFETY: the texture outlives the buffer and sample, and the sample gets the buffer below.
        let (sample, _buffer) = unsafe {
            let buffer =
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false).expect("surface");
            let sample = MFCreateSample().expect("sample");
            sample.AddBuffer(&buffer).expect("add buffer");
            (sample, buffer)
        };
        let mut gpu = None;
        let frame = match unsafe {
            publish_gpu_sample(Some(&device), Some(&ctx), &mut gpu, (w, h), &sample)
        } {
            GpuPublish::Published(f) => f,
            GpuPublish::Busy => panic!("the ring started full"),
            GpuPublish::NoGpu => panic!("a DXGI sample must take the GPU path"),
        };
        let shared_tex = open_shared(&device, &frame).expect("open the shared texture");
        let gpu = read_bgra(&device, &ctx, &shared_tex, w, h);
        let mut cpu = vec![0u8; (w * h * 4) as usize];
        ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);
        let mut worst = 0i32;
        for (g, c) in gpu
            .as_chunks::<4>()
            .0
            .iter()
            .zip(cpu.as_chunks::<4>().0.iter())
        {
            for i in 0..3 {
                worst = worst.max((g[i] as i32 - c[i] as i32).abs());
            }
        }
        assert_eq!(
            worst, 0,
            "the camera sample's shared picture must match the CPU path"
        );
    }

    /// The ring stops handing out slots the consumer still holds, and reuses them once the frames are
    /// dropped: a busy ring must be bounded and must not fail the source.
    #[test]
    fn shared_ring_is_bounded_and_reuses_its_slots() {
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the ring test");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        let mut conv = unsafe { GpuOut::new(&device, &ctx, w, h) }.expect("video processor");
        let mut held = Vec::new();
        loop {
            match unsafe { conv.publish(&ctx, &tex, 0) }.expect("publish") {
                Some(f) => held.push(f),
                None => break,
            }
            assert!(
                held.len() <= 8,
                "the ring handed out more slots than it owns"
            );
        }
        assert!(
            (2..=8).contains(&held.len()),
            "expected a few slots, got {}",
            held.len()
        );
        // Pictures dropped by the consumer free their slots again.
        held.clear();
        assert!(
            unsafe { conv.publish(&ctx, &tex, 0) }
                .expect("publish")
                .is_some(),
            "a slot wasn't freed when its frames were dropped"
        );
    }
}
