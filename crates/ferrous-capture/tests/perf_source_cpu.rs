//! CPU cost of the source paths that run per frame (ignored; prints a table).
//!
//! These measure only the CPU half of a source: the decode/convert/copy work that happens before
//! the compositor uploads a texture. GPU copies and read-backs are measured elsewhere
//! (`docs/STREAM-PATH.md` 4.1) and are quoted, not repeated here, because they need a D3D device.
//!
//! Run with:
//!
//! ```text
//! cargo test -p ferrous-capture --release --test perf_source_cpu -- --ignored --nocapture --test-threads=1
//! ```

use std::time::Instant;

use ferrous_capture::{Source, TestPatternSource};
use ferrous_core::{nv12_to_bgra, VideoFrame};

fn stats(samples: &mut [f64]) -> (f64, f64) {
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let median = if n.is_multiple_of(2) {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    } else {
        samples[n / 2]
    };
    let idx = ((n as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    (median, samples[idx])
}

fn report(name: &str, (median, p95): (f64, f64)) {
    println!("perf\t{name}\tmedian_ms={median:.3}\tp95_ms={p95:.3}");
}

fn measure<F: FnMut()>(warmup: usize, iters: usize, mut f: F) -> (f64, f64) {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t = Instant::now();
        f();
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    stats(&mut samples)
}

const SIZES: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];

/// RGB pixels that look like a page with text and a photo: a gradient, hard edges and grain, so
/// the PNG's entropy and filter work resemble a real browser raster rather than a flat fill.
fn page_rgb(w: u32, h: u32) -> Vec<u8> {
    let mut data = vec![0u8; (w * h * 3) as usize];
    let mut seed = 0x9e37_79b9u32;
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = ((seed >> 27) as i32 - 16) / 3;
            let edge = if (x / 64 + y / 40) % 7 == 0 { 40 } else { 0 };
            let i = ((y * w + x) * 3) as usize;
            data[i] = (24 + (x * 200 / w) as i32 + edge + grain).clamp(0, 255) as u8;
            data[i + 1] = (40 + (y * 180 / h) as i32 - edge / 2 + grain).clamp(0, 255) as u8;
            data[i + 2] = (90 + ((x + y) * 120 / (w + h)) as i32 + edge).clamp(0, 255) as u8;
        }
    }
    data
}

fn png(w: u32, h: u32) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&page_rgb(w, h), w, h, image::ExtendedColorType::Rgb8)
        .expect("encode");
    out
}

/// Browser source: the screencast frame is a PNG; `decode_frame` runs `image::load_from_memory`
/// and then writes BGRA (RGB pages: one pass, alpha pages: an in-place channel swap).
#[test]
#[ignore]
fn bench_browser_png_decode() {
    for (w, h) in SIZES {
        let bytes = png(w, h);
        let decoded = measure(5, 30, || {
            let img = image::load_from_memory(&bytes).expect("decode");
            let mut data = vec![0u8; (w * h * 4) as usize];
            match img {
                image::DynamicImage::ImageRgb8(rgb) => {
                    for (src, dst) in rgb
                        .into_raw()
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(data.as_chunks_mut::<4>().0.iter_mut())
                    {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = 255;
                    }
                }
                other => {
                    data = other.into_rgba8().into_raw();
                }
            }
            std::hint::black_box(&data);
        });
        report(
            &format!("browser PNG decode {w}x{h} ({} KB)", bytes.len() / 1024),
            decoded,
        );
    }
}

/// The in-place RGBA->BGRA swap on a transparent page (same maths as `browser::rgba_to_bgra`).
#[test]
#[ignore]
fn bench_browser_channel_swap() {
    for (w, h) in SIZES {
        let len = (w * h * 4) as usize;
        let mut data = vec![7u8; len];
        let swap = measure(5, 30, || {
            for px in data.as_chunks_mut::<4>().0 {
                let v = u32::from_le_bytes(*px);
                *px = ((v & 0xFF00_FF00) | ((v & 0x00FF_0000) >> 16) | ((v & 0x0000_00FF) << 16))
                    .to_le_bytes();
            }
            std::hint::black_box(&data);
        });
        report(&format!("browser RGBA->BGRA swap {w}x{h}"), swap);
    }
}

