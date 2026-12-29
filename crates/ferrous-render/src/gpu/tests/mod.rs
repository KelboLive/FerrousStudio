//! GPU compositor tests, grouped by subject.
//!
//! Each file collects the test modules that exercise one area of the GPU compositor:
//! compose, scaling, pipeline, filters, prefix damage, and encoder.
//!
//! This split reduces token burn for agents: instead of reading the entire
//! 10k-line gpu.rs, agents can read just the test file for the area they're working on.

use super::*;
use ferrous_core::Transform;

mod compose;
mod encoder;
mod filters;
mod pipeline;
mod prefix_damage;
mod scaling;

fn gpu(w: u32, h: u32) -> Option<GpuCompositor> {
    match GpuCompositor::new(w, h) {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("no GPU adapter ({e}); skipping");
            None
        }
    }
}

fn chain() -> [crate::filters::GpuFilter; 2] {
    [
        crate::filters::GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 400,
            smoothness: 80,
            spill: 100,
        },
        crate::filters::GpuFilter::ColorCorrection {
            gamma: 0.2,
            contrast: 0.1,
            brightness: 0.05,
            saturation: 1.3,
            hue_shift: 0.0,
            opacity: 1.0,
        },
    ]
}

/// NV12 output and its quality checks need a real adapter; a software rasteriser can return no
/// NV12 plane or a grey picture, which would fail a hardware test for the wrong reason.
fn nv12_gpu(w: u32, h: u32) -> Option<GpuCompositor> {
    let g = gpu(w, h)?;
    if g.is_software() {
        eprintln!("software adapter; skipping the NV12 hardware test");
        return None;
    }
    Some(g)
}

fn scene() -> Vec<VideoFrame> {
    let mut a = vec![0u8; 64 * 48 * 4];
    for (i, px) in a.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % 64, i / 64);
        px.copy_from_slice(&[(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]);
    }
    vec![
        VideoFrame::new(64, 48, a),
        VideoFrame::solid(64, 48, [10, 200, 90, 255]),
    ]
}

fn layer(f: &VideoFrame) -> Layer<'_> {
    Layer {
        frame: f,
        transform: Transform::default(),
        filters: &[],
    }
}

/// A text-like test picture: bright strokes of `stroke` pixels on a dark gradient, plus a
/// filled block, so edges, thin detail and flat areas are all present.
fn text_scene(w: u32, h: u32, stroke: u32) -> VideoFrame {
    text_scene_shifted(w, h, stroke, 0)
}

/// [`text_scene`] with the glyph pattern shifted `dx` pixels to the right (wrapping), so a
/// sequence of frames is not static.
fn text_scene_shifted(w: u32, h: u32, stroke: u32, dx: u32) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    let glyph = |x: u32, y: u32| -> bool {
        let x = (x + dx) % w;
        let (gx, gy) = (x / (8 * stroke), y / (12 * stroke));
        let (l, t) = ((x % (8 * stroke)) / stroke, (y % (12 * stroke)) / stroke);
        // Blocky glyphs: vertical stems, a crossbar and a diagonal, like text at a distance.
        let stem = (l == 0 || l == 6) && t > 0 && t < 10;
        let bar = (t == 1 || t == 9) && l > 0 && l < 7;
        let diag = t == 4 && l > 1 && l < 6;
        (gx + gy) % 3 != 0 && (stem || bar || diag)
    };
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as u32) % w, (i as u32) / w);
        let base = (30 + (x * 40 / w) + (y * 20 / h)) as u8;
        let (b, g, r) = if glyph(x, y) {
            (255, 255, 250)
        } else if x > w / 2 && y > h * 3 / 4 {
            (40, 90, 200)
        } else {
            (base, base.saturating_add(12), base.saturating_add(24))
        };
        p.copy_from_slice(&[b, g, r, 255]);
    }
    VideoFrame::new(w, h, px)
}

fn cubic(x: f32) -> f32 {
    let a = x.abs();
    if a < 1.0 {
        1.5 * a * a * a - 2.5 * a * a + 1.0
    } else if a < 2.0 {
        -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0
    } else {
        0.0
    }
}

