//! GPU scaling tests.
//!
//! Tests downscaling, upscaling, and scaling quality.
use super::*;

fn bgra_luma(p: &[u8]) -> f32 {
    0.2126 * p[2] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[0] as f32
}

/// The CPU form of the shader's kernel pass: Catmull-Rom (radius 1) or Lanczos-3 (radius 2),
/// sampling BGRA with a clamped border, returning the scaled luma in BT.709 limited range
/// (16..235), as the NV12 pass writes it. `radius == 0` is one bilinear tap (the sampler).
///
/// **Not a downscale reference.** It evaluates the kernel at the *output* grid's spacing, which
/// is the GPU kernel's shape, so at an integer ratio every non-zero tap lands on `sin(pi*k) = 0`
/// and `radius == 2` degenerates to a point sample — at 3:1 it is byte-identical to the bilinear
/// tap (that mistake shipped in Q1's first dump). Use [`cpu_lanczos_downscale`] when the question
/// is "what should a correct reduce look like".
fn cpu_scale_luma(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, radius: i32) -> Vec<f32> {
    let tap = |ip: (i32, i32)| -> f32 {
        let x = ip.0.clamp(0, sw as i32 - 1) as usize;
        let y = ip.1.clamp(0, sh as i32 - 1) as usize;
        bgra_luma(&src[(y * sw as usize + x) * 4..])
    };
    let wf: fn(f32) -> f32 = if radius == 2 { lanczos } else { cubic };
    let mut out = Vec::with_capacity((dw * dh) as usize);
    for oy in 0..dh {
        for ox in 0..dw {
            let uv = ((ox as f32 + 0.5) / dw as f32, (oy as f32 + 0.5) / dh as f32);
            let pos = (uv.0 * sw as f32 - 0.5, uv.1 * sh as f32 - 0.5);
            if radius == 0 {
                // One bilinear tap, exactly what the sampler does.
                let base = (pos.0.floor(), pos.1.floor());
                let f = (pos.0 - base.0, pos.1 - base.1);
                let p = |dx: i32, dy: i32| tap((base.0 as i32 + dx, base.1 as i32 + dy));
                let top = p(0, 0) * (1.0 - f.0) + p(1, 0) * f.0;
                let bottom = p(0, 1) * (1.0 - f.0) + p(1, 1) * f.0;
                let luma = top * (1.0 - f.1) + bottom * f.1;
                out.push((16.0 + 219.0 * luma / 255.0).clamp(0.0, 255.0));
                continue;
            }
            let base = (pos.0.floor(), pos.1.floor());
            let f = (pos.0 - base.0, pos.1 - base.1);
            let (mut acc, mut wsum) = (0.0, 0.0);
            for j in -radius..=radius + 1 {
                let wy = wf(j as f32 - f.1);
                for k in -radius..=radius + 1 {
                    let w = wy * wf(k as f32 - f.0);
                    acc += tap((base.0 as i32 + k, base.1 as i32 + j)) * w;
                    wsum += w;
                }
            }
            out.push((16.0 + 219.0 * (acc / wsum.max(1e-5)) / 255.0).clamp(0.0, 255.0));
        }
    }
    out
}

/// A **high-quality resampler reference** for Q1: Lanczos-3 with the kernel stretched by the
/// downscale ratio, so it low-passes the source over each output pixel's footprint instead of
/// point-sampling the output grid. `w(t) = lanczos3((t - p) / s)` over `p ± 3*s` texels, weights
/// normalised, clamped border — i.e. the same family as `ffmpeg -vf scale=…:flags=lanczos`, which
/// is why it is the neutral yardstick: it is *not* the box the area mode implements, and at an
/// integer ratio it is not the tap either.
///
/// Why a neutral resampler rather than the exact box: the area mode *is* the exact box, so
/// comparing it with a box would be circular; comparing with a sharpening kernel (the fixed-size
/// `cpu_scale_luma` radius 2) would penalise an exact box for being a box. A windowed-sinc
/// reduce with the correct cutoff is the standard third opinion.
fn cpu_lanczos_downscale(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<f32> {
    let luma_at = |x: i32, y: i32| -> f32 {
        let x = x.clamp(0, sw as i32 - 1) as usize;
        let y = y.clamp(0, sh as i32 - 1) as usize;
        bgra_luma(&src[(y * sw as usize + x) * 4..])
    };
    let sx = sw as f32 / dw as f32;
    let sy = sh as f32 / dh as f32;
    let mut out = Vec::with_capacity((dw * dh) as usize);
    for oy in 0..dh {
        for ox in 0..dw {
            // The output pixel's centre in source texel-centre coordinates.
            let px = (ox as f32 + 0.5) * sx - 0.5;
            let py = (oy as f32 + 0.5) * sy - 0.5;
            let (rx, ry) = (3.0 * sx, 3.0 * sy);
            let x0 = (px - rx).ceil() as i32;
            let x1 = (px + rx).floor() as i32;
            let y0 = (py - ry).ceil() as i32;
            let y1 = (py + ry).floor() as i32;
            let (mut acc, mut wsum) = (0.0f32, 0.0f32);
            for ty in y0..=y1 {
                let wy = lanczos((ty as f32 - py) / sy);
                for tx in x0..=x1 {
                    let w = wy * lanczos((tx as f32 - px) / sx);
                    acc += luma_at(tx, ty) * w;
                    wsum += w;
                }
            }
            out.push((16.0 + 219.0 * (acc / wsum.max(1e-5)) / 255.0).clamp(0.0, 255.0));
        }
    }
    out
}

/// Global SSIM of two luma planes (the same form as the P0-6 parity test in `lib.rs`).
fn ssim(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len() as f64;
    let ma = a.iter().map(|x| *x as f64).sum::<f64>() / n;
    let mb = b.iter().map(|x| *x as f64).sum::<f64>() / n;
    let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (dx, dy) = (*x as f64 - ma, *y as f64 - mb);
        va += dx * dx;
        vb += dy * dy;
        cov += dx * dy;
    }
    let (va, vb, cov) = (va / n, vb / n, cov / n);
    let c1 = (0.01 * 255.0f64).powi(2);
    let c2 = (0.03 * 255.0f64).powi(2);
    ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
}

