//! Frame codecs. Video payloads start with
//! `[u64 timestamp_us][u32 width][u32 height]`, then codec data.

use ferrous_core::VideoFrame;
use rayon::prelude::*;

fn push_header(v: &mut Vec<u8>, ts: u64, w: u32, h: u32) {
    v.extend_from_slice(&ts.to_be_bytes());
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
}

pub(crate) fn header(ts: u64, w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(16);
    push_header(&mut v, ts, w, h);
    v
}

/// Header followed by a payload, in one allocation.
fn payload(ts: u64, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(16 + data.len());
    push_header(&mut v, ts, w, h);
    v.extend_from_slice(data);
    v
}

/// Largest picture a link will carry (about 8K at 4 bytes a pixel, with room to spare).
pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Byte size of a BGRA frame, or `None` for a zero side or one too big to
/// trust: sizes come off the network, so `w * h * 4` must not wrap or
/// ask for gigabytes.
pub fn frame_bytes(w: u32, h: u32) -> Option<usize> {
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    (n > 0 && n <= MAX_FRAME_BYTES).then_some(n)
}

pub fn parse_header(p: &[u8]) -> Option<(u64, u32, u32, &[u8])> {
    if p.len() < 16 {
        return None;
    }
    Some((
        u64::from_be_bytes(p[0..8].try_into().ok()?),
        u32::from_be_bytes(p[8..12].try_into().ok()?),
        u32::from_be_bytes(p[12..16].try_into().ok()?),
        &p[16..],
    ))
}

/// Downscales (bilinear-ish box) to `w x h` if needed.
pub fn scale(frame: &VideoFrame, w: u32, h: u32) -> VideoFrame {
    if (frame.width, frame.height) == (w, h) || w == 0 || h == 0 {
        return frame.clone();
    }
    let (sw, sh) = (frame.width as usize, frame.height as usize);
    let src = frame.data.as_slice();
    let mut out = vec![0u8; (w * h * 4) as usize];
    let (fx, fy) = (sw as f32 / w as f32, sh as f32 / h as f32);
    out.par_chunks_exact_mut(w as usize * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let sy0 = (y as f32 * fy) as usize;
            let sy1 = (((y + 1) as f32 * fy) as usize).clamp(sy0 + 1, sh);
            for x in 0..w as usize {
                let sx0 = (x as f32 * fx) as usize;
                let sx1 = (((x + 1) as f32 * fx) as usize).clamp(sx0 + 1, sw);
                let mut acc = [0u32; 4];
                let mut n = 0u32;
                // Sample at most a 4x4 grid inside the box: cheap and smooth enough.
                let stepy = ((sy1 - sy0) / 4).max(1);
                let stepx = ((sx1 - sx0) / 4).max(1);
                for sy in (sy0..sy1).step_by(stepy) {
                    for sx in (sx0..sx1).step_by(stepx) {
                        let i = (sy * sw + sx) * 4;
                        for c in 0..4 {
                            acc[c] += src[i + c] as u32;
                        }
                        n += 1;
                    }
                }
                for c in 0..4 {
                    row[x * 4 + c] = (acc[c] / n.max(1)) as u8;
                }
            }
        });
    VideoFrame::new(w, h, out)
}

/// JPEG frames, the way obs-teleport sends them: each frame is one complete
/// JPEG (libjpeg-turbo, SIMD) straight from BGRA with 4:2:0 chroma, as obs-teleport sends from OBS's
/// I420 output: about half the encode work and a third less data than full-resolution (4:4:4) chroma,
/// which is what lets 1440p60 keep up on a PC that is also running a game. Throughput comes from
/// encoding several frames at once on separate workers, not from splitting a frame.
pub struct JpegEncoder {
    c: turbojpeg::Compressor,
    quality: u8,
    subsamp: turbojpeg::Subsamp,
    /// Scratch for planar YCbCr (reused).
    planar: Vec<u8>,
    /// Scratch for the compressed JPEG, reused and sized to turbojpeg's worst case.
    jpeg: Vec<u8>,
}

impl JpegEncoder {
    pub fn new() -> anyhow::Result<Self> {
        Self::with_chroma(false)
    }

