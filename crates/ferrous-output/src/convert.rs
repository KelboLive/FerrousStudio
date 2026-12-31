//! Encoder input conversion: composed BGRA canvas -> the encoder's YUV
//! layout (NV12 for hardware encoders, I420 for software ones) at the
//! output resolution, BT.709 limited range.
//!
//! Done here, in the output's own thread and spread over all cores, instead
//! of inside FFmpeg: the pipe then carries 1.5 bytes per pixel instead of 4
//! (a 4K60 canvas drops from 2 GB/s to 750 MB/s), and FFmpeg's
//! single-threaded input scaler is out of the loop.
//!
//! Scaling here is a separable triangle filter widened by the scale factor
//! (`Axis`) — the bilinear family, and not affected by the output scale
//! filter: when a better filter is selected the canvas scale moves to the
//! compositor's NV12 pass (`GpuCompositor::set_nv12_size`/`set_nv12_filter`),
//! which hands this converter a finished picture at the output size and
//! [`Converter::ready_made`] takes it. This path stays the fallback for a CPU
//! renderer, a GPU without NV12, and I420 output; for a cross-aspect output, an
//! upscale (both keep the canvas picture's size rules, see
//! [`crate::gpu_nv12_applies`]), and for outputs that disagree on the size their
//! NV12 pass should write (one pass serves one size, see the engine's
//! `plan_nv12`). It keeps its old pixels.

use rayon::prelude::*;

/// Planar YUV layout for converted frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvLayout {
    /// Y plane, then interleaved UV at half resolution.
    Nv12,
    /// Y plane, U plane, V plane (U and V at half resolution).
    I420,
}

impl YuvLayout {
    /// FFmpeg pixel format name for this layout.
    pub fn ffmpeg_pix_fmt(self) -> &'static str {
        match self {
            YuvLayout::Nv12 => "nv12",
            YuvLayout::I420 => "yuv420p",
        }
    }
}

/// Byte size of one YUV420 frame at `w` x `h`.
pub fn frame_bytes(w: u32, h: u32) -> usize {
    (w * h + 2 * (w / 2) * (h / 2)) as usize
}

/// Separable resampling weights for one axis (a triangle filter widened by
/// the scale factor when shrinking, so downscales are properly averaged).
struct Axis {
    /// For each output position: first source index and its weights (Q14).
    taps: Vec<(usize, Vec<i32>)>,
}

impl Axis {
    fn new(src: usize, dst: usize) -> Self {
        let scale = src as f32 / dst as f32;
        let support = scale.max(1.0);
        let taps = (0..dst)
            .map(|o| {
                let center = (o as f32 + 0.5) * scale - 0.5;
                let lo = ((center - support).floor() as isize + 1).max(0) as usize;
                let hi = ((center + support).ceil() as isize - 1)
                    .min(src as isize - 1)
                    .max(lo as isize) as usize;
                let mut w: Vec<f32> = (lo..=hi)
                    .map(|i| (1.0 - (i as f32 - center).abs() / support).max(0.0))
                    .collect();
                let sum: f32 = w.iter().sum();
                if sum <= 0.0 {
                    w.iter_mut().for_each(|x| *x = 0.0);
                    w[0] = 1.0;
                } else {
                    w.iter_mut().for_each(|x| *x /= sum);
                }
                // Quantise so each row sums to exactly 1 << 14.
                let mut q: Vec<i32> = w.iter().map(|x| (x * 16384.0).round() as i32).collect();
                let err = 16384 - q.iter().sum::<i32>();
                let big = q
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, v)| **v)
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                q[big] += err;
                (lo, q)
            })
            .collect();
        Self { taps }
    }
}

/// BT.709 limited range, Q16 coefficients.
#[inline(always)]
fn y_of(r: i32, g: i32, b: i32) -> u8 {
    // 219/255 * (0.2126, 0.7152, 0.0722)
    ((11966 * r + 40254 * g + 4064 * b + (16 << 16) + 32768) >> 16).clamp(0, 255) as u8
}
#[inline(always)]
fn u_of(r: i32, g: i32, b: i32) -> u8 {
    // 224/255 * (-0.1146, -0.3854, 0.5)
    ((-6596 * r - 22189 * g + 28785 * b + (128 << 16) + 32768) >> 16).clamp(0, 255) as u8
}
#[inline(always)]
fn v_of(r: i32, g: i32, b: i32) -> u8 {
    // 224/255 * (0.5, -0.4542, -0.0458)
    ((28785 * r - 26145 * g - 2640 * b + (128 << 16) + 32768) >> 16).clamp(0, 255) as u8
}