/// The filter setting never changes the default pixels: the pass at the canvas size is exactly
/// what it was before the scale uniforms existed (one bilinear tap at texel centres).
#[test]
fn nv12_default_output_is_unchanged_by_the_scale_uniforms() {
    let Some(mut g) = nv12_gpu(64, 48) else {
        return;
    };
    let frames = scene();
    let plain = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    let plain = plain.nv12.expect("nv12 requested");
    // Asking for an explicit canvas-sized target in the default filter must be byte-identical.
    g.set_nv12_size(Some((64, 48)));
    g.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
    let targeted = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    let targeted = targeted.nv12.expect("nv12 requested");
    assert_eq!(plain, targeted, "the default path moved a pixel");
    g.set_nv12_filter(ferrous_core::ScaleFilter::Bilinear);
    let bilinear = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    assert_eq!(plain, bilinear.nv12.expect("nv12 requested"));
    g.set_nv12_size(None);
    let restored = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
    assert_eq!(plain, restored.nv12.expect("nv12 requested"));
}

/// Q1's threshold rule as a pure function: the area mode is selected only **beyond** 2:1.
#[test]
fn the_area_mode_is_selected_only_beyond_two_to_one() {
    let area = |sw, sh, dw, dh| Nv12Filter::Area.resolved((sw, sh), (dw, dh));
    // The footprint is `src / dst` on the wider axis, which is how a 4K output reaches these.
    for (src, dst, want) in [
        ((3800, 2000), (2000, 2000), 1.9f32),
        ((4000, 2000), (2000, 2000), 2.0),
        ((4200, 2000), (2000, 2000), 2.1),
        ((3840, 2160), (1280, 720), 3.0),
        ((3840, 2160), (960, 540), 4.0),
    ] {
        let got = Nv12Filter::footprint(src, dst);
        assert!((got - want).abs() < 1e-6, "{src:?} -> {dst:?}: {got}");
    }
    assert_eq!(area(3800, 2000, 2000, 2000), Nv12Filter::Bilinear, "1.9:1");
    assert_eq!(area(4000, 2000, 2000, 2000), Nv12Filter::Bilinear, "2.0:1");
    assert_eq!(area(4200, 2000, 2000, 2000), Nv12Filter::Area, "2.1:1");
    assert_eq!(area(3840, 2160, 1280, 720), Nv12Filter::Area, "3:1");
    assert_eq!(area(3840, 2160, 960, 540), Nv12Filter::Area, "4:1");
    // Every other filter is honoured at any ratio.
    for f in [
        Nv12Filter::Bilinear,
        Nv12Filter::Bicubic,
        Nv12Filter::Lanczos,
        Nv12Filter::Point,
    ] {
        assert_eq!(f.resolved((3840, 2160), (1280, 720)), f);
    }
    // The setting→mode mapping itself (Q1: `Area` is now a real mode).
    assert_eq!(
        Nv12Filter::of(ferrous_core::ScaleFilter::Auto),
        Nv12Filter::Bilinear
    );
    assert_eq!(
        Nv12Filter::of(ferrous_core::ScaleFilter::Area),
        Nv12Filter::Area
    );

    // Q1's default (2026-12-08): the engine's `Auto` setting widens to the area filter beyond
    // 2:1 and resolves back to the tap at 2:1 and below; explicit filters are honoured.
    let auto = ferrous_core::ScaleFilter::Auto;
    assert_eq!(
        resolve_nv12(Nv12Scale::default(), auto, (3840, 2160), (1280, 720)),
        Nv12Filter::Area,
        "default at 3:1 is the area filter"
    );
    assert_eq!(
        resolve_nv12(Nv12Scale::default(), auto, (3840, 2160), (1920, 1080)),
        Nv12Filter::Bilinear,
        "default at 2:1 is the tap (it is the exact 2x2 box average)"
    );
    assert_eq!(
        resolve_nv12(Nv12Scale::default(), auto, (3840, 2160), (3840, 2160)),
        Nv12Filter::Bilinear,
        "default at 1:1 is the tap (an exact texel)"
    );
    // The escape hatch restores today's pixels at every ratio.
    for dst in [(1280, 720), (1920, 1080), (3840, 2160)] {
        assert_eq!(
            resolve_nv12(Nv12Scale::Tap, auto, (3840, 2160), dst),
            Nv12Filter::Bilinear,
            "FERROUS_NV12_SCALE=auto must keep the tap at {dst:?}"
        );
    }
    // An explicit Bicubic/Lanczos/Point setting is honoured under the default too.
    for filter in [
        ferrous_core::ScaleFilter::Bicubic,
        ferrous_core::ScaleFilter::Lanczos,
        ferrous_core::ScaleFilter::Point,
    ] {
        assert_eq!(
            resolve_nv12(Nv12Scale::default(), filter, (3840, 2160), (1280, 720)),
            Nv12Filter::of(filter)
        );
    }
}

/// Q1's default and its escape hatch: unset is the new `area` default; `auto`/`bilinear`/`tap`
/// restore the pre-Q1 single tap; `area` selects the new default explicitly. Anything unknown
/// keeps the default (the counter and the log say which mode was used).
#[test]
fn the_scale_override_defaults_to_area_with_auto_as_the_escape_hatch() {
    assert_eq!(Nv12Scale::default(), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(None), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(Some("")), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(Some("nonsense")), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(Some("area")), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(Some("AREA")), Nv12Scale::Area);
    assert_eq!(Nv12Scale::from_value(Some("auto")), Nv12Scale::Tap);
    assert_eq!(Nv12Scale::from_value(Some("AUTO")), Nv12Scale::Tap);
    assert_eq!(Nv12Scale::from_value(Some("bilinear")), Nv12Scale::Tap);
    assert_eq!(Nv12Scale::from_value(Some("tap")), Nv12Scale::Tap);
}

/// The 2:1 control, on a device: at 1:1 and at 2:1 the area mode and the tap are **byte-identical**
/// (the area mode resolves to the tap there — the tap *is* the 2x2 box average at 2:1).
#[test]
fn the_area_mode_is_bit_identical_to_the_tap_at_and_below_two_to_one() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = nv12_gpu(w, h) else { return };
    let frame = scene()[0].clone();
    let encode = |g: &mut GpuCompositor, size: (u32, u32), mode: Nv12Scale| {
        g.nv12_scale = mode;
        g.set_nv12_size(Some(size));
        let out = g.compose_into(&[layer(&frame)], Vec::new(), true);
        out.nv12.as_ref().expect("nv12 requested").to_vec()
    };
    for size in [(w, h), (w / 2, h / 2)] {
        let tap = encode(&mut g, size, Nv12Scale::Tap);
        let area = encode(&mut g, size, Nv12Scale::Area);
        assert_eq!(
            tap,
            area,
            "the modes differ at {}x{} ({}:1)",
            size.0,
            size.1,
            w / size.0
        );
    }
}