    /// `full_chroma`: 4:4:4 instead of 4:2:0.
    pub fn with_chroma(full_chroma: bool) -> anyhow::Result<Self> {
        let mut c = turbojpeg::Compressor::new()?;
        let subsamp = if full_chroma {
            turbojpeg::Subsamp::None
        } else {
            turbojpeg::Subsamp::Sub2x2
        };
        c.set_subsamp(subsamp)?;
        c.set_quality(90)?;
        Ok(Self {
            c,
            quality: 90,
            subsamp,
            planar: Vec::new(),
            jpeg: Vec::new(),
        })
    }

    /// Grows the compressed-output scratch to turbojpeg's worst case for this picture.
    fn reserve_jpeg(&mut self, w: usize, h: usize) -> anyhow::Result<()> {
        let need = self.c.buf_len(w, h)?;
        if self.jpeg.len() < need {
            self.jpeg.resize(need, 0);
        }
        Ok(())
    }

    /// Payload: header, then the JPEG.
    pub fn encode(&mut self, frame: &VideoFrame, quality: u8, ts: u64) -> anyhow::Result<Vec<u8>> {
        let q = quality.clamp(10, 100);
        if q != self.quality {
            self.c.set_quality(i32::from(q))?;
            self.quality = q;
        }
        let (w, h) = (frame.width as usize, frame.height as usize);
        self.c.set_subsamp(self.subsamp)?;
        self.reserve_jpeg(w, h)?;
        let image = turbojpeg::Image {
            pixels: frame.data.as_slice(),
            width: w,
            pitch: w * 4,
            height: h,
            format: turbojpeg::PixelFormat::BGRA,
        };
        // Compress straight into the reusable buffer: no turbojpeg-owned allocation
        // and no `to_vec` copy.
        let n = self.c.compress_to_slice(image, &mut self.jpeg)?;
        Ok(payload(ts, frame.width, frame.height, &self.jpeg[..n]))
    }
}

impl JpegEncoder {
    /// Compresses JPEG-ready YCbCr (BT.601 full range, NV12 layout: a Y plane, then Cb/Cr pairs at
    /// half size) without any colour conversion: the planes are only split into the planar form
    /// libjpeg-turbo takes. 4:2:0, like obs-teleport.
    pub fn encode_jfif_nv12(
        &mut self,
        w: u32,
        h: u32,
        nv12: &[u8],
        quality: u8,
        ts: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let (wu, hu) = (w as usize, h as usize);
        anyhow::ensure!(
            w.is_multiple_of(2) && h.is_multiple_of(2) && nv12.len() >= wu * hu * 3 / 2,
            "bad YCbCr frame"
        );
        let q = quality.clamp(10, 100);
        if q != self.quality {
            self.c.set_quality(i32::from(q))?;
            self.quality = q;
        }
        let (luma, chroma) = nv12.split_at(wu * hu);
        let quarter = wu * hu / 4;
        // The planar buffer is reused; `reserve` is a no-op once it is big enough.
        self.planar.clear();
        self.planar.reserve(wu * hu * 3 / 2);
        self.planar.extend_from_slice(luma);
        self.planar.extend(chroma[..quarter * 2].iter().step_by(2));
        self.planar
            .extend(chroma[..quarter * 2].iter().skip(1).step_by(2));
        self.c.set_subsamp(turbojpeg::Subsamp::Sub2x2)?;
        self.reserve_jpeg(wu, hu)?;
        let image = turbojpeg::YuvImage {
            pixels: self.planar.as_slice(),
            width: wu,
            align: 1,
            height: hu,
            subsamp: turbojpeg::Subsamp::Sub2x2,
        };
        let n = self.c.compress_yuv_to_slice(image, &mut self.jpeg)?;
        Ok(payload(ts, w, h, &self.jpeg[..n]))
    }