/// Vertical-resample scratch for one worker, reused across frames.
///
/// The scaled path touches a full source-width row per output row; handing
/// `for_each_init` a fresh ~76 KB buffer per job made that allocation and
/// zeroing a measurable slice of every frame. These live on the worker
/// threads instead and only grow.
#[derive(Default)]
struct Scratch {
    /// Two output rows, R,G,B per pixel (Q8 after the vertical pass).
    rows: [Vec<i32>; 2],
    /// One source-width row, R,G,B per pixel.
    tmp: Vec<i32>,
}

thread_local! {
    static SCRATCH: std::cell::RefCell<Option<Scratch>> =
        const { std::cell::RefCell::new(None) };
}

/// Reusable converter for one (input size, output size, layout).
pub struct Converter {
    src: (u32, u32),
    dst: (u32, u32),
    layout: YuvLayout,
    x: Option<Axis>,
    y: Option<Axis>,
}

impl Converter {
    /// `dst` is rounded down to even dimensions (4:2:0 needs them).
    pub fn new(src: (u32, u32), dst: (u32, u32), layout: YuvLayout) -> Self {
        let dst = ((dst.0 & !1).max(2), (dst.1 & !1).max(2));
        let same = src == dst;
        Self {
            src,
            dst,
            layout,
            x: (!same).then(|| Axis::new(src.0 as usize, dst.0 as usize)),
            y: (!same).then(|| Axis::new(src.1 as usize, dst.1 as usize)),
        }
    }

    /// Destination size this converter writes.
    pub fn output_size(&self) -> (u32, u32) {
        self.dst
    }

    /// Source size this converter expects.
    pub fn input_size(&self) -> (u32, u32) {
        self.src
    }

