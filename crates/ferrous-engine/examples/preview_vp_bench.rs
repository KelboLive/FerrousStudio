//! The preview downsample, measured on the **video engine** instead of the 3D engine.
//!
//! `docs/archive/PREVIEW-GPU-COST.md` asks whether the preview pass (a 3D full-screen area-average
//! downsample) can be a `VideoProcessorBlt` instead, and what that costs the picture. This is the
//! measurement bench: a standalone D3D11 video processor scales a 1920x1080 BGRA test card to
//! 480x270 (and 640/960/1280/1920 wide for the size curve).
//!
//! It is deliberately **not** wired into the engine: no behaviour changes. The shader's own time is
//! measured by `render_bench preview-base` (`GPU per pass: preview pass ...`), and the quality gate
//! here is the same kernel the shader implements: for an integer reduction the shader's taps land on
//! texel centres, so its output is an exact box average (4x4 at 1920→480, 2x2 at 1920→960). The VP
//! output is compared to that reference computed on the CPU from a read-back of the same source.
//!
//! Run: `cargo run --release -p ferrous-engine --example preview_vp_bench`

#![cfg(windows)]
#![allow(clippy::field_reassign_with_default)]

use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SRC_W: u32 = 1920;
const SRC_H: u32 = 1080;

/// A deliberately hard test card: a smooth gradient (banding) plus 1-px checker and a frequency
/// sweep (aliasing). A real game frame has text edges like this; a softer card would hide the
/// scaler's kernel behind averages.
fn test_card(w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let grad = 40.0 + 150.0 * fx + 40.0 * fy;
            let checker = if (x + y) & 1 == 0 { 28.0 } else { -28.0 };
            let period = 2.0 + 30.0 * (1.0 - fx);
            let sweep = 55.0 * ((x as f32 / period) * std::f32::consts::TAU).sin();
            let bar = if ((x / 16) + (y / 16)) & 1 == 0 {
                12.0
            } else {
                -12.0
            };
            let v = (grad + checker + sweep + bar).clamp(0.0, 255.0) as u8;
            let i = ((y * w + x) * 4) as usize;
            px[i] = v;
            px[i + 1] = v;
            px[i + 2] = v;
            px[i + 3] = 255;
        }
    }
    px
}

struct Device {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    vctx: ID3D11VideoContext1,
}

fn create_device() -> Result<Device> {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            None::<&windows::Win32::Graphics::Dxgi::IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device = device.ok_or_else(|| anyhow!("no D3D11 device"))?;
    let context = context.ok_or_else(|| anyhow!("no D3D11 context"))?;
    let video: ID3D11VideoDevice = device.cast()?;
    let vctx: ID3D11VideoContext1 = context.cast()?;
    let name = device
        .cast::<windows::Win32::Graphics::Dxgi::IDXGIDevice>()
        .ok()
        .and_then(|d| unsafe { d.GetAdapter() }.ok())
        .and_then(|a| unsafe { a.GetDesc() }.ok())
        .map(|d| String::from_utf16_lossy(&d.Description))
        .unwrap_or_else(|| "unknown".into());
    println!("preview-vp: {}", name.trim_end_matches('\0'));
    Ok(Device {
        device,
        context,
        video,
        vctx,
    })
}

fn bgra_texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    bind: u32,
    initial: Option<&[u8]>,
) -> Result<ID3D11Texture2D> {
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
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = initial.map(|px| D3D11_SUBRESOURCE_DATA {
        pSysMem: px.as_ptr() as *const _,
        SysMemPitch: w * 4,
        SysMemSlicePitch: 0,
    });
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe {
        device.CreateTexture2D(
            &desc,
            data.as_ref().map(|d| d as *const D3D11_SUBRESOURCE_DATA),
            Some(&mut tex),
        )?;
    }
    tex.ok_or_else(|| anyhow!("no BGRA texture"))
}

fn staging(device: &ID3D11Device, w: u32, h: u32) -> Result<ID3D11Texture2D> {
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
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
    tex.ok_or_else(|| anyhow!("no staging texture"))
}