    /// Compresses JPEG-ready YCbCr **4:4:4** (BT.601 full range): a Y plane, then one interleaved
    /// Cb/Cr pair per pixel (`w * h * 3` bytes) — the GPU's full-chroma pass writes exactly this.
    /// Only the planar split is done here; no colour conversion and no subsampling.
    pub fn encode_jfif_i444(
        &mut self,
        w: u32,
        h: u32,
        i444: &[u8],
        quality: u8,
        ts: u64,
    ) -> anyhow::Result<Vec<u8>> {
        let (wu, hu) = (w as usize, h as usize);
        let n = wu * hu;
        anyhow::ensure!(n > 0 && i444.len() >= n * 3, "bad 4:4:4 YCbCr frame");
        let q = quality.clamp(10, 100);
        if q != self.quality {
            self.c.set_quality(i32::from(q))?;
            self.quality = q;
        }
        let (luma, chroma) = i444.split_at(n);
        // The planar buffer is reused; `reserve` is a no-op once it is big enough.
        self.planar.clear();
        self.planar.reserve(n * 3);
        self.planar.extend_from_slice(luma);
        self.planar.extend(chroma[..n * 2].iter().step_by(2));
        self.planar
            .extend(chroma[..n * 2].iter().skip(1).step_by(2));
        self.c.set_subsamp(turbojpeg::Subsamp::None)?;
        self.reserve_jpeg(wu, hu)?;
        let image = turbojpeg::YuvImage {
            pixels: self.planar.as_slice(),
            width: wu,
            align: 1,
            height: hu,
            subsamp: turbojpeg::Subsamp::None,
        };
        let n = self.c.compress_yuv_to_slice(image, &mut self.jpeg)?;
        Ok(payload(ts, w, h, &self.jpeg[..n]))
    }
}

/// Decodes whole-frame JPEGs into recycled BGRA buffers.
pub struct JpegDecoder {
    d: turbojpeg::Decompressor,
    pool: ferrous_core::FramePool,
}

impl JpegDecoder {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            d: turbojpeg::Decompressor::new()?,
            pool: ferrous_core::FramePool::default(),
        })
    }

    pub fn decode(&mut self, jpeg: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let size = frame_bytes(w, h)?;
        let head = self.d.read_header(jpeg).ok()?;
        if (head.width, head.height) != (w as usize, h as usize) {
            return None;
        }
        let (mut buf, _) = self.pool.take(size);
        let image = turbojpeg::Image {
            pixels: buf.as_mut_slice(),
            width: w as usize,
            pitch: w as usize * 4,
            height: h as usize,
            format: turbojpeg::PixelFormat::BGRA,
        };
        self.d.decompress(jpeg, image).ok()?;
        // `PixelFormat::BGRA` guarantees the padding byte is 0xFF, so the whole
        // frame is already opaque and needs no per-pixel scrub.
        let f = VideoFrame::new(w, h, buf);
        self.pool.track(&f);
        Some(f)
    }
}

pub use ferrous_core::nv12_to_bgra;

/// Lossless chunks: compressed independently so every core works on one.
const LOSSLESS_CHUNKS: usize = 16;

/// Lossless: XOR against the previous frame (static areas become zeros),
/// then LZ4, both in parallel chunks. Payload: header, `[u8 keyframe]`,
/// `[u32 chunk_count]`, then `[u32 len][lz4 block, size-prepended]` per chunk.
#[derive(Default)]
pub struct LosslessEncoder {
    prev: Option<VideoFrame>,
    since_key: u32,
    /// Per-chunk XOR delta and LZ4 output, reused every frame.
    scratch: Vec<ChunkScratch>,
    /// Size of each chunk's packed block in the frame being assembled.
    lens: Vec<usize>,
}

/// One chunk's reusable working buffers.
#[derive(Default)]
struct ChunkScratch {
    diff: Vec<u8>,
    packed: Vec<u8>,
}

/// Size-prepended LZ4 block, written into `out` (which keeps its capacity across
/// frames). Returns the block length, exactly what `compress_prepend_size`
/// produced.
fn lz4_block(input: &[u8], out: &mut Vec<u8>) -> usize {
    let need = 4 + lz4_flex::block::get_maximum_output_size(input.len());
    if out.len() < need {
        out.resize(need, 0);
    }
    out[..4].copy_from_slice(&(input.len() as u32).to_le_bytes());
    let n = lz4_flex::block::compress_into(input, &mut out[4..])
        .expect("output is sized by get_maximum_output_size");
    n + 4
}

fn chunk_len(total: usize) -> usize {
    total.div_ceil(LOSSLESS_CHUNKS).div_ceil(4) * 4
}