/// Q1 beyond 2:1: the line-pair moiré the tap keeps is cut. At 3:1 the tap lands on a single
/// texel (it *is* a 3:1 decimation there), so a 2-px line period comes back at full contrast;
/// the exact box average of three texels is 1.5 periods, so it is reduced to a fraction. (At
/// 4:1 the tap's own bilinear pair happens to flatten this particular period, so 3:1 is the
/// separating case; fractional ratios behave like 3:1.) And the area mode is the exact box of
/// the canvas, not a blur of it.
#[test]
fn the_area_mode_removes_the_moire_the_tap_keeps() {
    let spread = |plane: &[u8]| {
        let mean = plane.iter().map(|v| *v as f64).sum::<f64>() / plane.len() as f64;
        (plane
            .iter()
            .map(|v| (*v as f64 - mean).powi(2))
            .sum::<f64>()
            / plane.len() as f64)
            .sqrt()
    };
    // 3:1: not a whole number of 2-px periods, so the box reduces the modulation (measured
    // ~109.5 -> ~36.5 on the 4K dump); the tap keeps it at full contrast.
    {
        let (cw, ch) = (96u32, 48u32);
        let (ow, oh) = (32u32, 16u32);
        let Some(mut g) = nv12_gpu(cw, ch) else {
            return;
        };
        g.set_want_bgra(false);
        let lines = line_pairs(cw, ch);
        let y = |g: &mut GpuCompositor, mode: Nv12Scale| {
            g.nv12_scale = mode;
            g.set_nv12_size(Some((ow, oh)));
            let out = g.compose_into(&[layer(&lines)], Vec::new(), true);
            let nv12 = out.nv12.expect("nv12 requested");
            nv12[..(ow * oh) as usize].to_vec()
        };
        let tap = y(&mut g, Nv12Scale::Tap);
        let area = y(&mut g, Nv12Scale::Area);
        eprintln!(
            "Q1 3:1 line pair Y spread: tap {:.2}, area {:.2}",
            spread(&tap),
            spread(&area)
        );
        assert!(
            spread(&tap) > 100.0,
            "the tap aliases the line pair: spread {:.2}",
            spread(&tap)
        );
        assert!(
            spread(&area) < spread(&tap) / 2.0,
            "the area mode must cut the 3:1 moiré: {:.2} vs the tap's {:.2}",
            spread(&area),
            spread(&tap)
        );
    }
    // The area mode is the exact 3x3 box of the canvas at 3:1 (mean |Δ| < 1 code), and the text
    // picture's DC is the box's. A plane SSIM against Lanczos is not printed: Lanczos is a
    // sharpening kernel whose DC on these scenes differs by ~5 codes, so it is the wrong
    // yardstick for a box; the encoder-level VMAF/SSIM pair is the quality gate.
    let (cw, ch) = (96u32, 48u32);
    let (ow, oh) = (32u32, 16u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    g.set_want_bgra(false);
    let text = text_scene(cw, ch, 2);
    let ys = |g: &mut GpuCompositor, mode: Nv12Scale| {
        g.nv12_scale = mode;
        g.set_nv12_size(Some((ow, oh)));
        let out = g.compose_into(&[layer(&text)], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        nv12[..(ow * oh) as usize]
            .iter()
            .map(|v| *v as f32)
            .collect::<Vec<f32>>()
    };
    let area_t = ys(&mut g, Nv12Scale::Area);
    let mut box_y = Vec::with_capacity((ow * oh) as usize);
    for oy in 0..oh {
        for ox in 0..ow {
            let mut acc = 0.0f64;
            for dy in 0..3u32 {
                for dx in 0..3u32 {
                    let x = ox * 3 + dx;
                    let y = oy * 3 + dy;
                    acc += bgra_luma(&text.data[((y * cw + x) * 4) as usize..]) as f64;
                }
            }
            box_y.push((16.0 + 219.0 * (acc / 9.0) / 255.0) as f32);
        }
    }
    let box_mad = area_t
        .iter()
        .zip(&box_y)
        .map(|(a, b)| (*a as f64 - *b as f64).abs())
        .sum::<f64>()
        / box_y.len() as f64;
    let mean = |v: &[f32]| v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
    eprintln!(
        "Q1 3:1 text: area vs exact 3x3 box mean |Δ| {box_mad:.3}; DC area {:.2}, box {:.2}",
        mean(&area_t),
        mean(&box_y)
    );
    assert!(
        box_mad <= 1.0,
        "the area mode is not the exact 3x3 box of the canvas: mean |Δ| {box_mad:.3}"
    );
}

/// The area mode on a flat canvas is that flat colour (sampling sanity), and at 3:1 it is the
/// exact box average of the canvas for a horizontal gradient.
#[test]
fn the_area_mode_is_the_exact_box_average() {
    let (cw, ch) = (96u32, 48u32);
    let (ow, oh) = (32u32, 16u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    g.set_want_bgra(false);
    let y = |g: &mut GpuCompositor, src: &VideoFrame, mode: Nv12Scale| {
        g.nv12_scale = mode;
        g.set_nv12_size(Some((ow, oh)));
        let out = g.compose_into(&[layer(src)], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        nv12[..(ow * oh) as usize].to_vec()
    };
    let flat = VideoFrame::solid(cw, ch, [20, 40, 60, 255]);
    let want = (16.0 + 219.0 * (0.2126 * 60.0 + 0.7152 * 40.0 + 0.0722 * 20.0) / 255.0) as f32;
    let want = want.round() as u8;
    let got = y(&mut g, &flat, Nv12Scale::Area);
    assert!(
        got.iter().all(|v| (*v as i32 - want as i32).abs() <= 1),
        "the area mode is not flat on a flat canvas: {want} vs {:?}",
        &got[..8]
    );
    // Horizontal 3-px steps: each output pixel is the average of its 3x3 block, i.e. exactly the
    // middle column's value when the rows are equal.
    let mut band = vec![0u8; (cw * ch * 4) as usize];
    for (i, p) in band.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (i as u32) % cw;
        let v = ((x / 3) * 10) as u8;
        p.copy_from_slice(&[v, v, v, 255]);
    }
    let src = VideoFrame::new(cw, ch, band);
    let got = y(&mut g, &src, Nv12Scale::Area);
    let tap = y(&mut g, &src, Nv12Scale::Tap);
    let mad_tap = tap
        .iter()
        .zip(&got)
        .map(|(a, b)| (*a as i32 - *b as i32).abs())
        .sum::<i32>()
        / got.len() as i32;
    assert!(
        mad_tap <= 1,
        "the tap and the box differ on a 3-px step at 3:1 by {mad_tap}"
    );
}

/// Q1's reference must be a real resampler, not the tap in disguise. The first dump used
/// `cpu_scale_luma(.., 2)`, whose integer-offset Lanczos taps are `sin(pi*k) = 0` and which
/// therefore degenerates to a point sample at an integer ratio: it was byte-identical to the tap,
/// so "absolute PSNR" against it was a self-comparison that read `inf` for auto. This pins the
/// replacement: a stretched (anti-aliased) Lanczos-3 reduce low-passes the 1-px line pair, and it
/// is the tap neither in bytes nor in spread.
#[test]
fn the_scale_reference_is_a_real_resampler() {
    let (sw, sh) = (96u32, 48u32);
    let (dw, dh) = (32u32, 16u32);
    let lines = line_pairs(sw, sh);
    let spread = |v: &[f32]| {
        let mean = v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
        (v.iter().map(|x| (*x as f64 - mean).powi(2)).sum::<f64>() / v.len() as f64).sqrt()
    };
    let reference = cpu_lanczos_downscale(&lines.data, sw, sh, dw, dh);
    let tap = cpu_scale_luma(&lines.data, sw, sh, dw, dh, 0);
    let old = cpu_scale_luma(&lines.data, sw, sh, dw, dh, 2);
    eprintln!(
        "Q1 reference spread: lanczos-aa {:.2}, tap {:.2}, cpu_scale_luma(2) {:.2}",
        spread(&reference),
        spread(&tap),
        spread(&old)
    );
    assert!(
        spread(&tap) > 100.0,
        "the tap aliases the line pair: {:.2}",
        spread(&tap)
    );
    assert!(
        spread(&reference) < 20.0,
        "the reference must low-pass the line pair: {:.2}",
        spread(&reference)
    );
    assert!(
        spread(&old) > 100.0,
        "cpu_scale_luma(.., 2) is the tap at an integer ratio (the bug): {:.2}",
        spread(&old)
    );
    assert_ne!(reference, old, "the reference must not be the point sample");
}

/// Q1's escape hatch, on a device: at 3:1 `FERROUS_NV12_SCALE=auto` reproduces the pre-Q1 tap
/// exactly (the CPU tap formula, which is what the pass computed before Q1) and differs from the
/// new default.
#[test]
fn the_escape_hatch_restores_the_pre_q1_tap_at_three_to_one() {
    let (cw, ch) = (96u32, 48u32);
    let (ow, oh) = (32u32, 16u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    g.set_want_bgra(false);
    let text = text_scene(cw, ch, 2);
    let y = |g: &mut GpuCompositor, scale: Nv12Scale| {
        g.nv12_scale = scale;
        g.set_nv12_size(Some((ow, oh)));
        g.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
        let out = g.compose_into(&[layer(&text)], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        nv12[..(ow * oh) as usize].to_vec()
    };
    let tap = y(&mut g, Nv12Scale::Tap);
    let default = y(&mut g, Nv12Scale::default());
    let reference = cpu_scale_luma(&text.data, cw, ch, ow, oh, 0);
    let worst = tap
        .iter()
        .zip(&reference)
        .map(|(a, b)| (*a as f32 - b).abs())
        .fold(0.0f32, f32::max);
    assert!(
        worst <= 1.0,
        "the escape hatch is the pre-Q1 tap: worst |Δ| {worst}"
    );
    assert_ne!(tap, default, "the default must be the area filter at 3:1");
}

/// P1-1: the fused bicubic scale converts and scales in the same Y/UV passes; its luma is the
/// reference kernel's, and it is not the bilinear tap.
#[test]
fn nv12_bicubic_matches_a_reference_conversion() {
    let (cw, ch) = (128u32, 72u32);
    let (ow, oh) = (64u32, 36u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    let src = text_scene(cw, ch, 2);
    g.set_want_bgra(false);
    g.set_nv12_size(Some((ow, oh)));
    g.set_nv12_filter(ferrous_core::ScaleFilter::Bicubic);
    let out = g.compose_into(&[layer(&src)], Vec::new(), true);
    assert!(out.data.is_empty(), "no BGRA was asked for");
    let nv12 = out.nv12.expect("nv12 requested");
    let got = &nv12[..(ow * oh) as usize];
    let want = cpu_scale_luma(&src.data, cw, ch, ow, oh, 1);
    let worst = got
        .iter()
        .zip(&want)
        .map(|(a, b)| (*a as f32 - b).abs())
        .fold(0.0f32, f32::max);
    let mean = got
        .iter()
        .zip(&want)
        .map(|(a, b)| (*a as f32 - b).abs())
        .sum::<f32>()
        / got.len() as f32;
    eprintln!("bicubic luma vs reference: mean {mean:.3}/255 worst {worst:.1}/255");
    assert!(
        mean <= 1.0 && worst <= 4.0,
        "mean {mean:.3} worst {worst:.1}"
    );
    // And it is the kernel, not the bilinear tap: a quarter of the pixels differ clearly.
    g.set_nv12_filter(ferrous_core::ScaleFilter::Bilinear);
    let out = g.compose_into(&[layer(&src)], Vec::new(), true);
    let nv12 = out.nv12.expect("nv12 requested");
    let differ = got
        .iter()
        .zip(&nv12[..(ow * oh) as usize])
        .filter(|(a, b)| (**a as i32 - **b as i32).abs() > 2)
        .count();
    assert!(
        differ > (ow * oh / 4) as usize,
        "bicubic and bilinear differ on only {differ} pixels"
    );
}

/// A2: the vertical target takes the fused pass with the program's shape — one compose plus the
/// two NV12 passes at the output size and one picture read-back, no BGRA — and the default
/// (BGRA) path is untouched. The luma is the reference conversion of the very picture the old
/// path read back, so a vertical FFmpeg output converts nothing.
#[test]
fn the_vertical_target_can_take_the_fused_nv12_pass() {
    let (vw, vh) = (108u32, 192u32);
    let (ow, oh) = (54u32, 96u32);
    let Some(mut g) = nv12_gpu(vw, vh) else {
        return;
    };
    let src = text_scene(vw, vh, 1);
    // The old vertical path: the canvas as BGRA, no NV12 (what an FFmpeg output used to get).
    let plain = g.compose_into(&[layer(&src)], Vec::new(), false);
    assert_eq!(plain.data.len(), (vw * vh * 4) as usize);
    assert!(plain.nv12.is_none(), "no fused pass on the default path");
    // The vertical block's wiring for an output served at `ow x oh` (A2).
    let _ = g.take_pipeline_counters(); // count this frame only
    g.set_want_bgra(false);
    g.set_nv12_size(Some((ow, oh)));
    g.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
    let out = g.compose_into(&[layer(&src)], Vec::new(), true);
    let after = g.take_pipeline_counters();
    assert!(
        out.data.is_empty(),
        "a fused vertical frame carries no BGRA read-back"
    );
    assert_eq!(
        (out.width, out.height),
        (vw, vh),
        "the frame still names the vertical canvas"
    );
    let nv12 = out.nv12.expect("the fused NV12 pass ran");
    assert_eq!(nv12.len(), (ow * oh * 3 / 2) as usize);
    assert_eq!(
        after.nv12_passes, 2,
        "one luma and one chroma pass, not three"
    );
    assert_eq!(after.bgra_readbacks, 0, "no BGRA read-back");
    assert_eq!(
        after.readbacks, 1,
        "the plane pair is one picture read-back"
    );
    assert_eq!(after.compose_passes, 1, "the fused pass adds no compose");
    // Byte compatibility: the fused luma is the reference conversion of the canvas the old
    // path handed over (`cpu_scale_luma`'s radius 0 is the single bilinear tap).
    let want = cpu_scale_luma(&plain.data, vw, vh, ow, oh, 0);
    let got = &nv12[..(ow * oh) as usize];
    let worst = got
        .iter()
        .zip(&want)
        .map(|(a, b)| (*a as f32 - b).abs())
        .fold(0.0f32, f32::max);
    let mean = got
        .iter()
        .zip(&want)
        .map(|(a, b)| (*a as f32 - b).abs())
        .sum::<f32>()
        / got.len() as f32;
    assert!(
        mean <= 1.0 && worst <= 4.0,
        "fused vertical luma: mean {mean:.3} worst {worst:.1}"
    );
}

/// P1-1's quality claim, on the text/detail picture: the fused bicubic scale is closer to a
/// high-quality (Lanczos-3) downscale than the single bilinear tap is.
#[test]
fn nv12_bicubic_is_closer_to_a_quality_downscale_than_bilinear() {
    let (cw, ch) = (512u32, 288u32);
    let (ow, oh) = (256u32, 144u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    let src = text_scene(cw, ch, 2);
    g.set_want_bgra(false);
    g.set_nv12_size(Some((ow, oh)));
    let mut y = |filter| {
        g.set_nv12_filter(filter);
        let out = g.compose_into(&[layer(&src)], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        nv12[..(ow * oh) as usize]
            .iter()
            .map(|v| *v as f32)
            .collect::<Vec<f32>>()
    };
    let bilinear = y(ferrous_core::ScaleFilter::Bilinear);
    let bicubic = y(ferrous_core::ScaleFilter::Bicubic);
    let reference = cpu_scale_luma(&src.data, cw, ch, ow, oh, 2);
    let (sb, sc) = (ssim(&bilinear, &reference), ssim(&bicubic, &reference));
    eprintln!(
            "SSIM vs Lanczos-3 downscale ({}x{} -> {}x{} text scene): bilinear {sb:.5}, bicubic {sc:.5}",
            cw, ch, ow, oh
        );
    assert!(sc >= sb, "bicubic {sc:.5} < bilinear {sb:.5}");
}

/// Not run by default: the pass-level cost of the fused scale (`cargo test -p ferrous-render
/// nv12_scale_bench -- --ignored --nocapture`). Wall time includes the NV12 read-back, which
/// waits for the pass, so the number is GPU-bound.
#[test]
#[ignore]
fn nv12_scale_bench() {
    let frames = 200;
    for (label, size, filter, scale) in [
        (
            "4K -> 4K    tap (escape hatch)",
            None,
            ferrous_core::ScaleFilter::Auto,
            Nv12Scale::Tap,
        ),
        (
            "4K -> 1080p tap (2:1 control)",
            Some((1920, 1080)),
            ferrous_core::ScaleFilter::Auto,
            Nv12Scale::Tap,
        ),
        (
            "4K -> 1080p area (the default; 2:1 resolves to the tap)",
            Some((1920, 1080)),
            ferrous_core::ScaleFilter::Auto,
            Nv12Scale::Area,
        ),
        (
            "4K -> 720p  tap (3:1, escape hatch)",
            Some((1280, 720)),
            ferrous_core::ScaleFilter::Auto,
            Nv12Scale::Tap,
        ),
        (
            "4K -> 720p  area (the default; 3:1 exact 3x3 box, 9 loads)",
            Some((1280, 720)),
            ferrous_core::ScaleFilter::Auto,
            Nv12Scale::Area,
        ),
        (
            "4K -> 1080p bicubic (Q1 reference)",
            Some((1920, 1080)),
            ferrous_core::ScaleFilter::Bicubic,
            Nv12Scale::Tap,
        ),
        (
            "4K -> 1080p lanczos (Q1 reference)",
            Some((1920, 1080)),
            ferrous_core::ScaleFilter::Lanczos,
            Nv12Scale::Tap,
        ),
    ] {
        let Some(mut g) = nv12_gpu(3840, 2160) else {
            return;
        };
        let src = text_scene(3840, 2160, 4);
        g.set_want_bgra(false);
        g.nv12_scale = scale;
        g.set_nv12_size(size);
        g.set_nv12_filter(filter);
        // Warm up (pipelines, textures).
        for _ in 0..10 {
            let _ = g.compose_into(&[layer(&src)], Vec::new(), true);
        }
        let t = std::time::Instant::now();
        for _ in 0..frames {
            let out = g.compose_into(&[layer(&src)], Vec::new(), true);
            assert!(out.nv12.is_some());
        }
        eprintln!(
            "{label}: {:.3} ms/frame (mode: {})",
            t.elapsed().as_secs_f64() * 1000.0 / frames as f64,
            nv12_filter_name(g.nv12.as_ref().expect("pass").filter.mode() as u8),
        );
    }
}

/// A 1-px black/white vertical line pair (2-px period): the worst case for a tap that reads a
/// 2x2 window of a 3-texel footprint. A correct reduce turns it into uniform grey.
fn line_pairs(w: u32, h: u32) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = if (i as u32).is_multiple_of(2) { 255 } else { 0 };
        p.copy_from_slice(&[v, v, v, 255]);
    }
    VideoFrame::new(w, h, px)
}

/// Write one scene's NV12 stream for one output-scale mode into `dir/<auto|area>/`, and return
/// the path. Shared by the Q1 dump and the test that proves the dump writes both modes.
fn write_nv12_stream(
    g: &mut GpuCompositor,
    mode: Nv12Scale,
    count: u32,
    mut frame: impl FnMut(u32) -> VideoFrame,
    dst: (u32, u32),
    dir: &std::path::Path,
    name: &str,
) -> std::path::PathBuf {
    // `auto` is the tap side of the A/B: after Q1's default flip that is the escape hatch
    // (`FERROUS_NV12_SCALE=auto`), and it is what the pre-flip dumps and the owner's table
    // call "auto (tap)".
    let sub = dir.join(match mode {
        Nv12Scale::Tap => "auto",
        Nv12Scale::Area => "area",
    });
    std::fs::create_dir_all(&sub).expect("dump dir");
    g.nv12_scale = mode;
    g.set_nv12_size(Some(dst));
    let mut bytes = Vec::new();
    for k in 0..count {
        let src = frame(k);
        let out = g.compose_into(&[layer(&src)], Vec::new(), true);
        bytes.extend_from_slice(out.nv12.as_ref().expect("nv12 requested"));
    }
    let path = sub.join(format!("{name}_{}x{}.nv12", dst.0, dst.1));
    std::fs::write(&path, &bytes).expect("dump nv12");
    path
}

/// Q1's A/B material (`cargo test -p ferrous-render --release --lib -- --ignored --nocapture
/// nv12_scale_dump`). Writes the **NV12** output of both output-scale modes to
/// `%TEMP%\ferrous-nv12-scale\{auto,area}\` for the Q1 scenes — the 3:1 text scene (30 shifted
/// frames), the 1-px line-pair moiré at 3:1, and the 2:1 control — plus the Lanczos-3 CPU
/// reference Y planes under `reference\`, and prints the ffmpeg command pair.
#[test]
#[ignore]
fn nv12_scale_dump() {
    let (cw, ch) = (3840u32, 2160u32);
    let three = (1280u32, 720u32);
    let two = (1920u32, 1080u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    let dir = std::env::temp_dir().join("ferrous-nv12-scale");
    let _ = std::fs::create_dir_all(dir.join("reference"));
    g.set_want_bgra(false);

    let mut paths = Vec::new();
    for mode in [Nv12Scale::Tap, Nv12Scale::Area] {
        paths.push(write_nv12_stream(
            &mut g,
            mode,
            30,
            |k| text_scene_shifted(cw, ch, 4, k * 7),
            three,
            &dir,
            "text3",
        ));
        paths.push(write_nv12_stream(
            &mut g,
            mode,
            1,
            |_| line_pairs(cw, ch),
            three,
            &dir,
            "moire3",
        ));
        paths.push(write_nv12_stream(
            &mut g,
            mode,
            1,
            |_| text_scene(cw, ch, 4),
            two,
            &dir,
            "control2",
        ));
    }

    let read_y = |mode: &str, name: &str, dst: (u32, u32)| {
        let p = dir
            .join(mode)
            .join(format!("{name}_{}x{}.nv12", dst.0, dst.1));
        let bytes = std::fs::read(&p).expect("dumped stream");
        bytes[..(dst.0 * dst.1) as usize].to_vec()
    };
    // The CPU reference Y planes and the plane-level numbers that mean something for a *box*
    // filter. The reference is `cpu_lanczos_downscale`: Lanczos-3 with the kernel stretched by
    // the ratio, i.e. a real low-pass (the same family as `ffmpeg -flags lanczos`). It is
    // deliberately NOT `cpu_scale_luma(.., 2)`, whose integer-offset taps are sin(pi*k) = 0 and
    // which therefore degenerates to the tap at an integer ratio — Q1's first dump shipped that
    // self-comparison and "measured" infinite PSNR for auto against itself.
    // Printed per scene:
    //   - the absolute Y PSNR of each mode against the reference (first frame of the stream);
    //   - how far the two modes are from each other on the text scene (the size of the change);
    //   - the Y standard deviation on the 1-px line pair (the aliasing itself).
    for (name, src, dst) in [
        ("text3", text_scene(cw, ch, 4), three),
        ("moire3", line_pairs(cw, ch), three),
    ] {
        let reference = cpu_lanczos_downscale(&src.data, cw, ch, dst.0, dst.1);
        let refs: Vec<u8> = reference
            .iter()
            .map(|v| v.round().clamp(0.0, 255.0) as u8)
            .collect();
        let rpath = dir
            .join("reference")
            .join(format!("{name}_y_{}x{}.raw", dst.0, dst.1));
        std::fs::write(&rpath, &refs).expect("raw reference");
        let psnr = |mode: &str| {
            let got = read_y(mode, name, dst);
            let mse = got
                .iter()
                .zip(&refs)
                .map(|(a, b)| {
                    let d = *a as f64 - *b as f64;
                    d * d
                })
                .sum::<f64>()
                / refs.len() as f64;
            10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10()
        };
        eprintln!(
                "{name} {cw}x{ch} -> {}x{}: Y PSNR vs Lanczos-3 (anti-aliased) reference: tap {:.2} dB, area {:.2} dB",
                dst.0,
                dst.1,
                psnr("auto"),
                psnr("area")
            );
    }
    for (name, dst) in [("text3", three), ("control2", two)] {
        let (a, b) = (read_y("auto", name, dst), read_y("area", name, dst));
        let mad = a
            .iter()
            .zip(&b)
            .map(|(x, y)| i64::from(*x as i32 - *y as i32).abs())
            .sum::<i64>() as f64
            / a.len() as f64;
        eprintln!(
            "{name} {cw}x{ch} -> {}x{}: Y auto vs area mean |Δ| {mad:.2}{}",
            dst.0,
            dst.1,
            if name == "control2" {
                " (must be 0: 2:1 is the control)"
            } else {
                ""
            }
        );
    }
    let spread = |name: &str, mode: &str, dst: (u32, u32)| {
        let y = read_y(mode, name, dst);
        let mean = y.iter().map(|v| *v as f64).sum::<f64>() / y.len() as f64;
        (y.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / y.len() as f64).sqrt()
    };
    eprintln!(
        "moire3 {cw}x{ch} -> {}x{}: Y spread auto {:.2}, area {:.2} (0 = flat grey)",
        three.0,
        three.1,
        spread("moire3", "auto", three),
        spread("moire3", "area", three)
    );

    let p = |name: &str, mode: &str, size: (u32, u32)| {
        dir.join(mode)
            .join(format!("{name}_{}x{}.nv12", size.0, size.1))
            .display()
            .to_string()
    };
    eprintln!(
        "\nQ1 encoder-level pair (A = auto, B = area; same bitrate, then against each other):"
    );
    for (name, size) in [("text3", three), ("moire3", three), ("control2", two)] {
        for mode in ["auto", "area"] {
            eprintln!(
                    "ffmpeg -y -f rawvideo -pix_fmt nv12 -s {}x{} -i \"{}\" -c:v libx264 -b:v 8M -pix_fmt yuv420p \"{}\"",
                    size.0,
                    size.1,
                    p(name, mode, size),
                    dir.join(mode).join(format!("{name}.mkv")).display()
                );
        }
    }
    for (name, x, y) in [("text3", 608, 328), ("moire3", 608, 328)] {
        eprintln!(
            "ffmpeg -i \"{}\" -i \"{}\" -lavfi \"[0:v][1:v]ssim;[0:v][1:v]psnr\" -f null -",
            dir.join("auto").join(format!("{name}.mkv")).display(),
            dir.join("area").join(format!("{name}.mkv")).display()
        );
        eprintln!(
            "ffmpeg -i \"{}\" -i \"{}\" -lavfi \"[0:v][1:v]libvmaf\" -f null -",
            dir.join("auto").join(format!("{name}.mkv")).display(),
            dir.join("area").join(format!("{name}.mkv")).display()
        );
        eprintln!(
                "ffmpeg -i \"{}\" -i \"{}\" -lavfi \"[0:v]crop=64:64:{x}:{y}[a];[1:v]crop=64:64:{x}:{y}[b];[a][b]psnr\" -f null -",
                dir.join("auto").join(format!("{name}.mkv")).display(),
                dir.join("area").join(format!("{name}.mkv")).display()
            );
    }
    eprintln!(
            "(The 2:1 control must be identical frame for frame; the Y-plane reference files in\n reference\\ let you run an absolute PSNR without an encoder:)"
        );
    eprintln!(
            "ffmpeg -f rawvideo -pix_fmt gray -s {}x{} -i \"{}\" -f rawvideo -pix_fmt gray -s {}x{} -i \"{}\" -lavfi \"[0:v][1:v]psnr\" -f null -",
            three.0,
            three.1,
            dir.join("reference").join(format!("moire3_y_{}x{}.raw", three.0, three.1)).display(),
            three.0,
            three.1,
            dir.join("auto").join(format!("moire3_{}x{}.nv12", three.0, three.1)).display()
        );
    for path in paths {
        eprintln!("wrote {}", path.display());
    }
}

/// The dump harness itself: both modes' outputs exist for a scene and they differ at 3:1.
#[test]
fn the_scale_dump_writes_both_modes() {
    let (cw, ch) = (96u32, 48u32);
    let dst = (32u32, 16u32);
    let Some(mut g) = nv12_gpu(cw, ch) else {
        return;
    };
    let dir = std::env::temp_dir().join("ferrous-nv12-scale-test");
    let text = text_scene(cw, ch, 1);
    let auto = write_nv12_stream(
        &mut g,
        Nv12Scale::Tap,
        1,
        |_| text.clone(),
        dst,
        &dir,
        "text",
    );
    let area = write_nv12_stream(
        &mut g,
        Nv12Scale::Area,
        1,
        |_| text.clone(),
        dst,
        &dir,
        "text",
    );
    assert!(auto.is_file(), "the auto output exists: {}", auto.display());
    assert!(area.is_file(), "the area output exists: {}", area.display());
    let auto_bytes = std::fs::read(&auto).expect("auto");
    let area_bytes = std::fs::read(&area).expect("area");
    assert!(!auto_bytes.is_empty(), "the auto stream has bytes");
    assert_ne!(auto_bytes, area_bytes, "3:1 must differ between the modes");
}

/// Pure red `[0,0,255,255]` on one side of `at` and black on the other: a hard chroma edge.
fn red_edge(w: u32, h: u32, vertical: bool, at: u32) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as u32) % w, (i as u32) / w);
        let red = if vertical { x >= at } else { y >= at };
        p.copy_from_slice(&[0, 0, if red { 255 } else { 0 }, 255]);
    }
    VideoFrame::new(w, h, px)
}

/// `text_scene`'s glyph pattern in saturated red on black: the real-world case of coloured text.
fn red_text(w: u32, h: u32, stroke: u32) -> VideoFrame {
    let src = text_scene(w, h, stroke);
    let mut px = vec![0u8; src.data.len()];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let red = bgra_luma(&src.data[i * 4..i * 4 + 4]) > 100.0;
        p.copy_from_slice(&[0, 0, if red { 255 } else { 0 }, 255]);
    }
    VideoFrame::new(w, h, px)
}

/// Q3's evidence (`cargo test -p ferrous-render --release nv12_chroma_siting_dump -- --ignored
/// --nocapture`). For a hard red|black vertical edge at an **even** and an **odd** column (the
/// odd one makes a chroma block straddle the edge), the same horizontal edge, and a red-on-black
/// text scene, at 1080p and 4K, it writes the source BGRA and the GPU's NV12 to
/// `%TEMP%\ferrous-nv12-siting` and prints, for the UV plane: differing bytes and max |Δ|
/// against a **2x2 block average** and against the block's **top-left texel**, the Cb/Cr profile
/// across the edge, and the Y plane's error against the per-pixel luma. The dumped `.bgra` /
/// `.nv12` pairs are what the ffmpeg comparison in the audit's Q3 status runs on.
#[test]
#[ignore]
fn nv12_chroma_siting_dump() {
    let dir = std::env::temp_dir().join("ferrous-nv12-siting");
    let _ = std::fs::create_dir_all(&dir);
    for (w, h) in [(1920u32, 1080u32), (3840, 2160)] {
        let Some(mut g) = nv12_gpu(w, h) else { return };
        g.set_want_bgra(true);
        g.set_nv12_size(None);
        g.set_nv12_filter(ferrous_core::ScaleFilter::Bilinear);
        let frames = [
            ("edge_v_even", red_edge(w, h, true, w / 2)),
            ("edge_v_odd", red_edge(w, h, true, w / 2 + 1)),
            ("edge_h", red_edge(w, h, false, h / 2 + 1)),
            ("text_red", red_text(w, h, 4)),
        ];
        for (name, src) in &frames {
            let out = g.compose_into(&[layer(src)], Vec::new(), true);
            let nv12 = out.nv12.as_ref().expect("nv12 requested");
            let (y_plane, block_uv, point_uv) = nv12_reference(&out.data, w, h);
            let gpu_y = &nv12[..(w * h) as usize];
            let gpu_uv = &nv12[(w * h) as usize..];
            let (db, wb, mb) = plane_diff(gpu_uv, &block_uv);
            let (dp, wp, mp) = plane_diff(gpu_uv, &point_uv);
            let (_, wy, my) = plane_diff(gpu_y, &y_plane);
            let n = gpu_uv.len() as f64;
            eprintln!(
                    "{name:12} {w}x{h}: UV vs 2x2 block: {db}/{n} differ ({:.2}%), max {wb}, mean {mb:.3} | vs top-left: {dp} ({:.2}%), max {wp}, mean {mp:.3} | Y vs per-pixel luma: max {wy}, mean {my:.3}",
                    db as f64 * 100.0 / n,
                    dp as f64 * 100.0 / n
                );
            if name.starts_with("edge_v") {
                // Five chroma columns either side of the edge, on the middle chroma row.
                let (uw, row, mid) = (w / 2, h / 4, w / 4);
                let (mut gc, mut bc, mut pc) = (Vec::new(), Vec::new(), Vec::new());
                let (mut gcr, mut bcr, mut pcr) = (Vec::new(), Vec::new(), Vec::new());
                for bx in mid.saturating_sub(5)..=(mid + 4).min(uw - 1) {
                    let i = ((row * uw + bx) * 2) as usize;
                    gc.push(gpu_uv[i]);
                    bc.push(block_uv[i]);
                    pc.push(point_uv[i]);
                    gcr.push(gpu_uv[i + 1]);
                    bcr.push(block_uv[i + 1]);
                    pcr.push(point_uv[i + 1]);
                }
                eprintln!("     Cb gpu {gc:?}");
                eprintln!("        block {bc:?}");
                eprintln!("        top-l {pc:?}");
                eprintln!("     Cr gpu {gcr:?}");
                eprintln!("        block {bcr:?}");
                eprintln!("        top-l {pcr:?}");
            }
            let bpath = dir.join(format!("{name}_{w}x{h}.bgra"));
            let npath = dir.join(format!("{name}_{w}x{h}.nv12"));
            std::fs::write(&bpath, &out.data[..]).expect("bgra");
            std::fs::write(&npath, &nv12[..]).expect("nv12");
            eprintln!("     wrote {} and {}", bpath.display(), npath.display());
        }
    }
}

/// Q3, settled by the dump: at 1:1 the chroma pass samples the **centre of each 2x2 block**, where
/// the bilinear tap is the four-texel average — not the block's top-left texel (the audit's
/// derivation put the sample at 2i+1 and then read it as texel 2i). This pins the block average
/// with a hard red|black edge at an **odd** column, so one chroma block straddles the edge and the
/// two sittings differ by tens of codes; and it pins the Y plane as the per-pixel luma.
#[test]
fn nv12_chroma_is_the_2x2_block_average_not_the_top_left_texel() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = nv12_gpu(w, h) else { return };
    let edge = red_edge(w, h, true, w / 2 + 1);
    let out = g.compose_into(&[layer(&edge)], Vec::new(), true);
    let nv12 = out.nv12.as_ref().expect("nv12 requested");
    let (y_plane, block_uv, point_uv) = nv12_reference(&out.data, w, h);
    let gpu_uv = &nv12[(w * h) as usize..];

    // Every chroma sample is the block average (rounding only).
    let (_, worst, _) = plane_diff(gpu_uv, &block_uv);
    assert!(
        worst <= 2,
        "chroma is not the 2x2 block average: worst {worst}"
    );

    // The block that straddles the odd edge: half red, half black. Its Cr separates a block
    // average (the red/black mix) from a top-left texel (black) by ~56 codes; the GPU follows the
    // average, so a future change to a top-left sample fails here.
    let (uw, row, bx) = (w / 2, h / 4, w / 4);
    let i = ((row * uw + bx) * 2) as usize;
    let (gpu_cr, block_cr, point_cr) = (
        gpu_uv[i + 1] as i32,
        block_uv[i + 1] as i32,
        point_uv[i + 1] as i32,
    );
    assert!(
        (block_cr - point_cr).abs() >= 20,
        "the test frame must separate the two sittings: block {block_cr} vs top-left {point_cr}"
    );
    assert!(
        (gpu_cr - block_cr).abs() <= 2,
        "the straddling block's Cr follows the 2x2 average ({gpu_cr} vs {block_cr})"
    );
    assert!(
            (gpu_cr - point_cr).abs() >= 20,
            "the straddling block's Cr is the block average, not the top-left texel ({gpu_cr} vs {point_cr})"
        );

    // Y is the per-pixel luma, including the edge column: chroma siting never touches it (the Y
    // and UV passes are separate entry points with their own sample points).
    let gpu_y = &nv12[..(w * h) as usize];
    let (_, y_worst, _) = plane_diff(gpu_y, &y_plane);
    assert!(
        y_worst <= 1,
        "the Y plane is per-pixel luma: worst {y_worst}"
    );
}

/// Shrinking must average the source, not skip over it: 1-pixel white lines every 4th pixel,
/// drawn at a quarter size, should come out as about 25% grey (bilinear alone lands between the
/// lines and gives black).
#[test]
fn downscaling_averages_instead_of_skipping_pixels() {
    let Some(mut g) = gpu(64, 64) else { return };
    let mut src = vec![0u8; 256 * 256 * 4];
    for (i, px) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let v = if (i % 256) % 4 == 0 { 255 } else { 0 };
        px.copy_from_slice(&[v, v, v, 255]);
    }
    let f = VideoFrame::new(256, 256, src);
    let tf = Transform {
        scale_x: 0.25,
        scale_y: 0.25,
        ..Transform::default()
    };
    let out = g.compose_into(
        &[Layer {
            frame: &f,
            transform: tf,
            filters: &[],
        }],
        Vec::new(),
        false,
    );
    let inner: Vec<u8> = out
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(i, _)| (4..60).contains(&(i % 64)) && (4..60).contains(&(i / 64)))
        .map(|(_, p)| p[0])
        .collect();
    let mean = inner.iter().map(|&v| v as f32).sum::<f32>() / inner.len() as f32;
    let worst = inner
        .iter()
        .map(|&v| (v as f32 - 64.0).abs())
        .fold(0.0, f32::max);
    assert!((mean - 64.0).abs() < 8.0, "mean {mean}, expected ~64");
    assert!(
        worst < 24.0,
        "pixels vary by {worst} from the average: the lines were skipped, not averaged"
    );
}

/// 1:1 and upscaled layers must keep the plain single-sample path (and so the CPU compositor's result).
#[test]
fn unscaled_layers_are_not_blurred() {
    let Some(mut g) = gpu(64, 48) else { return };
    let frames = scene();
    let a = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
    assert_eq!(&a.data[..4], &frames[0].data[..4]);
    assert_eq!(a.data, frames[0].data, "a 1:1 layer changed");
}