/// Media/webcam/NV12 consumers that cannot take planes: `VideoFrame::to_bgra` on the CPU (a CPU
/// encoder, a CPU filter, the CPU compositor, a nested scene).
#[test]
#[ignore]
fn bench_nv12_to_bgra() {
    for (w, h) in SIZES {
        let nv12 = vec![128u8; (w * h * 3 / 2) as usize];
        let mut out = vec![0u8; (w * h * 4) as usize];
        let ms = measure(3, 20, || {
            nv12_to_bgra(&nv12, w as usize, h as usize, &mut out);
        });
        report(&format!("NV12->BGRA CPU {w}x{h}"), ms);
    }
}

/// The screenshot/readback shape: one row copy per row out of a mapped staging buffer. This is the
/// CPU half of the WGC `frame.buffer()` copy and of every D3D11 staging map. At these widths a BGRA
/// row is already 256-byte aligned, so the pitch equals the row: this is the best case.
#[test]
#[ignore]
fn bench_row_copy_out_of_staging() {
    for (w, h) in SIZES {
        let row = (w * 4) as usize;
        let pitch = row.div_ceil(256) * 256;
        let src = vec![3u8; pitch * h as usize];
        let mut dst = vec![0u8; row * h as usize];
        let ms = measure(3, 20, || {
            for (y, out) in dst.chunks_exact_mut(row).enumerate() {
                out.copy_from_slice(&src[y * pitch..y * pitch + row]);
            }
            std::hint::black_box(&dst);
        });
        report(&format!("BGRA row copy (staging) {w}x{h}"), ms);
    }
}

/// Test pattern: the first frame for a new size, i.e. a full regeneration (the cached path only
/// runs this when the sweep moved to a new pixel column).
#[test]
#[ignore]
fn bench_test_pattern_generation() {
    for (w, h) in SIZES {
        let construct = measure(3, 20, || {
            let mut s = TestPatternSource::new(w, h);
            std::hint::black_box(s.latest_frame());
        });
        report(
            &format!("test pattern constructor+frame {w}x{h}"),
            construct,
        );
        let mut s = TestPatternSource::new(w, h);
        let frame = measure(3, 20, || {
            std::hint::black_box(s.latest_frame());
        });
        report(&format!("test pattern latest_frame {w}x{h}"), frame);
    }
}

/// Text: a re-render triggered by the file watcher (`render_text`), no outline and a 3 px outline
/// (the outline is an O(pixels * r^2) max filter).
#[test]
#[ignore]
fn bench_text_render() {
    use ferrous_capture::text::{render_text, resolve_font, TextStyleConfig};
    let Some(path) = resolve_font("") else {
        println!("perf\ttext\tskipped (no system font)");
        return;
    };
    let font = fontdue::Font::from_bytes(
        std::fs::read(path).unwrap(),
        fontdue::FontSettings::default(),
    )
    .unwrap();
    let body = "Hello there, this is a live text overlay for the stream.\nSecond line 12345.";
    for outline in [0u32, 3] {
        let style = TextStyleConfig {
            size: 48.0,
            bgra: [255, 255, 255, 255],
            outline: ([0, 0, 0, 255], outline),
            background: [0; 4],
            align: ferrous_core::scene::TextAlign::Left,
            wrap_width: 640,
        };
        let ms = measure(5, 30, || {
            std::hint::black_box(render_text(&font, body, &style));
        });
        report(&format!("text render 640px wrap, outline {outline}px"), ms);
    }
}

/// The cheapest sources: cloning a static frame (a colour source, an image source, a cached test
/// pattern) is one atomic increment. The compositor uploads only when the buffer address changes.
#[test]
#[ignore]
fn bench_static_frame_clone() {
    let frame = VideoFrame::solid(1920, 1080, [10, 20, 30, 255]);
    let ms = measure(5, 1000, || {
        std::hint::black_box(frame.clone());
    });
    report("static BGRA frame clone 1080p", ms);
}