impl LosslessEncoder {
    /// `force_key` when a new receiver joins or one missed a delta.
    /// Returns the payload and whether it is a keyframe.
    pub fn encode(&mut self, frame: &VideoFrame, ts: u64, force_key: bool) -> (Vec<u8>, bool) {
        let key = force_key
            || self.since_key >= 120
            || self
                .prev
                .as_ref()
                .is_none_or(|p| (p.width, p.height) != (frame.width, frame.height));
        self.since_key = if key { 0 } else { self.since_key + 1 };
        let cur = frame.data.as_slice();
        let n = chunk_len(cur.len());
        let count = cur.len().div_ceil(n);
        let max_packed = 4 + lz4_flex::block::get_maximum_output_size(n);
        if self.scratch.len() < count {
            self.scratch.resize_with(count, ChunkScratch::default);
        }
        for s in &mut self.scratch[..count] {
            if s.diff.capacity() < n {
                s.diff.reserve(n - s.diff.len());
            }
            if s.packed.len() < max_packed {
                s.packed.resize(max_packed, 0);
            }
        }
        let mut lens = std::mem::take(&mut self.lens);
        lens.clear();
        {
            let prev = self.prev.as_ref();
            let scratch = &mut self.scratch[..count];
            match prev {
                Some(p) if !key => cur
                    .par_chunks(n)
                    .zip(p.data.par_chunks(n))
                    .zip(scratch.par_iter_mut())
                    .map(|((a, b), s)| {
                        // `resize` is a no-op when this chunk's size is unchanged,
                        // so a steady stream does not zero the buffer.
                        s.diff.resize(a.len(), 0);
                        for ((d, x), y) in s.diff.iter_mut().zip(a).zip(b) {
                            *d = x ^ y;
                        }
                        lz4_block(&s.diff, &mut s.packed)
                    })
                    .collect_into_vec(&mut lens),
                _ => cur
                    .par_chunks(n)
                    .zip(scratch.par_iter_mut())
                    .map(|(a, s)| lz4_block(a, &mut s.packed))
                    .collect_into_vec(&mut lens),
            }
        }
        self.prev = Some(frame.clone());
        let body = lens.iter().map(|l| l + 4).sum::<usize>();
        let mut v = header(ts, frame.width, frame.height);
        v.reserve(5 + body);
        v.push(key as u8);
        v.extend_from_slice(&(count as u32).to_be_bytes());
        for (s, &len) in self.scratch[..count].iter().zip(&lens) {
            v.extend_from_slice(&(len as u32).to_be_bytes());
            v.extend_from_slice(&s.packed[..len]);
        }
        self.lens = lens;
        (v, key)
    }
}

#[derive(Default)]
pub struct LosslessDecoder {
    prev: Option<VideoFrame>,
}