    /// The picture of `frame` this converter would produce, when the GPU
    /// compositor already made it. That is an NV12 frame of exactly the output
    /// size and layout: the canvas itself (nothing to scale), or, when the
    /// compositor's NV12 pass was asked for the output size (P1-1), its fused
    /// scale. A frame that still carries CPU pixels can only be served at its
    /// own size, so a stale full-canvas NV12 is never mistaken for a scaled one.
    pub fn ready_made<'a>(&self, frame: &'a ferrous_core::VideoFrame) -> Option<&'a [u8]> {
        // (JPEG's YCbCr, made for the JPEG Link, is not video's.)
        let nv12 = frame.nv12.as_ref().filter(|_| !frame.nv12_jfif)?;
        if self.layout != YuvLayout::Nv12 || nv12.len() != self.output_bytes() {
            return None;
        }
        let same = self.src == self.dst && (frame.width, frame.height) == self.src;
        // No CPU pixels: the only picture in the frame is the GPU's NV12, at this size. The fused
        // scale keeps the canvas aspect, so the same byte count at another aspect is not taken.
        let fused = frame.data.is_empty()
            && u64::from(self.dst.0) * u64::from(frame.height)
                == u64::from(self.dst.1) * u64::from(frame.width)
            && frame.width > 0
            && frame.height > 0;
        (same || fused).then_some(nv12.as_slice())
    }

    /// Byte size of one converted output frame.
    pub fn output_bytes(&self) -> usize {
        frame_bytes(self.dst.0, self.dst.1)
    }

    /// Converts a BGRA frame into `out` (resized to [`Self::output_bytes`]).
    pub fn convert(&self, bgra: &[u8], out: &mut Vec<u8>) {
        let (sw, sh) = (self.src.0 as usize, self.src.1 as usize);
        let (dw, dh) = (self.dst.0 as usize, self.dst.1 as usize);
        out.resize(self.output_bytes(), 0);
        if bgra.len() != sw * sh * 4 {
            // E.g. a GPU-resident frame with no CPU pixels: drop the picture instead of panicking.
            log::warn!(
                "convert: input is {} bytes, expected {sw}x{sh} BGRA; frame skipped",
                bgra.len()
            );
            return;
        }
        let (y_plane, chroma) = out.split_at_mut(dw * dh);
        let (cw, ch) = (dw / 2, dh / 2);

        if self.x.is_none() {
            // Same size: straight from BGRA bytes, two rows at a time.
            let row = sw * 4;
            match self.layout {
                YuvLayout::Nv12 => y_plane
                    .par_chunks_exact_mut(dw * 2)
                    .zip(chroma.par_chunks_exact_mut(cw * 2))
                    .enumerate()
                    .for_each(|(pair, (yr, uv))| {
                        let src = &bgra[pair * 2 * row..(pair * 2 + 2) * row];
                        direct_pair(src, row, yr, dw, |cx, u, v| {
                            uv[cx * 2] = u;
                            uv[cx * 2 + 1] = v;
                        });
                    }),
                YuvLayout::I420 => {
                    let (u_plane, v_plane) = chroma.split_at_mut(cw * ch);
                    y_plane
                        .par_chunks_exact_mut(dw * 2)
                        .zip(
                            u_plane
                                .par_chunks_exact_mut(cw)
                                .zip(v_plane.par_chunks_exact_mut(cw)),
                        )
                        .enumerate()
                        .for_each(|(pair, (yr, (ur, vr)))| {
                            let src = &bgra[pair * 2 * row..(pair * 2 + 2) * row];
                            direct_pair(src, row, yr, dw, |cx, u, v| {
                                ur[cx] = u;
                                vr[cx] = v;
                            });
                        });
                }
            }
            return;
        }
        let init = |rows: &mut [Vec<i32>; 2], tmp: &mut Vec<i32>| {
            // Grow only: alternating converter sizes must not re-zero the tail.
            for r in rows.iter_mut() {
                if r.len() < dw * 3 {
                    r.resize(dw * 3, 0);
                }
            }
            if tmp.len() < sw * 3 {
                tmp.resize(sw * 3, 0);
            }
        };
        match self.layout {
            YuvLayout::Nv12 => {
                y_plane
                    .par_chunks_exact_mut(dw * 2)
                    .zip(chroma.par_chunks_exact_mut(cw * 2))
                    .enumerate()
                    .for_each(|(pair, (yr, uv))| {
                        with_scratch(|(rgb, tmp)| {
                            init(rgb, tmp);
                            self.luma_pair(bgra, sw, pair, yr, rgb, &mut tmp[..sw * 3]);
                            chroma_pair(&rgb[0][..dw * 3], &rgb[1][..dw * 3], |cx, u, v| {
                                uv[cx * 2] = u;
                                uv[cx * 2 + 1] = v;
                            });
                        })
                    });
            }
            YuvLayout::I420 => {
                let (u_plane, v_plane) = chroma.split_at_mut(cw * ch);
                y_plane
                    .par_chunks_exact_mut(dw * 2)
                    .zip(
                        u_plane
                            .par_chunks_exact_mut(cw)
                            .zip(v_plane.par_chunks_exact_mut(cw)),
                    )
                    .enumerate()
                    .for_each(|(pair, (yr, (ur, vr)))| {
                        with_scratch(|(rgb, tmp)| {
                            init(rgb, tmp);
                            self.luma_pair(bgra, sw, pair, yr, rgb, &mut tmp[..sw * 3]);
                            chroma_pair(&rgb[0][..dw * 3], &rgb[1][..dw * 3], |cx, u, v| {
                                ur[cx] = u;
                                vr[cx] = v;
                            });
                        })
                    });
            }
        }
    }

    /// Resamples output rows 2*pair and 2*pair+1 into `rgb` and writes their luma.
    fn luma_pair(
        &self,
        bgra: &[u8],
        sw: usize,
        pair: usize,
        yr: &mut [u8],
        rgb: &mut [Vec<i32>; 2],
        tmp: &mut [i32],
    ) {
        let dw = self.dst.0 as usize;
        for k in 0..2 {
            let row = &mut rgb[k][..dw * 3];
            self.resample_row(bgra, sw, pair * 2 + k, row, tmp);
            for (y, p) in yr[k * dw..(k + 1) * dw]
                .iter_mut()
                .zip(row.as_chunks::<3>().0.iter())
            {
                *y = y_of(p[0], p[1], p[2]);
            }
        }
    }

    /// One output row as R,G,B (0..255) per pixel.
    fn resample_row(&self, bgra: &[u8], sw: usize, oy: usize, out: &mut [i32], tmp: &mut [i32]) {
        let dw = self.dst.0 as usize;
        match (&self.x, &self.y) {
            (Some(ax), Some(ay)) => {
                // Vertical pass into a full-width row (8 fractional bits), then horizontal.
                let (y0, wy) = &ay.taps[oy];
                let mut taps = wy.iter().enumerate();
                if let Some((j, w)) = taps.next() {
                    let src = &bgra[(y0 + j) * sw * 4..(y0 + j + 1) * sw * 4];
                    // First tap stores instead of adding to zeroes.
                    for (t, px) in tmp
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(src.as_chunks::<4>().0.iter())
                    {
                        t[0] = px[2] as i32 * w;
                        t[1] = px[1] as i32 * w;
                        t[2] = px[0] as i32 * w;
                    }
                }
                for (j, w) in taps {
                    let src = &bgra[(y0 + j) * sw * 4..(y0 + j + 1) * sw * 4];
                    for (t, px) in tmp
                        .as_chunks_mut::<3>()
                        .0
                        .iter_mut()
                        .zip(src.as_chunks::<4>().0.iter())
                    {
                        t[0] += px[2] as i32 * w;
                        t[1] += px[1] as i32 * w;
                        t[2] += px[0] as i32 * w;
                    }
                }
                tmp.iter_mut().for_each(|t| *t = (*t + 32) >> 6);
                for (ox, (x0, wx)) in ax.taps.iter().enumerate() {
                    let mut s = [0i32; 3];
                    for (p, w) in tmp[x0 * 3..(x0 + wx.len()) * 3]
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(wx)
                    {
                        s[0] += p[0] * w;
                        s[1] += p[1] * w;
                        s[2] += p[2] * w;
                    }
                    for c in 0..3 {
                        out[ox * 3 + c] = (s[c] + (1 << 21)) >> 22;
                    }
                }
            }
            _ => {
                let src = &bgra[oy * sw * 4..(oy + 1) * sw * 4];
                for x in 0..dw {
                    out[x * 3] = src[x * 4 + 2] as i32;
                    out[x * 3 + 1] = src[x * 4 + 1] as i32;
                    out[x * 3 + 2] = src[x * 4] as i32;
                }
            }
        }
    }
}

