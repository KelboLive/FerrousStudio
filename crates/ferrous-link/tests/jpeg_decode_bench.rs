//! Decode-cost benchmark and quality check for Link JPEG frames.
//!
//! The receiver decodes one whole JPEG per frame on worker threads, so the
//! per-frame decode time is the thing being measured. `bench_decode` is
//! `#[ignore]`d because it takes a while and prints a table.
//!
//! Current result (50 runs per size, best of three rounds, paired medians):
//! `zune-jpeg` is only ~10% faster than the libjpeg-turbo decoder Link uses,
//! with PSNR ~59.6 dB / SSIM 0.9999 between them. That is short of the 20%
//! needed to justify replacing a working decoder, so the production path is
//! unchanged; the measurements are kept here for the next attempt.
//!
//! Run it with:
//!     cargo test -p ferrous-link --test jpeg_decode_bench --release -- --ignored --nocapture

use std::time::Instant;

use ferrous_link::codec::JpegDecoder;
use ferrous_link::codec::JpegEncoder;

/// A deterministic NV12 picture with smooth gradients, fine grain and some hard
/// edges: closer to camera/game content than a flat colour, so the entropy,
/// IDCT and chroma-upsampling costs are all exercised.
fn photo_nv12(w: u32, h: u32) -> Vec<u8> {
    let (wu, hu) = (w as usize, h as usize);
    let mut nv12 = vec![0u8; wu * hu * 3 / 2];
    let mut seed = 0x1234_5678u32;
    for y in 0..hu {
        for x in 0..wu {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = (seed >> 27) as i32 - 16;
            let edge = if (x / 48 + y / 48) % 5 == 0 { 18 } else { 0 };
            let base = 24 + (x * 150 / wu) as i32 + (y * 50 / hu) as i32;
            nv12[y * wu + x] = (base + grain / 2 + edge).clamp(0, 255) as u8;
        }
    }
    let quarter = wu * hu / 4;
    for i in 0..quarter {
        let (cx, cy) = ((i % (wu / 2)) as f32, (i / (wu / 2)) as f32);
        let cb = 128.0 + 36.0 * (cx * 0.031).sin() + 10.0 * (cy * 0.017).cos();
        let cr = 128.0 + 30.0 * (cy * 0.023).cos() - 12.0 * (cx * 0.011).sin();
        nv12[wu * hu + i * 2] = cb.round().clamp(0.0, 255.0) as u8;
        nv12[wu * hu + i * 2 + 1] = cr.round().clamp(0.0, 255.0) as u8;
    }
    nv12
}

fn encode(nv12: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut enc = JpegEncoder::new().unwrap();
    let payload = enc.encode_jfif_nv12(w, h, nv12, 90, 0).unwrap();
    payload[16..].to_vec()
}

/// The production decoder: libjpeg-turbo into its pooled BGRA buffer. Copying
/// the pixels out happens outside the timed region.
fn current_decode(dec: &mut JpegDecoder, jpeg: &[u8], w: u32, h: u32) {
    dec.decode(jpeg, w, h).expect("current decode");
}

/// `zune-jpeg` with an explicit colorspace: `BGRA` writes the layout Link needs
/// directly (its conversion is scalar); `RGB` uses the SIMD conversion but then
/// needs an interleave to BGRA, measured as a second candidate.
fn zune_decode_as(jpeg: &[u8], out: &mut Vec<u8>, bgra: bool) -> (u32, u32) {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let cs = if bgra {
        ColorSpace::BGRA
    } else {
        ColorSpace::RGB
    };
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(cs);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    d.decode_headers().expect("zune headers");
    let info = d.info().expect("zune info");
    let size = d.output_buffer_size().expect("zune output size");
    out.resize(size, 0);
    d.decode_into(out).expect("zune decode");
    if !bgra {
        let px = out.len() / 3;
        let mut dst = vec![0u8; px * 4];
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(out.as_chunks::<3>().0)
        {
            *d = [s[2], s[1], s[0], 255];
        }
        *out = dst;
    }
    (info.width as u32, info.height as u32)
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sum = 0.0f64;
    let mut n = 0u64;
    for (x, y) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0.iter()) {
        for c in 0..3 {
            let d = x[c] as f64 - y[c] as f64;
            sum += d * d;
            n += 1;
        }
    }
    let mse = sum / n as f64;
    if mse == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (255.0f64 * 255.0 / mse).log10()
}

/// Mean SSIM over non-overlapping 8x8 windows of luma (BT.601 weights).
fn ssim(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    let luma = |p: &[u8], i: usize| {
        let px = &p[i * 4..][..3];
        0.299 * px[2] as f64 + 0.587 * px[1] as f64 + 0.114 * px[0] as f64
    };
    let c1 = (0.01f64 * 255.0).powi(2);
    let c2 = (0.03f64 * 255.0).powi(2);
    let mut total = 0.0;
    let mut windows = 0u64;
    let mut y = 0;
    while y + 8 <= h {
        let mut x = 0;
        while x + 8 <= w {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for j in y..y + 8 {
                for i in x..x + 8 {
                    let (va, vb) = (luma(a, j * w + i), luma(b, j * w + i));
                    sa += va;
                    sb += vb;
                    saa += va * va;
                    sbb += vb * vb;
                    sab += va * vb;
                }
            }
            let n = 64.0;
            let (ma, mb) = (sa / n, sb / n);
            let va = saa / n - ma * ma;
            let vb = sbb / n - mb * mb;
            let cov = sab / n - ma * mb;
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2))
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            windows += 1;
            x += 8;
        }
        y += 8;
    }
    total / windows as f64
}

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    samples[samples.len() / 2]
}

