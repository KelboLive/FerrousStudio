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

/// Byte size of an NV12 picture (`w * h` luma, then `w * h / 2` interleaved chroma), or `None` for an
/// odd/zero side or one too big. The odd check is not cosmetic: NV12 has one chroma pair per 2×2 block.
pub fn nv12_bytes(w: u32, h: u32) -> Option<usize> {
    if !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return None;
    }
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(3)? / 2;
    (n > 0 && n <= MAX_FRAME_BYTES).then_some(n)
}

/// Parses a frame header: timestamp, width, height, payload.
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
    /// Times either buffer had to be allocated since this encoder was created. The send path
    /// snapshots this across an idle release to report how many workers re-acquired (HUNT-RSS §13).
    scratch_allocs: u64,
}

impl JpegEncoder {
    /// Creates a 4:2:0 JPEG encoder.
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
            scratch_allocs: 0,
        })
    }

    /// Grows the compressed-output scratch to turbojpeg's worst case for this picture.
    fn reserve_jpeg(&mut self, w: usize, h: usize) -> anyhow::Result<()> {
        let need = self.c.buf_len(w, h)?;
        if self.jpeg.len() < need {
            self.jpeg.resize(need, 0);
            self.scratch_allocs += 1;
        }
        Ok(())
    }

    /// Prepares the JPEG-ready YCbCr scratch for a `need`-byte picture: `clear` keeps the
    /// allocation, so only a cold (or released) buffer allocates, and that is what the
    /// re-acquire counter counts.
    fn reserve_planar(&mut self, need: usize) {
        self.planar.clear();
        if self.planar.capacity() < need {
            self.planar.reserve(need);
            self.scratch_allocs += 1;
        }
    }

    /// Bytes the reusable encode buffers hold right now: the JPEG-ready YCbCr scratch plus the
    /// compressed-output scratch. This is the sender's static-Link scratch: **15.56 MB a worker at
    /// 1080p** (3.11 MB planar + 12.44 MB output, measured), so 218 MB on a 14-worker box, 387 at
    /// 1440p and 871 at 4K. The output half is turbojpeg's `tj3JPEGBufSize` guarantee of 6 bytes a
    /// pixel, not the 1.5 a compressed frame needs.
    pub fn scratch_bytes(&self) -> usize {
        self.planar.capacity() + self.jpeg.capacity()
    }

    /// Scratch allocations since this encoder was created. Read across a release to tell "the
    /// resume paid the allocation again" from "it reused what it had".
    pub fn fresh_scratch(&self) -> u64 {
        self.scratch_allocs
    }

    /// Drops both reusable buffers and returns the bytes freed. **Between two encodes** only: the
    /// buffers are this encoder's working memory, never shared with a consumer.
    ///
    /// This replaces the `Vec`s instead of calling `clear`: `clear` keeps the capacity, which is
    /// exactly the 87-348 MB a static Link was holding. The next encode re-allocates (`reserve`);
    /// that allocation is the only cost of the release.
    pub fn release_scratch(&mut self) -> usize {
        let bytes = self.scratch_bytes();
        self.planar = Vec::new();
        self.jpeg = Vec::new();
        bytes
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
        // The planar buffer is reused; only a cold (or released) one allocates.
        self.reserve_planar(wu * hu * 3 / 2);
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
        // The planar buffer is reused; only a cold (or released) one allocates.
        self.reserve_planar(n * 3);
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
    /// Scratch for the NV12 output: libjpeg-turbo writes YCbCr **planar** (I420), so the planes land
    /// here and the chroma is interleaved into the frame's NV12 buffer. Allocated on the first
    /// [`JpegDecoder::decode_nv12`] call and reused after that, so a BGRA-only link never pays for it.
    planar: Vec<u8>,
    /// Pictures [`Self::pool`] had to allocate (rather than recycle). The receive path reads the
    /// delta across an idle release to report how many were re-acquired.
    fresh_frames: u64,
}