impl LosslessDecoder {
    pub fn decode(&mut self, data: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let total = frame_bytes(w, h)?;
        let n = chunk_len(total);
        let expected = total.div_ceil(n);
        let key = *data.first()? == 1;
        let count = u32::from_be_bytes(data.get(1..5)?.try_into().ok()?) as usize;
        // The count is the peer's word: check it before reserving anything.
        if count != expected {
            return None;
        }
        let mut off = 5usize;
        let mut blocks = Vec::with_capacity(count);
        for _ in 0..count {
            let len =
                u32::from_be_bytes(data.get(off..off.checked_add(4)?)?.try_into().ok()?) as usize;
            off += 4;
            blocks.push(data.get(off..off.checked_add(len)?)?);
            off = off.checked_add(len)?;
        }
        let prev = if key {
            None
        } else {
            Some(
                self.prev
                    .as_ref()
                    .filter(|p| (p.width, p.height) == (w, h))?
                    .clone(),
            )
        };
        let mut out = vec![0u8; total];
        let ok = out
            .par_chunks_mut(n)
            .zip(blocks.into_par_iter())
            .enumerate()
            .all(|(i, (dst, block))| {
                // The size prefix is untrusted too: it must match the chunk before LZ4 allocates it.
                if block
                    .get(..4)
                    .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize)
                    != Some(dst.len())
                {
                    return false;
                }
                let Ok(raw) = lz4_flex::decompress_size_prepended(block) else {
                    return false;
                };
                if raw.len() != dst.len() {
                    return false;
                }
                match &prev {
                    None => dst.copy_from_slice(&raw),
                    Some(p) => {
                        let base = &p.data[i * n..i * n + dst.len()];
                        for ((d, r), b) in dst.iter_mut().zip(&raw).zip(base) {
                            *d = r ^ b;
                        }
                    }
                }
                true
            });
        if !ok {
            return None;
        }
        let f = VideoFrame::new(w, h, out);
        self.prev = Some(f.clone());
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// JPEG straight from JFIF YCbCr decodes to the colour it describes.
    #[test]
    fn jpeg_from_ycbcr_planes_decodes_to_the_right_colour() {
        let (w, h) = (64u32, 32u32);
        // Pure blue in JFIF: Y 29, Cb 255, Cr 107.
        let mut nv12 = vec![29u8; (w * h) as usize];
        for _ in 0..(w * h / 4) {
            nv12.extend_from_slice(&[255, 107]);
        }
        let mut enc = JpegEncoder::new().unwrap();
        let payload = enc.encode_jfif_nv12(w, h, &nv12, 95, 0).unwrap();
        let mut dec = JpegDecoder::new().unwrap();
        let f = dec.decode(&payload[16..], w, h).unwrap();
        let px = &f.data[(16 * w as usize + 30) * 4..][..4];
        assert!(px[0] > 240 && px[1] < 15 && px[2] < 15, "BGRA {px:?}");
    }