/// Two BGRA rows (no scaling) to two luma rows and one chroma row.
#[inline(always)]
fn direct_pair(
    src: &[u8],
    row: usize,
    yr: &mut [u8],
    dw: usize,
    mut put: impl FnMut(usize, u8, u8),
) {
    let (r0, r1) = src.split_at(row);
    let (y0, y1) = yr.split_at_mut(dw);
    for (cx, ((a, b), (ya, yb))) in r0
        .as_chunks::<8>()
        .0
        .iter()
        .zip(r1.as_chunks::<8>().0.iter())
        .zip(
            y0.as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(y1.as_chunks_mut::<2>().0.iter_mut()),
        )
        .enumerate()
    {
        let (b0, g0, r0_) = (a[0] as i32, a[1] as i32, a[2] as i32);
        let (b1, g1, r1_) = (a[4] as i32, a[5] as i32, a[6] as i32);
        let (b2, g2, r2) = (b[0] as i32, b[1] as i32, b[2] as i32);
        let (b3, g3, r3) = (b[4] as i32, b[5] as i32, b[6] as i32);
        ya[0] = y_of(r0_, g0, b0);
        ya[1] = y_of(r1_, g1, b1);
        yb[0] = y_of(r2, g2, b2);
        yb[1] = y_of(r3, g3, b3);
        let (r, g, bl) = (
            (r0_ + r1_ + r2 + r3 + 2) >> 2,
            (g0 + g1 + g2 + g3 + 2) >> 2,
            (b0 + b1 + b2 + b3 + 2) >> 2,
        );
        put(cx, u_of(r, g, bl), v_of(r, g, bl));
    }
}