impl JpegDecoder {
    /// Creates a JPEG decoder.
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            d: turbojpeg::Decompressor::new()?,
            pool: ferrous_core::FramePool::default(),
            planar: Vec::new(),
            fresh_frames: 0,
        })
    }

    /// Decodes one JPEG into a frame of `w` x `h`.
    pub fn decode(&mut self, jpeg: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let size = frame_bytes(w, h)?;
        let head = self.d.read_header(jpeg).ok()?;
        if (head.width, head.height) != (w as usize, h as usize) {
            return None;
        }
        let (mut buf, fresh) = self.pool.take(size);
        if fresh {
            self.fresh_frames += 1;
        }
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

    /// The same picture as [`JpegDecoder::decode`], as **NV12 planes** instead of BGRA.
    ///
    /// libjpeg-turbo skips the chroma upsampling and the colour conversion (12–17 % of the decode at
    /// 1080p, measured), and a frame the timeline holds is 1.5 bytes a pixel instead of 4 (3.1 MB
    /// instead of 8.3 MB at 1080p). The planes are **the JPEG's own YCbCr — BT.601 full range, the
    /// JFIF convention** — which is why the returned frame is marked [`VideoFrame::nv12_jfif`]: a
    /// consumer must convert with *that* matrix, not the BT.709 limited range of the video codecs
    /// (`ferrous_core::nv12_to_bgra`, and the compositor's NV12 ingest shader, are BT.709). Nothing
    /// in the product asks for this yet, so BGRA stays the default; see `LinkReceiver::set_nv12_decode`.
    ///
    /// `None` when the picture is not 4:2:0, is not the announced size, or does not decode: the
    /// caller falls back to [`JpegDecoder::decode`], so a 4:4:4 link keeps working unchanged.
    pub fn decode_nv12(&mut self, jpeg: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let size = nv12_bytes(w, h)?;
        let head = self.d.read_header(jpeg).ok()?;
        if (head.width, head.height) != (w as usize, h as usize)
            || head.subsamp != turbojpeg::Subsamp::Sub2x2
        {
            return None;
        }
        // libjpeg-turbo has no NV12 output: it writes Y, then Cb, then Cr. Decode into the reusable
        // planar scratch and interleave the chroma into the frame's NV12 buffer — the luma plane is
        // already in the right place, so only the chroma is re-arranged (1 Cb/Cr pair per 2x2 block).
        if self.planar.len() < size {
            self.planar.resize(size, 0);
        }
        let image = turbojpeg::YuvImage {
            pixels: &mut self.planar[..size],
            width: w as usize,
            align: 1,
            height: h as usize,
            subsamp: turbojpeg::Subsamp::Sub2x2,
        };
        self.d.decompress_to_yuv(jpeg, image).ok()?;
        let (mut buf, fresh) = self.pool.take(size);
        if fresh {
            self.fresh_frames += 1;
        }
        let n = (w as usize) * (h as usize);
        buf[..n].copy_from_slice(&self.planar[..n]);
        let (cb, cr) = self.planar[n..size].split_at(n / 4);
        for ((pair, c), r) in buf[n..].as_chunks_mut::<2>().0.iter_mut().zip(cb).zip(cr) {
            pair[0] = *c;
            pair[1] = *r;
        }
        let mut f = VideoFrame::from_nv12(w, h, std::sync::Arc::new(buf));
        f.nv12_jfif = true;
        self.pool.track_buffer(f.identity());
        Some(f)
    }

    /// Pictures this worker's pool currently holds, and their bytes (frame lengths).
    pub fn pooled_frames(&self) -> (usize, usize) {
        (self.pool.retained_buffers(), self.pool.retained_bytes())
    }

    /// Pictures the pool has had to allocate since this decoder was created. The receive path
    /// snapshots this across an idle release to report how many were re-acquired.
    pub fn fresh_frames(&self) -> u64 {
        self.fresh_frames
    }

    /// Releases the idle decode target. Returns `(pictures, bytes, scratch_bytes)`:
    /// `pictures`/`bytes` are the pooled frames only this pool kept alive; `scratch_bytes` is the
    /// NV12 planar working buffer, which is never shared with a consumer. Between two decodes
    /// (which is where the worker calls this) both are safe to drop; the next decode re-allocates.
    pub fn release_pooled_frames(&mut self) -> (usize, usize, usize) {
        let scratch = self.planar.capacity();
        self.planar = Vec::new();
        let (pictures, bytes) = self.pool.clear();
        (pictures, bytes, scratch)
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
    /// Chunk buffers allocated since this encoder was created (HUNT-RSS §13: the resume metric).
    scratch_allocs: u64,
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

/// Whether a lossless **payload** (after the 16-byte frame header, i.e. what [`parse_header`] returns
/// as `data`) starts a new chain rather than a delta against the previous picture.
///
/// The receive-side idle gate needs this without decoding: a delta that follows a picture it never
/// decoded cannot be applied, so the gate stays shut until this says `true` (C5(b)).
pub fn lossless_is_key(payload: &[u8]) -> bool {
    payload.first() == Some(&1)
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
        let mut allocs = 0u64;
        for s in &mut self.scratch[..count] {
            if s.diff.capacity() < n {
                s.diff.reserve(n - s.diff.len());
                allocs += 1;
            }
            if s.packed.len() < max_packed {
                s.packed.resize(max_packed, 0);
                allocs += 1;
            }
        }
        self.scratch_allocs += allocs;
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

    /// Bytes of scratch this encoder **owns**: the per-chunk XOR/LZ4 buffers and the lens table,
    /// plus the previous picture only when this encoder is its last holder. `prev` is a clone of a
    /// frame the engine may still hold (a static scene re-sends the same composed `Arc`), so an
    /// `Arc` that is still shared frees nothing when dropped and is not counted.
    pub fn scratch_bytes(&self) -> usize {
        let chunks: usize = self
            .scratch
            .iter()
            .map(|s| s.diff.capacity() + s.packed.capacity())
            .sum();
        let prev = self
            .prev
            .as_ref()
            .filter(|p| std::sync::Arc::strong_count(&p.data) == 1)
            .map_or(0, |p| p.data.capacity());
        chunks + prev + self.lens.capacity() * std::mem::size_of::<usize>()
    }

    /// Chunk allocations since this encoder was created; the send path snapshots it across a
    /// release to report the re-acquire.
    pub fn fresh_scratch(&self) -> u64 {
        self.scratch_allocs
    }

    /// Drops the chunk scratch and the reference picture, and returns `(buffers, bytes)`. Only
    /// between frames: this thread owns all of it.
    ///
    /// Dropping `prev` costs one keyframe, not a wrong picture: `encode`'s own rule is
    /// `prev.is_none_or(shape changed)`, so the next frame is a key by construction, and the
    /// receiver's idle gate is already asking for one after a pause.
    pub fn release_scratch(&mut self) -> (usize, usize) {
        let mut buffers = 0;
        let mut bytes = 0;
        if let Some(p) = self.prev.take() {
            buffers += 1;
            if std::sync::Arc::strong_count(&p.data) == 1 {
                bytes += p.data.capacity();
            }
        }
        for s in std::mem::take(&mut self.scratch) {
            if s.diff.capacity() > 0 {
                buffers += 1;
                bytes += s.diff.capacity();
            }
            if s.packed.capacity() > 0 {
                buffers += 1;
                bytes += s.packed.capacity();
            }
        }
        bytes += self.lens.capacity() * std::mem::size_of::<usize>();
        self.lens = Vec::new();
        (buffers, bytes)
    }
}

/// Lossless decode: LZ4 straight into one reused picture buffer.
///
/// The previous version allocated a zeroed `Vec` for the picture per frame, plus one `Vec` per chunk
/// inside `decompress_size_prepended` (16 at 1080p) and copied each of them into the picture, plus a
/// clone of the reference frame while it was being read. This keeps two buffers for the whole
/// session — the reference picture and the decompress target — and swaps them per frame, so the only
/// allocation left is the picture handed to the caller.
#[derive(Default)]
pub struct LosslessDecoder {
    /// The reference picture a delta is XORed against: `(w, h, pixels)`.
    prev: Option<(u32, u32, Vec<u8>)>,
    /// Decompress target, grown to the largest frame seen and **never shrunk** (a link that alternates
    /// sizes therefore still stops allocating at the largest one).
    buf: Vec<u8>,
}

impl LosslessDecoder {
    /// Bytes the session's decompress scratch can hold: the larger of the two buffers it swaps
    /// between. Nothing on the wire depends on it; the tests use it to prove the reuse.
    pub fn scratch_capacity(&self) -> usize {
        self.buf
            .capacity()
            .max(self.prev.as_ref().map_or(0, |(_, _, px)| px.capacity()))
    }

    /// Releases both working buffers while nothing is being decoded. Returns `(buffers, bytes)`.
    ///
    /// This is a **working pair**, not a pool: it must only be called between decodes (the worker's
    /// release token is handled there), never while `decode` holds it. Dropping `prev` is safe
    /// because the next picture after an idle pause is a keyframe (`IdleGate` asks the sender for
    /// one); until it arrives the gate skips deltas, exactly as it already did without this.
    pub fn release_scratch(&mut self) -> (usize, usize) {
        let mut buffers = 0;
        let mut bytes = 0;
        if let Some((_, _, px)) = self.prev.take() {
            buffers += 1;
            bytes += px.capacity();
        }
        if self.buf.capacity() > 0 {
            buffers += 1;
            bytes += self.buf.capacity();
            self.buf = Vec::new();
        }
        (buffers, bytes)
    }

    /// The picture, or `None` when it could not be read. After that every delta is refused as well,
    /// until a keyframe: it describes the change from a picture this side does not have.
    pub fn decode(&mut self, data: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let picture = self.decode_onto_last(data, w, h);
        if picture.is_none() {
            self.prev = None;
        }
        picture
    }

    fn decode_onto_last(&mut self, data: &[u8], w: u32, h: u32) -> Option<VideoFrame> {
        let total = frame_bytes(w, h)?;
        let n = chunk_len(total);
        let expected = total.div_ceil(n);
        let key = lossless_is_key(data);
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
        // A delta's reference must be the same picture shape; anything else is a broken chain.
        let reference: Option<&[u8]> = if key {
            None
        } else {
            match self.prev.as_ref() {
                Some((pw, ph, px)) if (*pw, *ph) == (w, h) => Some(px),
                _ => return None,
            }
        };
        // Reused target: `resize` only ever grows it, so a steady stream decompresses into memory the
        // session already owns. Drop the borrow before the swap below.
        if self.buf.len() < total {
            self.buf.resize(total, 0);
        }
        let ok = {
            let dst = &mut self.buf[..total];
            dst.par_chunks_mut(n)
                .zip(blocks.into_par_iter())
                .enumerate()
                .all(|(i, (dst, block))| {
                    // The size prefix is untrusted too: it must match the chunk before LZ4 writes
                    // anything into it.
                    if block
                        .get(..4)
                        .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize)
                        != Some(dst.len())
                    {
                        return false;
                    }
                    // Decompress straight into the picture: the per-chunk `Vec` (and the copy that
                    // moved it into the picture) is gone.
                    match lz4_flex::block::decompress_into(&block[4..], dst) {
                        Ok(n) if n == dst.len() => {}
                        _ => return false,
                    }
                    if let Some(base) = reference {
                        let base = &base[i * n..i * n + dst.len()];
                        for (d, b) in dst.iter_mut().zip(base) {
                            *d ^= b;
                        }
                    }
                    true
                })
        };
        if !ok {
            return None;
        }
        // The frame the caller owns is the one copy left; the decompressed picture becomes the next
        // delta's reference, and the reference it replaces becomes the next decompress target. No
        // allocation once the picture size stops changing.
        let out = VideoFrame::new(w, h, self.buf[..total].to_vec());
        let recycled = self.prev.take().map_or_else(Vec::new, |(_, _, px)| px);
        let mut pixels = std::mem::replace(&mut self.buf, recycled);
        pixels.truncate(total);
        self.prev = Some((w, h, pixels));
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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

    /// A picture that cannot be read ends the chain: the next delta is refused instead of being shown
    /// on top of the wrong picture.
    #[test]
    fn a_damaged_lossless_picture_is_not_built_upon() {
        let mut enc = LosslessEncoder::default();
        let mut dec = LosslessDecoder::default();
        let mut sent = (0..5).map(|i| {
            let f = pattern(64, 32, i);
            (enc.encode(&f, 1, i == 0 || i == 4).0, f)
        });
        let mut next = || sent.next().unwrap();
        let (first, f) = next();
        assert_eq!(dec.decode(&first[16..], 64, 32).unwrap().data, f.data);
        let (mut damaged, _) = next();
        let n = damaged.len();
        damaged.truncate(n - 3);
        assert!(dec.decode(&damaged[16..], 64, 32).is_none());
        for _ in 0..2 {
            assert!(dec.decode(&next().0[16..], 64, 32).is_none());
        }
        let (key, f) = next();
        assert_eq!(dec.decode(&key[16..], 64, 32).unwrap().data, f.data);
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

    /// C6: the decoder decompresses into one reused buffer. A frame must round-trip byte-exactly
    /// through it — keyframes and deltas, several times, so the buffer is reused, not freshly
    /// allocated, and so nothing from the previous picture leaks into the next one.
    #[test]
    fn lossless_roundtrips_byte_identically_through_the_reused_buffer() {
        let mut e = LosslessEncoder::default();
        let mut d = LosslessDecoder::default();
        let frames = [
            pattern(256, 128, 0),
            pattern(256, 128, 0), // identical: a delta that decompresses to zeros
            pattern(256, 128, 5),
            pattern(256, 128, 5), // static: the smallest delta there is
            pattern(256, 128, 11),
        ];
        let mut seen = 0usize;
        for (i, f) in frames.iter().enumerate() {
            let (enc, key) = e.encode(f, 10 + i as u64, i == 0);
            let (_, w, h, rest) = parse_header(&enc).unwrap();
            let out = d.decode(rest, w, h).expect("decode");
            assert_eq!(
                out.data, f.data,
                "frame {i} (keyframe {key}) is byte-identical"
            );
            seen = out.data.len();
        }
        assert_eq!(seen, (256 * 128 * 4) as usize);
        // The same decoder, a fresh keyframe chain: still exact (no stale reference).
        let (enc, _) = e.encode(&frames[0], 99, true);
        let (_, w, h, rest) = parse_header(&enc).unwrap();
        assert_eq!(d.decode(rest, w, h).unwrap().data, frames[0].data);
    }

    /// C6: the reused buffer grows to the largest frame seen and is not given back when a smaller
    /// frame arrives (that is the whole point — a size-flapping link must stop allocating).
    #[test]
    fn the_decode_buffer_grows_and_never_shrinks_below_the_largest_frame() {
        let mut e = LosslessEncoder::default();
        let mut d = LosslessDecoder::default();
        let big = pattern(256, 128, 0);
        let big_bytes = 256 * 128 * 4;
        assert_eq!(
            d.scratch_capacity(),
            0,
            "nothing allocated before the first frame"
        );
        let (enc, _) = e.encode(&big, 1, true);
        assert_eq!(d.decode(&enc[16..], 256, 128).unwrap().data, big.data);
        let grown = d.scratch_capacity();
        assert!(
            grown >= big_bytes,
            "scratch grew to {grown} for {big_bytes}"
        );

        // A much smaller frame decodes correctly *and* leaves the big buffer in place.
        let small = pattern(16, 16, 4);
        let (enc, _) = e.encode(&small, 2, true);
        assert_eq!(d.decode(&enc[16..], 16, 16).unwrap().data, small.data);
        assert_eq!(d.scratch_capacity(), grown, "the buffer is not shrunk");

        // And back up: the largest frame fits in the capacity it already has (no new allocation).
        let (enc, _) = e.encode(&big, 3, true);
        assert_eq!(d.decode(&enc[16..], 256, 128).unwrap().data, big.data);
        assert_eq!(d.scratch_capacity(), grown, "still the same buffer");

        // Several frames at a steady size do not allocate again either.
        for i in 0..8 {
            let f = pattern(256, 128, i);
            let (enc, _) = e.encode(&f, 10 + i as u64, false);
            assert_eq!(d.decode(&enc[16..], 256, 128).unwrap().data, f.data);
            assert_eq!(d.scratch_capacity(), grown, "frame {i}");
        }
    }

    /// The JPEG encoder and decoder reuse scratch (`planar`, `jpeg`, the frame pool). Interleaving a
    /// larger picture must not change the bytes of a smaller one encoded afterwards.
    #[test]
    fn jpeg_scratch_reuse_does_not_change_the_bytes() {
        let mut enc = JpegEncoder::new().unwrap();
        let a = pattern(160, 90, 0);
        let big = pattern(320, 180, 3);
        let first = enc.encode(&a, 90, 7).unwrap();
        let big_jpeg = enc.encode(&big, 90, 8).unwrap(); // grows the scratch buffers
        let again = enc.encode(&a, 90, 7).unwrap();
        assert_eq!(first, again, "the reused scratch leaks nothing");

        let mut dec = JpegDecoder::new().unwrap();
        let d1 = dec.decode(&first[16..], 160, 90).unwrap();
        let _ = dec.decode(&big_jpeg[16..], 320, 180).unwrap();
        let d2 = dec.decode(&first[16..], 160, 90).unwrap();
        assert_eq!(d1.data, d2.data, "the pooled frame carries nothing over");

        // 4:4:4 uses the same scratch through a different planar size.
        let mut full = JpegEncoder::with_chroma(true).unwrap();
        let one = full.encode(&a, 90, 7).unwrap();
        let _ = full.encode(&pattern(200, 120, 1), 90, 8).unwrap();
        assert_eq!(one, full.encode(&a, 90, 7).unwrap());
    }

    /// The NV12 output is the same picture as the BGRA one: the planes are the JPEG's own YCbCr, so
    /// converting them with the JFIF matrix (BT.601, full range) reproduces the BGRA decode to within
    /// rounding, and the frame carries 1.5 bytes a pixel instead of 4.
    #[test]
    fn the_nv12_decode_is_the_same_picture_without_the_colour_conversion() {
        let (w, h) = (160u32, 90u32);
        // A smooth picture: the two paths upsample chroma differently (libjpeg-turbo's fancy
        // upsampler for BGRA, nearest 2x2 for the planes), which only shows at hard chroma edges —
        // that is a property of 4:2:0, not of the planes, so the colour check uses smooth content.
        let mut d = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                d.extend_from_slice(&[
                    (x * 255 / w) as u8,
                    (y * 255 / h) as u8,
                    ((x + y) * 255 / (w + h)) as u8,
                    255,
                ]);
            }
        }
        let f = VideoFrame::new(w, h, d);
        let payload = JpegEncoder::new().unwrap().encode(&f, 90, 3).unwrap();
        let jpeg = &payload[16..];

        let mut dec = JpegDecoder::new().unwrap();
        let bgra = dec.decode(jpeg, w, h).expect("BGRA decode");
        let nv12 = dec.decode_nv12(jpeg, w, h).expect("NV12 decode");
        assert!(nv12.data.is_empty(), "an NV12 frame carries no BGRA");
        let planes = nv12.src_nv12.as_ref().expect("planes");
        assert_eq!(planes.len(), (w * h * 3 / 2) as usize);
        assert!(
            nv12.nv12_jfif,
            "the planes are JPEG's YCbCr, not video NV12"
        );
        assert_eq!((nv12.width, nv12.height), (w, h));

        // The JFIF matrix (what a JPEG-aware consumer must use), applied here as the reference.
        // Note the two paths upsample chroma differently (libjpeg-turbo's fancy upsampler for BGRA,
        // nearest 2x2 for the planes — the same thing the compositor's shader does), so the check is
        // picture-level: a small mean, and few pixels far off.
        let (y, uv) = planes.split_at((w * h) as usize);
        let (mut sum, mut far, mut n) = (0i64, 0usize, 0usize);
        for row in 0..h as usize {
            for col in 0..w as usize {
                let luma = f32::from(y[row * w as usize + col]);
                let ci = (row / 2) * w as usize + (col / 2) * 2;
                let cb = f32::from(uv[ci]) - 128.0;
                let cr = f32::from(uv[ci + 1]) - 128.0;
                let (r, g, b) = (
                    luma + 1.402 * cr,
                    luma - 0.344_136 * cb - 0.714_136 * cr,
                    luma + 1.772 * cb,
                );
                let i = (row * w as usize + col) * 4;
                for (want, got) in
                    [b, g, r]
                        .into_iter()
                        .zip([bgra.data[i], bgra.data[i + 1], bgra.data[i + 2]])
                {
                    let d = (want.round().clamp(0.0, 255.0) as i32 - i32::from(got)).abs();
                    sum += i64::from(d);
                    n += 1;
                    if d > 16 {
                        far += 1;
                    }
                }
            }
        }
        let mean = sum as f64 / n as f64;
        let far_pct = 100.0 * far as f64 / n as f64;
        assert!(
            mean < 3.5 && far_pct < 1.0,
            "the planes are the same picture: mean {mean}, {far_pct:.2}% of samples off by >16"
        );

        // A 4:4:4 picture is not NV12: refused, so the caller keeps its BGRA path.
        let full = JpegEncoder::with_chroma(true)
            .unwrap()
            .encode(&f, 90, 4)
            .unwrap();
        assert!(
            dec.decode_nv12(&full[16..], w, h).is_none(),
            "4:4:4 has no 4:2:0 planes"
        );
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
                        lz4_flex::block::compress_prepend_size(&diff)
                    })
                    .collect(),
                _ => cur
                    .par_chunks(n)
                    .map(lz4_flex::block::compress_prepend_size)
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

    /// C5(b): the per-worker decode target is a working buffer, and releasing it drops the
    /// allocation (not just its length) while leaving the picture pool untouched.
    #[test]
    fn releasing_the_idle_decode_target_drops_the_planar_scratch() {
        let mut d = JpegDecoder::new().expect("decompressor");
        d.planar = vec![0u8; 4096];
        let (pictures, bytes, scratch) = d.release_pooled_frames();
        assert_eq!((pictures, bytes), (0, 0), "no pooled pictures in this test");
        assert!(scratch >= 4096, "scratch bytes {scratch}");
        assert_eq!(
            d.planar.capacity(),
            0,
            "the allocation is gone, not cleared"
        );
    }

    /// C5(b): the lossless reference and decompress target are a working pair; releasing them
    /// reports both and leaves a fresh decoder that can rebuild from the next keyframe.
    #[test]
    fn releasing_the_lossless_scratch_drops_the_reference_and_target() {
        let mut d = LosslessDecoder {
            prev: Some((2, 2, vec![0u8; 16])),
            buf: vec![0u8; 16],
        };
        let (buffers, bytes) = d.release_scratch();
        assert_eq!(buffers, 2);
        assert!(bytes >= 32, "bytes {bytes}");
        assert_eq!(d.scratch_capacity(), 0);
        assert!(d.prev.is_none());
        assert!(d.buf.is_empty());
    }

    /// HUNT-RSS §13: the sender's JPEG scratch is two working buffers owned by the encoder. The
    /// release drops the **allocations** (not just their lengths, which is the 218/387 MB a static
    /// Link held), the next encode re-allocates, and the picture it produces is byte-identical: a
    /// frame sent after an idle release is the same frame, and the only cost is the allocation.
    /// Measured at both sizes in the inventory.
    #[test]
    fn jpeg_scratch_release_reallocates_and_encodes_the_same_bytes() {
        for (w, h) in [(1920u32, 1080u32), (2560, 1440)] {
            let n = (w * h) as usize;
            // The shipping path's input: JPEG-ready YCbCr, so `planar` and `jpeg` are both populated.
            let mut yuv = vec![0u8; n * 3 / 2];
            for (i, b) in yuv.iter_mut().enumerate() {
                *b = (i % 251) as u8;
            }
            let mut enc = JpegEncoder::new().expect("encoder");
            let first = enc.encode_jfif_nv12(w, h, &yuv, 90, 7).expect("first");
            let warmed = enc.scratch_bytes();
            assert!(
                warmed >= n * 3,
                "{w}x{h}: planar + jpeg hold well over one byte a pixel: {warmed} B"
            );
            assert_eq!(
                enc.fresh_scratch(),
                2,
                "one allocation for each buffer, the first time"
            );

            // A warm encode is the reference duration, taken as the best of three: one sample
            // carries the scheduler's noise, and a loaded CI runner inflated it by 64 ms once
            // (2026-12-09), failing an allocation test for timing rather than allocation.
            let mut warm_bytes = None;
            let mut warm_us = f64::INFINITY;
            for _ in 0..3 {
                let t = Instant::now();
                let bytes = enc.encode_jfif_nv12(w, h, &yuv, 90, 7).expect("warm");
                warm_us = warm_us.min(t.elapsed().as_secs_f64() * 1e6);
                warm_bytes = Some(bytes);
            }
            let warm = warm_bytes.unwrap();
            assert_eq!(first, warm, "the same input encodes to the same bytes");

            // The first encode after a release pays the allocation and nothing else, measured as
            // the best of three release/encode pairs for the same reason as the warm reference.
            let mut reacquired = None;
            let mut realloc_us = f64::INFINITY;
            for _ in 0..3 {
                assert!(enc.release_scratch() >= n * 3);
                assert_eq!(
                    enc.scratch_bytes(),
                    0,
                    "the allocation is gone, not cleared"
                );
                let t = Instant::now();
                let bytes = enc.encode_jfif_nv12(w, h, &yuv, 90, 7).expect("reacquired");
                realloc_us = realloc_us.min(t.elapsed().as_secs_f64() * 1e6);
                reacquired = Some(bytes);
            }
            let reacquired = reacquired.unwrap();
            assert_eq!(
                reacquired, warm,
                "a frame sent after the release is byte-identical"
            );
            assert!(
                enc.fresh_scratch() > 2,
                "the resume allocated again (fresh {})",
                enc.fresh_scratch()
            );
            assert!(enc.scratch_bytes() >= n * 3);

            // ... and the cost does not stick (again the best of three).
            let mut again_us = f64::INFINITY;
            for _ in 0..3 {
                let t = Instant::now();
                enc.encode_jfif_nv12(w, h, &yuv, 90, 7).expect("again");
                again_us = again_us.min(t.elapsed().as_secs_f64() * 1e6);
            }
            eprintln!(
                "{w}x{h} JPEG scratch: {:.1} MB released, warm encode {warm_us:.0} us, first \
                 after release {realloc_us:.0} us (re-allocation {:.0} us), next {again_us:.0} us",
                warmed as f64 / 1e6,
                realloc_us - warm_us,
            );
            // The re-allocation bound scales with the bytes being re-allocated, because that is
            // what the cost is: committing and faulting them. Measured 2026-12-10: 0.1 ms/MB on
            // the desktop (1.8 ms for 15.6 MB) vs 1.9 ms/MB on the loaded 2-core CI runner (29.9
            // ms for the same 15.6 MB) — the same code, 17x apart, because the page faults
            // contend for the runner's two cores. 4 ms/MB over a 25 ms base covers the runner
            // ~3x and still fails any re-allocation that dwarfs the encode; the byte-identity
            // and counter asserts carry the contract, this is the pathology tripwire.
            let budget_us = 25_000.0 + warmed as f64 / 1e6 * 4_000.0;
            assert!(
                realloc_us - warm_us < budget_us,
                "{w}x{h}: the re-allocation cost {:.0} us is over the {:.0} us budget for \
                 {:.1} MB",
                realloc_us - warm_us,
                budget_us,
                warmed as f64 / 1e6
            );
            // "Does not stick": the next encode is a warm one again. The absolute term doubles
            // the old 10 ms for the same reason — on the loaded runner the best-of-three warm
            // reference itself ran 11 ms, and the residual noise there is the scheduler, not
            // the code.
            assert!(
                again_us <= warm_us + 20_000.0,
                "{w}x{h}: the allocation cost carried over: {again_us:.0} us vs warm {warm_us:.0} us"
            );
        }
    }

    /// HUNT-RSS §13, lossless half: the chunk scratch is owned by the encoder and is dropped;
    /// the reference picture is let go (forcing a key, never a wrong delta) and its bytes are only
    /// claimed when this encoder was its last holder.
    #[test]
    fn lossless_scratch_release_drops_the_chunks_and_forces_a_key() {
        let f = pattern(320, 180, 1);
        let mut enc = LosslessEncoder::default();
        assert!(enc.encode(&f, 1, false).1, "the first picture is a key");
        assert!(!enc.encode(&f, 2, false).1, "the second is a delta");
        let held = enc.scratch_bytes();
        assert!(held > 0, "the chunk scratch is allocated");

        let (buffers, bytes) = enc.release_scratch();
        assert!(buffers > 0, "buffers released: {buffers}");
        assert!(bytes > 0, "chunk bytes released: {bytes}");
        assert_eq!(enc.scratch_bytes(), 0);
        assert_eq!(
            bytes, held,
            "the chunk scratch is all of it; a reference picture still shared with the test frame \
             frees nothing and is not claimed"
        );

        assert!(
            enc.encode(&f, 3, false).1,
            "after the release the next picture is a key by construction"
        );
        assert!(enc.scratch_bytes() > 0, "and the scratch is back");
    }
}
