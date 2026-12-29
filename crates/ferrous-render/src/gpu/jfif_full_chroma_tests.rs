//! JFIF full chroma tests.
//!
//! Tests 4:4:4 NV12 output and full chroma JFIF encoding.

use super::*;
use ferrous_core::Transform;

fn gpu(w: u32, h: u32) -> Option<GpuCompositor> {
    match GpuCompositor::new(w, h) {
        Ok(g) => Some(g),
        Err(e) => {
            eprintln!("no GPU adapter ({e}); skipping");
            None
        }
    }
}

/// 4:4:4 NV12 output needs a real adapter for the same reason as the main suite's tests: a
/// software rasteriser can return no NV12 plane, which would fail a hardware test for the wrong
/// reason.
fn nv12_gpu(w: u32, h: u32) -> Option<GpuCompositor> {
    let g = gpu(w, h)?;
    if g.is_software() {
        eprintln!("software adapter; skipping the NV12 hardware test");
        return None;
    }
    Some(g)
}

fn layer(f: &VideoFrame) -> Layer<'_> {
    Layer {
        frame: f,
        transform: Transform::default(),
        filters: &[],
    }
}

/// Pure red on one side of `at` and black on the other: a hard chroma edge.
fn red_edge(w: u32, h: u32, vertical: bool, at: u32) -> VideoFrame {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i as u32) % w, (i as u32) / w);
        let red = if vertical { x >= at } else { y >= at };
        p.copy_from_slice(&[0, 0, if red { 255 } else { 0 }, 255]);
    }
    VideoFrame::new(w, h, px)
}

/// The JFIF (BT.601 full range) conversion per pixel: Y, and one interleaved Cb/Cr pair per
/// pixel, exactly what the 4:4:4 chroma pass must write.
fn full_reference(bgra: &[u8], w: u32, h: u32) -> (Vec<u8>, Vec<u8>) {
    let n = (w * h) as usize;
    let mut y_plane = Vec::with_capacity(n);
    let mut uv = Vec::with_capacity(n * 2);
    for p in bgra.as_chunks::<4>().0.iter().take(n) {
        let (b, g, r) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let y = 0.299 * r + 0.587 * g + 0.114 * b;
        let cb = 128.0 + (b - y) / 1.772;
        let cr = 128.0 + (r - y) / 1.402;
        y_plane.push(y.round().clamp(0.0, 255.0) as u8);
        uv.push(cb.round().clamp(0.0, 255.0) as u8);
        uv.push(cr.round().clamp(0.0, 255.0) as u8);
    }
    (y_plane, uv)
}

/// 4:4:4 is per-pixel chroma: every pixel has its own Cb/Cr, a hard edge is not averaged across
/// a 2x2 block, and the frame is 3 bytes a pixel (not 1.5).
#[test]
fn nv12_full_chroma_writes_one_cb_cr_pair_per_pixel() {
    let (w, h) = (64u32, 48u32);
    let Some(mut g) = nv12_gpu(w, h) else {
        return;
    };
    g.set_nv12_jfif(true);
    g.set_nv12_chroma(true);
    let edge = red_edge(w, h, true, w / 2 + 1);
    let out = g.compose_into(&[layer(&edge)], Vec::new(), true);
    let nv12 = out.nv12.as_ref().expect("nv12 requested");
    assert_eq!(nv12.len(), (w * h * 3) as usize, "4:4:4 is 3 bytes a pixel");
    let (y_ref, uv_ref) = full_reference(&out.data, w, h);
    let gpu_y = &nv12[..(w * h) as usize];
    let gpu_uv = &nv12[(w * h) as usize..];
    assert_eq!(gpu_uv.len(), (w * h * 2) as usize, "one pair per pixel");
    let worst = |got: &[u8], want: &[u8]| {
        got.iter()
            .zip(want)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap_or(0)
    };
    assert!(
        worst(gpu_y, &y_ref) <= 2,
        "Y is the per-pixel luma: worst {}",
        worst(gpu_y, &y_ref)
    );
    assert!(
        worst(gpu_uv, &uv_ref) <= 3,
        "chroma is per-pixel: worst {}",
        worst(gpu_uv, &uv_ref)
    );

    // The pixels either side of the edge (black | red) keep different chroma: a 2x2 block
    // average would blend them, 4:4:4 does not.
    let row = h / 4;
    let i = ((row * w + (w / 2)) * 2) as usize;
    let (cr_black, cr_red) = (gpu_uv[i + 1] as i32, gpu_uv[i + 3] as i32);
    assert!(
        (cr_red - cr_black).abs() >= 20,
        "adjacent pixels must keep their own Cr: black {cr_black} vs red {cr_red}"
    );
}

#[test]
fn full_chroma_is_refused_without_jfif() {
    assert!(!nv12_chroma_is_jfif(false, false));
    assert!(!nv12_chroma_is_jfif(false, true));
    assert!(nv12_chroma_is_jfif(true, true));
}

#[test]
#[should_panic(expected = "full-chroma NV12 is a JPEG format")]
fn full_chroma_without_jfif_is_a_debug_bug() {
    let _ = nv12_chroma_is_jfif(true, false);
}