    fn pattern(w: u32, h: u32, shift: u32) -> VideoFrame {
        let mut d = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                d[i] = ((x + shift) * 3) as u8;
                d[i + 1] = (y * 5) as u8;
                d[i + 2] = 128;
                d[i + 3] = if x < 10 { 0 } else { 255 }; // alpha must survive lossless
            }
        }
        VideoFrame::new(w, h, d)
    }

    #[test]
    fn jpeg_roundtrip_is_close() {
        let f = pattern(320, 180, 0);
        let enc = JpegEncoder::new().unwrap().encode(&f, 90, 42).unwrap();
        let (ts, w, h, rest) = parse_header(&enc).unwrap();
        assert_eq!((ts, w, h), (42, 320, 180));
        let d = JpegDecoder::new().unwrap().decode(rest, w, h).unwrap();
        assert!(
            d.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "decoded frames are opaque"
        );
        let err: f64 = f
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(d.data.as_chunks::<4>().0.iter())
            .map(|(a, b)| {
                (0..3)
                    .map(|c| (a[c] as f64 - b[c] as f64).abs())
                    .sum::<f64>()
            })
            .sum::<f64>()
            / (320.0 * 180.0 * 3.0);
        assert!(err < 4.0, "mean error {err}");
        assert!(
            enc.len() < f.byte_len() / 5,
            "compressed {} vs {}",
            enc.len(),
            f.byte_len()
        );
    }

    #[test]
    fn lossless_is_exact_and_deltas_are_small() {
        let mut e = LosslessEncoder::default();
        let mut d = LosslessDecoder::default();
        let a = pattern(256, 128, 0);
        let b = pattern(256, 128, 0); // identical: delta should be tiny
        let c = pattern(256, 128, 7);
        for (f, force) in [(&a, false), (&b, false), (&c, false)] {
            let (enc, _) = e.encode(f, 1, force);
            let (_, w, h, rest) = parse_header(&enc).unwrap();
            let out = d.decode(rest, w, h).unwrap();
            assert_eq!(out.data, f.data, "lossless roundtrip");
        }
        let key = e.encode(&a, 1, true).0.len();
        let same = e.encode(&a, 1, false).0.len();
        assert!(same * 20 < key, "static delta {same} vs keyframe {key}");
    }

    #[test]
    fn hostile_headers_are_refused_not_fatal() {
        // Zero, wrapping and absurd sizes; a chunk count of four billion; a lying LZ4 size prefix.
        let mut d = LosslessDecoder::default();
        let mut huge_count = vec![1u8];
        huge_count.extend_from_slice(&u32::MAX.to_be_bytes());
        for (w, h) in [
            (0, 0),
            (0, 10),
            (65535, 65535),
            (u32::MAX, u32::MAX),
            (100_000, 100_000),
        ] {
            assert!(d.decode(&huge_count, w, h).is_none(), "{w}x{h}");
            assert!(
                JpegDecoder::new()
                    .unwrap()
                    .decode(&[0xFF, 0xD8], w, h)
                    .is_none(),
                "{w}x{h}"
            );
        }
        assert!(
            d.decode(&huge_count, 64, 64).is_none(),
            "count must match the picture"
        );
        let n = chunk_len(64 * 64 * 4);
        let mut lying = vec![1u8];
        lying.extend_from_slice(&((64usize * 64 * 4).div_ceil(n) as u32).to_be_bytes());
        for _ in 0..(64usize * 64 * 4).div_ceil(n) {
            let mut blk = u32::MAX.to_le_bytes().to_vec(); // "decompresses to 4 GB"
            blk.extend_from_slice(&[0; 8]);
            lying.extend_from_slice(&(blk.len() as u32).to_be_bytes());
            lying.extend_from_slice(&blk);
        }
        assert!(d.decode(&lying, 64, 64).is_none());
    }

    #[test]
    fn frame_bytes_checks_sizes() {
        assert_eq!(frame_bytes(1920, 1080), Some(1920 * 1080 * 4));
        assert_eq!(frame_bytes(7680, 4320), Some(7680 * 4320 * 4));
        assert_eq!(frame_bytes(0, 5), None);
        assert_eq!(frame_bytes(65535, 65535), None);
        assert_eq!(frame_bytes(u32::MAX, u32::MAX), None);
    }

    #[test]
    fn scale_down() {
        let f = VideoFrame::solid(400, 200, [10, 20, 30, 255]);
        let s = scale(&f, 100, 50);
        assert_eq!((s.width, s.height), (100, 50));
        assert_eq!(&s.data[..4], &[10, 20, 30, 255]);
    }

    /// The pre-scratch lossless encoder, kept here so tests can prove the
    /// wire bytes did not change.
    #[derive(Default)]
    struct LegacyLossless {
        prev: Option<VideoFrame>,
        since_key: u32,
    }

    impl LegacyLossless {
        fn encode(&mut self, frame: &VideoFrame, ts: u64, force_key: bool) -> (Vec<u8>, bool) {
            let key = force_key
                || self.since_key >= 120
                || self
                    .prev
                    .as_ref()
                    .is_none_or(|p| (p.width, p.height) != (frame.width, frame.height));
            self.since_key = if key { 0 } else { self.since_key + 1 };
            let cur = frame.data.as_slice();
            let n = chunk_len(cur.len());
            let blocks: Vec<Vec<u8>> = match (&self.prev, key) {
                (Some(prev), false) => cur
                    .par_chunks(n)
                    .zip(prev.data.par_chunks(n))
                    .map(|(a, b)| {
                        let diff: Vec<u8> = a.iter().zip(b).map(|(x, y)| x ^ y).collect();
                        lz4_flex::compress_prepend_size(&diff)
                    })
                    .collect(),
                _ => cur
                    .par_chunks(n)
                    .map(lz4_flex::compress_prepend_size)
                    .collect(),
            };
            self.prev = Some(frame.clone());
            let mut v = header(ts, frame.width, frame.height);
            v.reserve(5 + blocks.iter().map(|b| b.len() + 4).sum::<usize>());
            v.push(key as u8);
            v.extend_from_slice(&(blocks.len() as u32).to_be_bytes());
            for b in blocks {
                v.extend_from_slice(&(b.len() as u32).to_be_bytes());
                v.extend_from_slice(&b);
            }
            (v, key)
        }
    }

    #[test]
    fn lossless_bytes_match_the_previous_encoder() {
        let mut new = LosslessEncoder::default();
        let mut old = LegacyLossless::default();
        // Tiny frames exercise a chunk count below LOSSLESS_CHUNKS; the larger
        // ones grow the scratch pool to the full count. Repeats force deltas,
        // and the size change forces a keyframe.
        let frames = [
            pattern(2, 2, 0),
            // 100 bytes split into 13 chunks: the last one is short.
            pattern(5, 5, 0),
            pattern(5, 5, 0),
            pattern(256, 128, 0),
            pattern(256, 128, 0),
            pattern(256, 128, 7),
            pattern(128, 64, 0),
            pattern(128, 64, 0),
            pattern(256, 128, 3),
        ];
        for (i, f) in frames.iter().enumerate() {
            for force in [false, true] {
                let (a, ka) = new.encode(f, 1000 + i as u64, force);
                let (b, kb) = old.encode(f, 1000 + i as u64, force);
                assert_eq!(ka, kb, "frame {i} force {force}");
                assert_eq!(a, b, "frame {i} force {force}");
            }
        }
    }

    fn legacy_jpeg(frame: &VideoFrame, quality: u8, ts: u64, full_chroma: bool) -> Vec<u8> {
        let mut c = turbojpeg::Compressor::new().unwrap();
        c.set_subsamp(if full_chroma {
            turbojpeg::Subsamp::None
        } else {
            turbojpeg::Subsamp::Sub2x2
        })
        .unwrap();
        c.set_quality(i32::from(quality)).unwrap();
        let image = turbojpeg::Image {
            pixels: frame.data.as_slice(),
            width: frame.width as usize,
            pitch: frame.width as usize * 4,
            height: frame.height as usize,
            format: turbojpeg::PixelFormat::BGRA,
        };
        let jpeg = c.compress_to_vec(image).unwrap();
        let mut v = header(ts, frame.width, frame.height);
        v.extend_from_slice(&jpeg);
        v
    }

    #[test]
    fn jpeg_bytes_match_the_previous_encoder() {
        let f = pattern(160, 90, 4);
        for full_chroma in [false, true] {
            let mut enc = JpegEncoder::with_chroma(full_chroma).unwrap();
            for quality in [90u8, 60] {
                let got = enc.encode(&f, quality, 77).unwrap();
                assert_eq!(
                    got,
                    legacy_jpeg(&f, quality, 77, full_chroma),
                    "4:4:4 {full_chroma} q{quality}"
                );
            }
        }
    }

    #[test]
    fn jpeg_nv12_bytes_match_the_previous_encoder() {
        let (w, h) = (64u32, 32u32);
        let f = pattern(w, h, 3);
        let conv = ferrous_output::convert::Converter::new(
            (w, h),
            (w, h),
            ferrous_output::convert::YuvLayout::Nv12,
        );
        let mut nv12 = Vec::new();
        conv.convert(&f.data, &mut nv12);
        let mut enc = JpegEncoder::new().unwrap();
        let got = enc.encode_jfif_nv12(w, h, &nv12, 80, 9).unwrap();
        // The old path, planar conversion included.
        let (wu, hu) = (w as usize, h as usize);
        let (luma, chroma) = nv12.split_at(wu * hu);
        let quarter = wu * hu / 4;
        let mut planar = Vec::new();
        planar.extend_from_slice(luma);
        planar.extend(chroma[..quarter * 2].iter().step_by(2));
        planar.extend(chroma[..quarter * 2].iter().skip(1).step_by(2));
        let mut c = turbojpeg::Compressor::new().unwrap();
        c.set_subsamp(turbojpeg::Subsamp::Sub2x2).unwrap();
        c.set_quality(80).unwrap();
        let image = turbojpeg::YuvImage {
            pixels: planar.as_slice(),
            width: wu,
            align: 1,
            height: hu,
            subsamp: turbojpeg::Subsamp::Sub2x2,
        };
        let jpeg = c.compress_yuv_to_vec(image).unwrap();
        let mut want = header(9, w, h);
        want.extend_from_slice(&jpeg);
        assert_eq!(got, want);
    }

    #[test]
    fn decoded_jpeg_is_opaque_without_a_scrub() {
        // The decoder writes BGRA directly, and turbojpeg guarantees the
        // fourth byte is 0xFF, which is what lets decode skip the alpha pass.
        let f = pattern(64, 64, 0);
        let enc = JpegEncoder::new().unwrap().encode(&f, 90, 0).unwrap();
        let (_, w, h, rest) = parse_header(&enc).unwrap();
        let d = JpegDecoder::new().unwrap().decode(rest, w, h).unwrap();
        assert!(d.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn nv12_round_trip_matches_the_encoder_converter() {
        let (w, h) = (64u32, 32u32);
        let f = pattern(w, h, 3);
        let conv = ferrous_output::convert::Converter::new(
            (w, h),
            (w, h),
            ferrous_output::convert::YuvLayout::Nv12,
        );
        let mut nv12 = Vec::new();
        conv.convert(&f.data, &mut nv12);
        let mut back = vec![0u8; (w * h * 4) as usize];
        nv12_to_bgra(&nv12, w as usize, h as usize, &mut back);
        // Chroma is shared by 2x2 pixels, so compare a smooth area's average.
        let err: f64 = f
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(back.as_chunks::<4>().0.iter())
            .skip(16 * w as usize)
            .map(|(a, b)| {
                (0..3)
                    .map(|c| (a[c] as f64 - b[c] as f64).abs())
                    .sum::<f64>()
            })
            .sum::<f64>()
            / ((w * h / 2) as f64 * 3.0);
        assert!(err < 6.0, "mean error {err}");
        let grey = VideoFrame::solid(w, h, [128, 128, 128, 255]);
        conv.convert(&grey.data, &mut nv12);
        nv12_to_bgra(&nv12, w as usize, h as usize, &mut back);
        assert!(
            back.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0].abs_diff(128) <= 1
                    && p[1].abs_diff(128) <= 1
                    && p[2].abs_diff(128) <= 1),
            "grey stays grey"
        );
    }
    /// L3: the GPU's 4:4:4 planes (Y, then one interleaved Cb/Cr pair per pixel) encode to the same
    /// picture as the BGRA 4:4:4 path: no colour shift, no subsampling surprise.
    #[test]
    fn encode_jfif_i444_matches_the_bgra_path() {
        let (w, h) = (64u32, 32u32);
        // A saturated, high-chroma pattern — the case 4:4:4 exists for.
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let c = if (x / 4 + y / 4) % 2 == 0 {
                    [0u8, 0, 255, 255] // red
                } else {
                    [255u8, 0, 0, 255] // blue
                };
                bgra.extend_from_slice(&c);
            }
        }
        let frame = VideoFrame::new(w, h, bgra.clone());

        // The same JFIF conversion the render pass performs, per pixel.
        let n = (w * h) as usize;
        let mut i444 = Vec::with_capacity(n * 3);
        for p in bgra.as_chunks::<4>().0 {
            let (b, g, r) = (p[0] as f32, p[1] as f32, p[2] as f32);
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            i444.push(y.round().clamp(0.0, 255.0) as u8);
        }
        for p in bgra.as_chunks::<4>().0 {
            let (b, g, r) = (p[0] as f32, p[1] as f32, p[2] as f32);
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            i444.push((128.0 + (b - y) / 1.772).round().clamp(0.0, 255.0) as u8);
            i444.push((128.0 + (r - y) / 1.402).round().clamp(0.0, 255.0) as u8);
        }

        let mut enc = JpegEncoder::new().expect("encoder");
        let gpu = enc.encode_jfif_i444(w, h, &i444, 95, 1).expect("i444");
        // The reference is the 4:4:4 BGRA path, not the default 4:2:0 encoder.
        let mut enc_cpu = JpegEncoder::with_chroma(true).expect("encoder");
        let cpu = enc_cpu.encode(&frame, 95, 2).expect("bgra");

        let mut dec = JpegDecoder::new().expect("decoder");
        let a = dec.decode(&gpu[16..], w, h).expect("decode gpu");
        let b = dec.decode(&cpu[16..], w, h).expect("decode cpu");
        let (mut sq, mut worst) = (0.0f64, 0i32);
        for (pa, pb) in a
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.data.as_chunks::<4>().0)
        {
            for c in 0..3 {
                let d = pa[c] as i32 - pb[c] as i32;
                sq += f64::from(d * d);
                worst = worst.max(d.abs());
            }
        }
        let mse = sq / (a.data.len() / 4 * 3) as f64;
        let psnr = 10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10();
        eprintln!("GPU 4:4:4 vs BGRA 4:4:4: PSNR {psnr:.2} dB, worst channel {worst}");
        assert!(psnr >= 40.0, "PSNR {psnr:.2} dB");
        assert!(worst <= 8, "worst channel difference {worst}");
    }
}