/// Each 2x2 block of the two resampled rows averaged into one chroma sample.
#[inline(always)]
fn chroma_pair(r0: &[i32], r1: &[i32], mut put: impl FnMut(usize, u8, u8)) {
    for (cx, (a, b)) in r0
        .as_chunks::<6>()
        .0
        .iter()
        .zip(r1.as_chunks::<6>().0.iter())
        .enumerate()
    {
        let r = (a[0] + a[3] + b[0] + b[3] + 2) >> 2;
        let g = (a[1] + a[4] + b[1] + b[4] + 2) >> 2;
        let bl = (a[2] + a[5] + b[2] + b[5] + 2) >> 2;
        put(cx, u_of(r, g, bl), v_of(r, g, bl));
    }
}

/// Runs `f` with this worker's reusable scratch.
///
/// Rayon hands each job its own `init` value; allocating the buffers there
/// cost a few hundred KB of fresh (and zeroed) memory per frame. The worker's
/// buffers are reused instead. The fallback keeps a re-entrant call (never
/// expected) correct rather than panicking.
fn with_scratch<R>(f: impl FnOnce((&mut [Vec<i32>; 2], &mut Vec<i32>)) -> R) -> R {
    SCRATCH.with(|slot| match slot.try_borrow_mut() {
        Ok(mut slot) => {
            let s = slot.get_or_insert_with(Scratch::default);
            let Scratch { rows, tmp } = s;
            f((rows, tmp))
        }
        Err(_) => {
            let mut one = Scratch::default();
            f((&mut one.rows, &mut one.tmp))
        }
    })
}