fn read_back(device: &Device, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<(Vec<u8>, u32)> {
    let copy = staging(&device.device, w, h)?;
    unsafe {
        device.context.CopyResource(&copy, src);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        device
            .context
            .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let pitch = mapped.RowPitch;
        let mut out = vec![0u8; (pitch * h) as usize];
        std::ptr::copy_nonoverlapping(mapped.pData as *const u8, out.as_mut_ptr(), out.len());
        device.context.Unmap(&copy, 0);
        Ok((out, pitch))
    }
}

/// The shader's kernel: an integer box average (`factor` = the integer reduction).
fn box_reference(src: &[u8], pitch: u32, w: u32, h: u32, out_w: u32, out_h: u32) -> Vec<u8> {
    let fx = (w / out_w).max(1);
    let fy = (h / out_h).max(1);
    let mut out = vec![0u8; (out_w * out_h * 4) as usize];
    for y in 0..out_h {
        for x in 0..out_w {
            let mut acc = [0u32; 3];
            for j in 0..fy {
                for i in 0..fx {
                    let sx = (x * fx + i).min(w - 1);
                    let sy = (y * fy + j).min(h - 1);
                    let at = (sy * pitch + sx * 4) as usize;
                    for c in 0..3 {
                        acc[c] += u32::from(src[at + c]);
                    }
                }
            }
            let n = fx * fy;
            let o = ((y * out_w + x) * 4) as usize;
            for c in 0..3 {
                out[o + c] = (acc[c] / n) as u8;
            }
            out[o + 3] = 255;
        }
    }
    out
}

fn psnr(a: &[u8], ap: u32, b: &[u8], bp: u32, w: u32, h: u32) -> (f64, f64, f64) {
    let mut sq = 0.0f64;
    let mut abs = 0.0f64;
    let mut max = 0.0f64;
    let mut n = 0.0f64;
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                let av = f64::from(a[(y * ap + x * 4) as usize + c]);
                let bv = f64::from(b[(y * bp + x * 4) as usize + c]);
                let d = (av - bv).abs();
                sq += d * d;
                abs += d;
                max = max.max(d);
                n += 1.0;
            }
        }
    }
    let mse = sq / n;
    let psnr = if mse == 0.0 {
        99.0
    } else {
        10.0 * (255.0f64 * 255.0 / mse).log10()
    };
    (psnr, abs / n, max)
}

fn event_query(device: &ID3D11Device) -> Result<ID3D11Query> {
    let mut q: Option<ID3D11Query> = None;
    unsafe {
        device.CreateQuery(
            &D3D11_QUERY_DESC {
                Query: D3D11_QUERY_EVENT,
                MiscFlags: 0,
            },
            Some(&mut q),
        )?;
    }
    q.ok_or_else(|| anyhow!("no query"))
}

fn wait_event(context: &ID3D11DeviceContext, q: &ID3D11Query) -> Result<()> {
    let start = Instant::now();
    let mut spins = 0u32;
    loop {
        let mut done = BOOL(0);
        unsafe {
            let _ = context.GetData(
                q,
                Some(&mut done as *mut _ as *mut _),
                std::mem::size_of::<BOOL>() as u32,
                0,
            );
        }
        if done.as_bool() {
            return Ok(());
        }
        if start.elapsed() > Duration::from_millis(500) {
            return Err(anyhow!(
                "the video-processor blit did not complete in 500 ms"
            ));
        }
        spins += 1;
        if spins < 64 {
            std::hint::spin_loop();
        } else {
            std::thread::sleep(Duration::from_micros(50));
        }
    }
}