fn lanczos(x: f32) -> f32 {
    let a = x.abs();
    if a < 1e-5 {
        return 1.0;
    }
    if a >= 3.0 {
        return 0.0;
    }
    let px = std::f32::consts::PI * x;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

/// The CPU form of the shader's `kernel_sample`, for a layer stretched to fill a `dw x dh`
/// canvas: Catmull-Rom (radius 1) or Lanczos-3 (radius 2) over premultiplied BGRA with a
/// clamped border, the same `acc / wsum` then `acc.rgb / acc.a` steps, blended Normal onto the
/// cleared (black, opaque) canvas. A3's parity check compares the GPU kernel against this, so it
/// pins the weights and their order however the loops are arranged.
fn cpu_kernel_layer(src: &VideoFrame, dw: u32, dh: u32, radius: i32) -> Vec<u8> {
    // Premultiplied like the shader's `vec4(s.rgb * s.a, s.a)`, so `acc / wsum` then
    // `acc.rgb / acc.a` is the same arithmetic in the same order.
    let texel = |ip: (i32, i32)| -> [f32; 4] {
        let x = ip.0.clamp(0, src.width as i32 - 1) as usize;
        let y = ip.1.clamp(0, src.height as i32 - 1) as usize;
        let i = (y * src.width as usize + x) * 4;
        let p = &src.data[i..];
        let (r, g, b) = (
            p[2] as f32 / 255.0,
            p[1] as f32 / 255.0,
            p[0] as f32 / 255.0,
        );
        let a = p[3] as f32 / 255.0;
        [r * a, g * a, b * a, a]
    };
    let wf: fn(f32) -> f32 = if radius == 2 { lanczos } else { cubic };
    let mut out = Vec::with_capacity((dw * dh * 4) as usize);
    for oy in 0..dh {
        for ox in 0..dw {
            let pos = (
                (ox as f32 + 0.5) / dw as f32 * src.width as f32 - 0.5,
                (oy as f32 + 0.5) / dh as f32 * src.height as f32 - 0.5,
            );
            let base = (pos.0.floor(), pos.1.floor());
            let f = (pos.0 - base.0, pos.1 - base.1);
            let (mut acc, mut wsum) = ([0.0f32; 4], 0.0f32);
            for j in -radius..=radius + 1 {
                let wy = wf(j as f32 - f.1);
                for k in -radius..=radius + 1 {
                    let w = wy * wf(k as f32 - f.0);
                    let s = texel((base.0 as i32 + k, base.1 as i32 + j));
                    for (a, sv) in acc.iter_mut().zip(s) {
                        *a += sv * w;
                    }
                    wsum += w;
                }
            }
            let wsum = wsum.max(1e-5);
            let a = (acc[3] / wsum).clamp(0.0, 1.0);
            let rgb = if a <= 0.0 {
                [0.0; 3]
            } else {
                let d = (acc[3] / wsum).max(1e-5);
                [
                    (acc[0] / wsum / d).clamp(0.0, 1.0),
                    (acc[1] / wsum / d).clamp(0.0, 1.0),
                    (acc[2] / wsum / d).clamp(0.0, 1.0),
                ]
            };
            let b = |v: f32| (v * a * 255.0).round().clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[b(rgb[2]), b(rgb[1]), b(rgb[0]), 255]);
        }
    }
    out
}

/// BT.709 limited-range NV12 reference planes for one BGRA picture, computed two ways:
/// `(y, chroma_from_the_2x2_block_average, chroma_from_the_block's_top_left_texel)`. The shader's
/// constants are repeated here on purpose: this is the CPU side of the Q3 comparison.
fn nv12_reference(bgra: &[u8], w: u32, h: u32) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let rgb = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        (
            bgra[i + 2] as f32 / 255.0,
            bgra[i + 1] as f32 / 255.0,
            bgra[i] as f32 / 255.0,
        )
    };
    let luma = |(r, g, b): (f32, f32, f32)| 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let code = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    let uv_code = |r: f32, g: f32, b: f32| {
        let l = luma((r, g, b));
        (
            code(128.0 + 224.0 * (b - l) / 1.8556),
            code(128.0 + 224.0 * (r - l) / 1.5748),
        )
    };
    let mut y_plane = vec![0u8; (w * h) as usize];
    for yy in 0..h {
        for xx in 0..w {
            y_plane[(yy * w + xx) as usize] = code(16.0 + 219.0 * luma(rgb(xx, yy)));
        }
    }
    let (uw, uh) = (w / 2, h / 2);
    let mut block_uv = Vec::with_capacity((uw * uh * 2) as usize);
    let mut point_uv = Vec::with_capacity((uw * uh * 2) as usize);
    for by in 0..uh {
        for bx in 0..uw {
            let mut acc = (0.0f32, 0.0f32, 0.0f32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (r, g, b) = rgb(bx * 2 + dx, by * 2 + dy);
                acc = (acc.0 + r / 4.0, acc.1 + g / 4.0, acc.2 + b / 4.0);
            }
            let (cb, cr) = uv_code(acc.0, acc.1, acc.2);
            block_uv.push(cb);
            block_uv.push(cr);
            let (r, g, b) = rgb(bx * 2, by * 2);
            let (pcb, pcr) = uv_code(r, g, b);
            point_uv.push(pcb);
            point_uv.push(pcr);
        }
    }
    (y_plane, block_uv, point_uv)
}

/// `(differing bytes, max |Δ|, mean |Δ|)` between two planes.
fn plane_diff(got: &[u8], want: &[u8]) -> (usize, i32, f64) {
    let differing = got.iter().zip(want).filter(|(a, b)| a != b).count();
    let worst = got
        .iter()
        .zip(want)
        .map(|(a, b)| (*a as i32 - *b as i32).abs())
        .max()
        .unwrap_or(0);
    let mean = got
        .iter()
        .zip(want)
        .map(|(a, b)| (*a as f64 - *b as f64).abs())
        .sum::<f64>()
        / got.len().max(1) as f64;
    (differing, worst, mean)
}

fn varied(w: u32, h: u32) -> VideoFrame {
    let mut d = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // A green-screen block, skin-ish tones, gradients, and a range of alpha.
            let green = x < w / 3 && y < h / 2;
            let (b, g, r) = if green {
                (30, 200, 40)
            } else {
                (
                    (x * 255 / w) as u8,
                    (y * 255 / h) as u8,
                    ((x + y) * 3 % 256) as u8,
                )
            };
            d[i..i + 4].copy_from_slice(&[b, g, r, 255 - (x * 2 % 90) as u8]);
        }
    }
    VideoFrame::new(w, h, d)
}