#[cfg(test)]
mod tests {
    /// The GPU compositor's NV12 must be what this converter would make.
    #[test]
    fn gpu_nv12_agrees_with_the_cpu_converter() {
        use ferrous_core::{Transform, VideoFrame};
        use ferrous_render::{GpuCompositor, Layer};
        let Ok(mut gpu) = GpuCompositor::new(96, 64) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut px = vec![0u8; 96 * 64 * 4];
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 96, i / 96);
            p.copy_from_slice(&[(x * 2) as u8, (y * 3) as u8, ((x ^ y) * 4) as u8, 255]);
        }
        let src = VideoFrame::new(96, 64, px);
        let out = gpu.compose_into(
            &[Layer {
                frame: &src,
                transform: Transform::default(),
                filters: &[],
            }],
            Vec::new(),
            true,
        );
        let conv = Converter::new((96, 64), (96, 64), YuvLayout::Nv12);
        let ready = conv.ready_made(&out).expect("same size, NV12 layout");
        let mut cpu = Vec::new();
        conv.convert(&out.data, &mut cpu);
        assert_eq!(ready.len(), cpu.len());
        let worst = ready
            .iter()
            .zip(&cpu)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(worst <= 3, "GPU and CPU NV12 differ by {worst}");
        // A scaled output, or another layout, isn't served from the GPU frame.
        assert!(Converter::new((96, 64), (48, 32), YuvLayout::Nv12)
            .ready_made(&out)
            .is_none());
        assert!(Converter::new((96, 64), (96, 64), YuvLayout::I420)
            .ready_made(&out)
            .is_none());
        // But the compositor's fused scale is: a frame with no CPU pixels whose NV12 is already
        // the converter's output size (P1-1) is used as it is.
        gpu.set_want_bgra(false);
        gpu.set_nv12_size(Some((48, 32)));
        let fused = gpu.compose_into(
            &[Layer {
                frame: &src,
                transform: Transform::default(),
                filters: &[],
            }],
            Vec::new(),
            true,
        );
        assert!(fused.data.is_empty());
        let scaled = Converter::new((96, 64), (48, 32), YuvLayout::Nv12);
        assert_eq!(
            scaled.ready_made(&fused).map(<[u8]>::len),
            Some(scaled.output_bytes())
        );
        // The same frame is not mistaken for a smaller output.
        assert!(Converter::new((96, 64), (32, 16), YuvLayout::Nv12)
            .ready_made(&fused)
            .is_none());
        // Nor for another aspect that happens to need the same number of bytes (32x48 here).
        assert!(Converter::new((96, 64), (32, 48), YuvLayout::Nv12)
            .ready_made(&fused)
            .is_none());
    }

    /// P1-1, "no double work": when the fused pass serves the output, the BGRA read-back and the CPU
    /// conversion must not also run. The pipeline counters are the proof.
    #[test]
    fn the_fused_scale_reads_no_bgra_back() {
        use ferrous_core::{Transform, VideoFrame};
        use ferrous_render::{GpuCompositor, Layer};
        let Ok(mut gpu) = GpuCompositor::new(96, 64) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let src = VideoFrame::solid(96, 64, [10, 20, 30, 255]);
        let layer = [Layer {
            frame: &src,
            transform: Transform::default(),
            filters: &[],
        }];
        // The pre-P1-1 path for a scaled output: BGRA comes back and the converter runs.
        let _ = gpu.compose_into(&layer, Vec::new(), false);
        let old = gpu.take_pipeline_counters();
        assert_eq!(old.bgra_readbacks, 1, "the whole picture was read back");
        assert_eq!(old.nv12_passes, 0, "no NV12 pass on the old path");
        // The fused path: one NV12 picture at the output size, no BGRA read-back, no CPU work.
        gpu.set_want_bgra(false);
        gpu.set_nv12_size(Some((48, 32)));
        gpu.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
        let frame = gpu.compose_into(&layer, Vec::new(), true);
        let fused = gpu.take_pipeline_counters();
        assert_eq!(fused.bgra_readbacks, 0, "no BGRA copy for the encoder");
        assert_eq!(fused.readbacks, 1, "only the NV12 pair comes back");
        assert_eq!(fused.nv12_passes, 2, "one luma and one chroma pass only");
        assert_eq!(fused.canvas_copies, 0, "no encoder slot to copy into");
        // And the converter takes that picture as it is: `convert` never runs for this frame.
        let out = Converter::new((96, 64), (48, 32), YuvLayout::Nv12);
        assert!(frame.data.is_empty());
        assert_eq!(
            out.ready_made(&frame).map(<[u8]>::len),
            Some(out.output_bytes())
        );
    }

    use super::*;

    /// The converter's original scalar formulation, kept as the reference the
    /// current (buffered, parallel) path must match byte for byte.
    mod reference {
        use super::{u_of, v_of, y_of, Axis, YuvLayout};

        fn resample_row(
            size: (usize, usize),
            x: &Option<Axis>,
            y: &Option<Axis>,
            bgra: &[u8],
            oy: usize,
            out: &mut [i32],
            tmp: &mut [i32],
        ) {
            let (sw, dw) = size;
            match (x, y) {
                (Some(ax), Some(ay)) => {
                    let (y0, wy) = &ay.taps[oy];
                    tmp.iter_mut().for_each(|t| *t = 0);
                    for (j, w) in wy.iter().enumerate() {
                        let src = &bgra[(y0 + j) * sw * 4..(y0 + j + 1) * sw * 4];
                        for (t, px) in tmp
                            .as_chunks_mut::<3>()
                            .0
                            .iter_mut()
                            .zip(src.as_chunks::<4>().0.iter())
                        {
                            t[0] += px[2] as i32 * w;
                            t[1] += px[1] as i32 * w;
                            t[2] += px[0] as i32 * w;
                        }
                    }
                    tmp.iter_mut().for_each(|t| *t = (*t + 32) >> 6);
                    for (ox, (x0, wx)) in ax.taps.iter().enumerate() {
                        let mut s = [0i32; 3];
                        for (p, w) in tmp[x0 * 3..(x0 + wx.len()) * 3]
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .zip(wx)
                        {
                            s[0] += p[0] * w;
                            s[1] += p[1] * w;
                            s[2] += p[2] * w;
                        }
                        for c in 0..3 {
                            out[ox * 3 + c] = (s[c] + (1 << 21)) >> 22;
                        }
                    }
                }
                _ => {
                    let src = &bgra[oy * sw * 4..(oy + 1) * sw * 4];
                    for x in 0..dw {
                        out[x * 3] = src[x * 4 + 2] as i32;
                        out[x * 3 + 1] = src[x * 4 + 1] as i32;
                        out[x * 3 + 2] = src[x * 4] as i32;
                    }
                }
            }
        }

        fn avg4(rgb: &[Vec<i32>; 2], cx: usize) -> (i32, i32, i32) {
            let mut s = [0i32; 3];
            for row in rgb {
                for dx in 0..2 {
                    let p = &row[(cx * 2 + dx) * 3..(cx * 2 + dx) * 3 + 3];
                    s[0] += p[0];
                    s[1] += p[1];
                    s[2] += p[2];
                }
            }
            ((s[0] + 2) >> 2, (s[1] + 2) >> 2, (s[2] + 2) >> 2)
        }

        /// One-shot BGRA to YUV conversion; destination is rounded to even dimensions.
        pub fn convert(
            src: (u32, u32),
            dst: (u32, u32),
            layout: YuvLayout,
            bgra: &[u8],
        ) -> Vec<u8> {
            let dst = ((dst.0 & !1).max(2), (dst.1 & !1).max(2));
            let same = src == dst;
            let x = (!same).then(|| Axis::new(src.0 as usize, dst.0 as usize));
            let y = (!same).then(|| Axis::new(src.1 as usize, dst.1 as usize));
            let sw = src.0 as usize;
            let (dw, dh) = (dst.0 as usize, dst.1 as usize);
            let (cw, ch) = (dw / 2, dh / 2);
            let mut out = vec![0u8; dw * dh + 2 * cw * ch];
            let (y_plane, chroma) = out.split_at_mut(dw * dh);

            if x.is_none() {
                let row = sw * 4;
                for pair in 0..dh / 2 {
                    let src = &bgra[pair * 2 * row..(pair * 2 + 2) * row];
                    let (r0, r1) = src.split_at(row);
                    let (ya, yb) = y_plane[pair * 2 * dw..(pair * 2 + 2) * dw].split_at_mut(dw);
                    let px = |r: &[u8], x: usize| {
                        (r[x * 4 + 2] as i32, r[x * 4 + 1] as i32, r[x * 4] as i32)
                    };
                    for p in 0..dw {
                        let (r, g, b) = px(r0, p);
                        ya[p] = y_of(r, g, b);
                        let (r, g, b) = px(r1, p);
                        yb[p] = y_of(r, g, b);
                    }
                    for cx in 0..cw {
                        let (mut sr, mut sg, mut sb) = (0i32, 0i32, 0i32);
                        for row in [r0, r1] {
                            for p in [cx * 2, cx * 2 + 1] {
                                let (r, g, b) = px(row, p);
                                sr += r;
                                sg += g;
                                sb += b;
                            }
                        }
                        let (r, g, b) = ((sr + 2) >> 2, (sg + 2) >> 2, (sb + 2) >> 2);
                        let (u, v) = (u_of(r, g, b), v_of(r, g, b));
                        match layout {
                            YuvLayout::Nv12 => {
                                chroma[pair * cw * 2 + cx * 2] = u;
                                chroma[pair * cw * 2 + cx * 2 + 1] = v;
                            }
                            YuvLayout::I420 => {
                                chroma[pair * cw + cx] = u;
                                chroma[cw * ch + pair * cw + cx] = v;
                            }
                        }
                    }
                }
                return out;
            }

            let mut rows = [vec![0i32; dw * 3], vec![0i32; dw * 3]];
            let mut tmp = vec![0i32; sw * 3];
            for pair in 0..dh / 2 {
                for k in 0..2 {
                    let row = &mut rows[k];
                    resample_row((sw, dw), &x, &y, bgra, pair * 2 + k, row, &mut tmp);
                    for (p, px) in y_plane[pair * 2 * dw + k * dw..]
                        .iter_mut()
                        .zip(row.as_chunks::<3>().0.iter())
                        .take(dw)
                    {
                        *p = y_of(px[0], px[1], px[2]);
                    }
                }
                for cx in 0..cw {
                    let (r, g, b) = avg4(&rows, cx);
                    let (u, v) = (u_of(r, g, b), v_of(r, g, b));
                    match layout {
                        YuvLayout::Nv12 => {
                            chroma[pair * cw * 2 + cx * 2] = u;
                            chroma[pair * cw * 2 + cx * 2 + 1] = v;
                        }
                        YuvLayout::I420 => {
                            chroma[pair * cw + cx] = u;
                            chroma[cw * ch + pair * cw + cx] = v;
                        }
                    }
                }
            }
            out
        }
    }

    /// The buffered path must be byte-identical to the original formulation,
    /// including odd sizes (which round the output down to even dimensions).
    #[test]
    fn convert_matches_original_formula() {
        for (src, dst) in [
            ((2u32, 2u32), (2u32, 2u32)),
            ((3, 5), (3, 5)),
            ((1919, 1079), (1919, 1079)),
            ((1919, 1079), (1918, 1078)),
            ((1919, 1079), (959, 539)),
            ((1920, 1080), (1280, 720)),
            ((2560, 1440), (1920, 1080)),
            ((320, 180), (640, 360)),
            ((96, 64), (48, 32)),
        ] {
            let src_px = (src.0 * src.1 * 4) as usize;
            let mut data = Vec::with_capacity(src_px);
            for i in 0..src.0 * src.1 {
                let (x, y) = (i % src.0, i / src.0);
                data.extend_from_slice(&[
                    (x * 37 + y * 11) as u8,
                    (x * 7 + y * 53) as u8,
                    ((x ^ y) * 29 + x) as u8,
                    255,
                ]);
            }
            for layout in [YuvLayout::Nv12, YuvLayout::I420] {
                let mut got = Vec::new();
                Converter::new(src, dst, layout).convert(&data, &mut got);
                let want = reference::convert(src, dst, layout, &data);
                assert_eq!(got.len(), want.len(), "{src:?} -> {dst:?} {layout:?}");
                assert_eq!(got, want, "{src:?} -> {dst:?} {layout:?}");
            }
        }
    }

    fn bgra(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                v.extend_from_slice(&[b, g, r, 255]);
            }
        }
        v
    }

    #[test]
    fn bt709_limited_range_reference_colours() {
        let c = Converter::new((2, 2), (2, 2), YuvLayout::I420);
        let mut out = Vec::new();
        for (rgb, yuv) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([255, 0, 0], [63, 102, 240]),
            ([0, 255, 0], [173, 42, 26]),
            ([0, 0, 255], [32, 240, 118]),
        ] {
            c.convert(&bgra(2, 2, |_, _| rgb), &mut out);
            let got = [out[0], out[4], out[5]];
            for i in 0..3 {
                assert!(
                    (got[i] as i32 - yuv[i]).abs() <= 1,
                    "{rgb:?}: {got:?} vs {yuv:?}"
                );
            }
        }
    }

    #[test]
    fn nv12_and_i420_carry_the_same_samples() {
        let src = bgra(64, 36, |x, y| {
            [(x * 4) as u8, (y * 7) as u8, ((x + y) * 3) as u8]
        });
        let (mut a, mut b) = (Vec::new(), Vec::new());
        Converter::new((64, 36), (64, 36), YuvLayout::Nv12).convert(&src, &mut a);
        Converter::new((64, 36), (64, 36), YuvLayout::I420).convert(&src, &mut b);
        assert_eq!(a.len(), frame_bytes(64, 36));
        assert_eq!(a[..64 * 36], b[..64 * 36]);
        let n = 32 * 18;
        for i in 0..n {
            assert_eq!(a[64 * 36 + i * 2], b[64 * 36 + i]);
            assert_eq!(a[64 * 36 + i * 2 + 1], b[64 * 36 + n + i]);
        }
    }

    #[test]
    fn downscale_averages_and_keeps_flat_areas_exact() {
        // A fine checkerboard averages to mid-grey when halved; flat stays flat.
        let src = bgra(128, 64, |x, y| {
            if (x + y) % 2 == 0 {
                [255, 255, 255]
            } else {
                [0, 0, 0]
            }
        });
        let c = Converter::new((128, 64), (64, 32), YuvLayout::I420);
        let mut out = Vec::new();
        c.convert(&src, &mut out);
        let mid = y_of(128, 128, 128) as i32;
        let worst = out[..64 * 32]
            .iter()
            .map(|v| (*v as i32 - mid).abs())
            .max()
            .unwrap();
        assert!(
            worst <= 3,
            "checkerboard should blur to grey, off by {worst}"
        );
        let flat = bgra(1920, 1080, |_, _| [200, 100, 50]);
        Converter::new((1920, 1080), (1280, 720), YuvLayout::Nv12).convert(&flat, &mut out);
        let y = y_of(200, 100, 50);
        assert!(out[..1280 * 720].iter().all(|v| *v == y));
    }
}