fn run_size(device: &Device, out_w: u32, out_h: u32, blits: usize) -> Result<()> {
    let card = test_card(SRC_W, SRC_H);
    let input = bgra_texture(
        &device.device,
        SRC_W,
        SRC_H,
        (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        Some(&card),
    )?;
    let output = bgra_texture(
        &device.device,
        out_w,
        out_h,
        D3D11_BIND_RENDER_TARGET.0 as u32,
        None,
    )?;
    let rate = DXGI_RATIONAL {
        Numerator: 60,
        Denominator: 1,
    };
    let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: rate,
        InputWidth: SRC_W,
        InputHeight: SRC_H,
        OutputFrameRate: rate,
        OutputWidth: out_w,
        OutputHeight: out_h,
        Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
    };
    let vp_enum = unsafe { device.video.CreateVideoProcessorEnumerator(&content)? };
    let vp = unsafe { device.video.CreateVideoProcessor(&vp_enum, 0)? };
    unsafe {
        device
            .vctx
            .VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        device.vctx.VideoProcessorSetStreamColorSpace1(
            &vp,
            0,
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
        );
        device
            .vctx
            .VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        let src = RECT {
            left: 0,
            top: 0,
            right: SRC_W as i32,
            bottom: SRC_H as i32,
        };
        let dst = RECT {
            left: 0,
            top: 0,
            right: out_w as i32,
            bottom: out_h as i32,
        };
        device
            .vctx
            .VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src));
        device
            .vctx
            .VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst));
        device
            .vctx
            .VideoProcessorSetOutputTargetRect(&vp, true, Some(&dst));
    }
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
        device.video.CreateVideoProcessorInputView(
            &input,
            &vp_enum,
            &in_desc,
            Some(&mut in_view),
        )?;
    }
    let in_view = in_view.ok_or_else(|| anyhow!("no input view"))?;
    let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
        },
    };
    let mut out_view = None;
    unsafe {
        device.video.CreateVideoProcessorOutputView(
            &output,
            &vp_enum,
            &out_desc,
            Some(&mut out_view),
        )?;
    }
    let out_view = out_view.ok_or_else(|| anyhow!("no output view"))?;
    let event = event_query(&device.device)?;

    // Submit one blit. The ManuallyDrop field is released after the call, exactly as the encoder
    // fabric and the Link decoder do.
    let submit = || -> Result<()> {
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: std::mem::ManuallyDrop::new(Some(in_view.clone())),
            ..Default::default()
        };
        let streams = [stream];
        unsafe {
            device.vctx.VideoProcessorBlt(&vp, &out_view, 0, &streams)?;
            device.context.End(&event);
            device.context.Flush();
        }
        let [mut stream] = streams;
        unsafe { std::mem::ManuallyDrop::drop(&mut stream.pInputSurface) };
        Ok(())
    };
    for _ in 0..10 {
        submit()?;
        wait_event(&device.context, &event)?;
    }
    let start = Instant::now();
    submit()?;
    wait_event(&device.context, &event)?;
    let single = start.elapsed().as_secs_f64() * 1000.0;
    // Throughput: queue every blit, then one wait. The per-blit figure is the greater of the video
    // engine's execution and the CPU submit, with the driver wake-up paid once.
    let start = Instant::now();
    for _ in 0..blits {
        submit()?;
    }
    wait_event(&device.context, &event)?;
    let batch = start.elapsed().as_secs_f64() * 1000.0 / blits as f64;

    let (src, src_pitch) = read_back(device, &input, SRC_W, SRC_H)?;
    let (out, out_pitch) = read_back(device, &output, out_w, out_h)?;
    let integer = SRC_W.is_multiple_of(out_w) && SRC_H.is_multiple_of(out_h);
    let mut line = format!(
        "preview-vp: {}x{} -> {out_w}x{out_h} ({:.2}x) | video engine {batch:.4} ms/blit \
         (single submit+wait {single:.3} ms) |",
        SRC_W,
        SRC_H,
        SRC_W as f64 / out_w as f64,
    );
    if integer {
        let reference = box_reference(&src, src_pitch, SRC_W, SRC_H, out_w, out_h);
        let (pq, mae, mxe) = psnr(&out, out_pitch, &reference, out_w * 4, out_w, out_h);
        let mut nearest = vec![0u8; (out_w * out_h * 4) as usize];
        let (fx, fy) = (SRC_W / out_w, SRC_H / out_h);
        for y in 0..out_h {
            for x in 0..out_w {
                let at = ((y * fy) * src_pitch + (x * fx) * 4) as usize;
                let o = ((y * out_w + x) * 4) as usize;
                nearest[o..o + 4].copy_from_slice(&src[at..at + 4]);
            }
        }
        let (pn, _, _) = psnr(&nearest, out_w * 4, &reference, out_w * 4, out_w, out_h);
        line.push_str(&format!(
            " vs the shader's {fx}x{fy} box: PSNR {pq:.2} dB, MAE {mae:.2}, max {mxe:.0} \
             (a point sample: {pn:.2} dB)"
        ));
    } else {
        line.push_str(" picture: n/a (non-integer reduction; the shader's kernel is not a box)");
    }
    println!("{line}");
    Ok(())
}

fn main() -> Result<()> {
    let device = create_device()?;
    for (w, h) in [
        (480, 270),
        (640, 360),
        (960, 540),
        (1280, 720),
        (1920, 1080),
    ] {
        run_size(&device, w, h, 200)?;
    }
    Ok(())
}