/// Pins the quality conclusion above on a known deterministic JPEG: the
/// candidate decoder must stay within decoder-rounding distance of the current
/// one (same dimensions, BGRA stride, opaque alpha). This is what guards a
/// future switch against a visibly different picture.
#[test]
fn zune_stays_visually_equal_to_the_current_decoder() {
    let (w, h) = (320u32, 180u32);
    let jpeg = encode(&photo_nv12(w, h), w, h);
    let current = JpegDecoder::new().unwrap().decode(&jpeg, w, h).unwrap();
    let mut zune = Vec::new();
    assert_eq!(zune_decode_as(&jpeg, &mut zune, true), (w, h));
    assert_eq!(zune.len(), (w * h * 4) as usize, "BGRA stride");
    assert!(zune.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    let p = psnr(current.data.as_slice(), &zune);
    let s = ssim(current.data.as_slice(), &zune, w as usize, h as usize);
    assert!(p >= 45.0, "PSNR {p:.2} dB");
    assert!(s >= 0.999, "SSIM {s:.6}");
}

/// Best of `ROUNDS` medians: the machine is shared, so the least-contended round
/// is the best estimate of the cost. Both decoders are timed alternately inside
/// one round, so the reported ratio cannot favour either one.
const ROUNDS: usize = 3;

#[test]
#[ignore = "prints a timing table; run with --ignored --nocapture in release"]
fn bench_decode() {
    println!(
        "\n{:>10}  {:>11}  {:>9}  {:>9}  {:>7}  {:>8}  {:>9}",
        "size", "current ms", "zune ms", "zuneRGB", "saved", "PSNR dB", "SSIM"
    );
    for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440)] {
        let nv12 = photo_nv12(w, h);
        let jpeg = encode(&nv12, w, h);
        let mut current = JpegDecoder::new().unwrap();
        let mut zune_buf = Vec::new();
        let mut rgb_buf = Vec::new();

        // Warm up caches, the decoder state and the output allocation.
        for _ in 0..5 {
            current_decode(&mut current, &jpeg, w, h);
            zune_decode_as(&jpeg, &mut zune_buf, true);
            zune_decode_as(&jpeg, &mut rgb_buf, false);
        }

        let mut c_samples = Vec::with_capacity(50);
        let mut z_samples = Vec::with_capacity(50);
        let mut r_samples = Vec::with_capacity(50);
        let mut best_c = f64::INFINITY;
        let mut best_z = f64::INFINITY;
        let mut best_r = f64::INFINITY;
        let mut paired_ratio = f64::NAN;
        for _ in 0..ROUNDS {
            c_samples.clear();
            z_samples.clear();
            r_samples.clear();
            let mut ratios = Vec::with_capacity(50);
            for _ in 0..50 {
                let t = Instant::now();
                current_decode(&mut current, &jpeg, w, h);
                let c_ms = t.elapsed().as_secs_f64() * 1000.0;
                c_samples.push(c_ms);

                let t = Instant::now();
                zune_decode_as(&jpeg, &mut zune_buf, true);
                let z_ms = t.elapsed().as_secs_f64() * 1000.0;
                z_samples.push(z_ms);
                ratios.push(c_ms / z_ms);

                let t = Instant::now();
                zune_decode_as(&jpeg, &mut rgb_buf, false);
                r_samples.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let c_med = median_ms(c_samples.clone());
            if c_med < best_c {
                best_c = c_med;
                best_z = median_ms(z_samples.clone());
                best_r = median_ms(r_samples.clone());
                paired_ratio = median_ms(ratios);
            }
        }

        let current_pixels = current.decode(&jpeg, w, h).unwrap().data.to_vec();
        zune_decode_as(&jpeg, &mut zune_buf, true);
        assert_eq!(zune_buf.len(), (w * h * 4) as usize);
        assert!(zune_buf.as_chunks::<4>().0.iter().all(|p| p[3] == 255));

        // Header parsing alone: how much of a frame is not pixel work.
        {
            let mut d = turbojpeg::Decompressor::new().unwrap();
            let t = Instant::now();
            for _ in 0..50 {
                let head = d.read_header(&jpeg).unwrap();
                assert_eq!((head.width, head.height), (w as usize, h as usize));
            }
            println!(
                "  (header parse {:.3} ms of the current path)",
                t.elapsed().as_secs_f64() * 1000.0 / 50.0
            );
        }

        println!(
            "{:>10}  {:>11.3}  {:>9.3}  {:>9.3}  {:>6.1}%  {:>8.2}  {:>9.6}",
            format!("{w}x{h}"),
            best_c,
            best_z,
            best_r,
            (1.0 - 1.0 / paired_ratio) * 100.0,
            psnr(&current_pixels, &zune_buf),
            ssim(&current_pixels, &zune_buf, w as usize, h as usize),
        );
    }
}
