//! Frame: the video frame representation and pixel buffer management.
//!
//! This file defines the video frame type: pixel buffers, frame formats,
//! and frame operations. Agents working on video frames should read this first.

use std::ops::Range;
use std::sync::Arc;

/// A tightly packed BGRA8 frame (4 bytes per pixel, no row padding).
///
/// Frames are cheap to clone: pixel data is reference counted so a single
/// captured frame can be shared by the compositor, preview and outputs.
#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: Arc<Vec<u8>>,
    /// The same picture as NV12 (BT.709 limited range), when the GPU
    /// compositor already converted it. Encoders use it instead of
    /// converting on the CPU; anything that changes `data` builds a new
    /// frame, which leaves this `None`.
    pub nv12: Option<Arc<Vec<u8>>>,
    /// `nv12` holds JPEG's YCbCr instead (BT.601, full range: what JFIF decoders expect), made for
    /// the JPEG Link, which then compresses it without touching BGRA. Video encoders must not use it.
    pub nv12_jfif: bool,
    /// Set for a frame that lives only on the GPU (Windows capture handing over a shared texture):
    /// `data` is then empty, and only the GPU compositor can draw it. The engine asks for such
    /// frames only when it can, and otherwise reads the source's ordinary CPU frame.
    pub gpu: Option<Arc<SharedFrame>>,
    /// Set for a frame that exists only as NV12 (BT.709, limited range: what a hardware video decoder
    /// hands over): `data` is then empty, and the GPU compositor uploads these planes and converts them
    /// itself, so the picture is never converted to BGRA on the CPU. Anything else that needs pixels asks
    /// for [`VideoFrame::to_bgra`].
    pub src_nv12: Option<Arc<Vec<u8>>>,
    /// Which rows differ from the pictures just before it, when the source knows.
    pub changes: Option<Arc<Changes>>,
}

/// The rows of a picture that differ from each of the last few before it.
///
/// An overlay page repaints all of itself to move one small alert. Whoever holds one of those earlier
/// pictures, such as the texture on the graphics card, only has to take these rows.
#[derive(Default)]
pub struct Changes {
    /// Newest first: the earlier picture, and the rows between it and this one. Strong references
    /// keep the tracked buffers alive so their addresses cannot be reused by a pooled frame while
    /// an entry still points at them.
    since: Vec<(Arc<Vec<u8>>, Range<u32>)>,
}

/// How many pictures back [`Changes`] reaches: a source may repaint more often than it is drawn.
const CHANGES_KEPT: usize = 4;

impl Changes {
    /// The rows to replace in a copy of `held` to make it this picture; `None`: all of them.
    pub fn since(&self, held: &Arc<Vec<u8>>) -> Option<Range<u32>> {
        self.since
            .iter()
            .find(|(a, _)| Arc::ptr_eq(a, held))
            .map(|(_, rows)| rows.clone())
    }
}

/// A frame in a shared GPU texture, as Windows capture produces it: a D3D11 texture shared through an
/// NT handle that the renderer opens on its own D3D12 device, so the picture never visits the CPU.
pub struct SharedFrame {
    /// Identifies the texture (one of a small ring); `seq` counts the frames written into it.
    pub id: u64,
    pub seq: u64,
    /// The NT handle (as an integer, so this type is the same on every platform).
    pub handle: usize,
    /// The adapter the texture lives on; the renderer must be on the same one.
    pub luid: i64,
    /// Keeps the ring slot from being overwritten while a consumer still holds this frame.
    pub guard: Arc<dyn std::any::Any + Send + Sync>,
    /// A shared fence the producer signals once its copy into the texture is done: the consumer's
    /// GPU waits for it, so nobody waits on the CPU. `None`: the copy was finished before handing over.
    pub fence: Option<SharedFence>,
}

/// See [`SharedFrame::fence`].
#[derive(Clone, Copy, Debug)]
pub struct SharedFence {
    /// Unique for the fence's lifetime (handles can be reused once closed; this can't).
    pub id: u64,
    /// The fence's NT handle, kept open by the frame's guard.
    pub handle: usize,
    /// Wait until the fence reaches this.
    pub value: u64,
}

/// BGRA byte count for `width x height`, computed in `u128` so absurd dimensions cannot wrap
/// the `u32` product before the cast.
fn bgra_bytes(width: u32, height: u32) -> usize {
    (width as u128 * height as u128 * 4) as usize
}

/// NV12 byte count for `width x height` (even dimensions), computed in `u128`.
fn nv12_bytes(width: u32, height: u32) -> usize {
    (width as u128 * height as u128 * 3 / 2) as usize
}

impl VideoFrame {
    /// A CPU frame from `data` (BGRA, `width * height * 4` bytes).
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        debug_assert_eq!(data.len(), bgra_bytes(width, height));
        Self {
            width,
            height,
            data: Arc::new(data),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
            changes: None,
        }
    }

    /// A CPU frame filled with one solid BGRA colour.
    pub fn solid(width: u32, height: u32, bgra: [u8; 4]) -> Self {
        let mut data = vec![0u8; bgra_bytes(width, height)];
        for px in data.as_chunks_mut::<4>().0.iter_mut() {
            px.copy_from_slice(&bgra);
        }
        Self::new(width, height, data)
    }

    /// A frame that exists only as a shared GPU texture.
    pub fn from_gpu(width: u32, height: u32, shared: SharedFrame) -> Self {
        Self {
            width,
            height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: Some(Arc::new(shared)),
            src_nv12: None,
            changes: None,
        }
    }

    /// A frame that exists only as NV12 (`w * h` luma bytes, then `w * h / 2` of interleaved Cb, Cr);
    /// `width` and `height` are even.
    pub fn from_nv12(width: u32, height: u32, nv12: Arc<Vec<u8>>) -> Self {
        debug_assert!(
            width.is_multiple_of(2) && height.is_multiple_of(2),
            "NV12 frames are even-sized"
        );
        debug_assert_eq!(nv12.len(), nv12_bytes(width, height));
        Self {
            width,
            height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: Some(nv12),
            changes: None,
        }
    }

    /// True for a frame whose pixels only the GPU compositor can use (a shared texture or NV12 planes).
    pub fn is_gpu_only(&self) -> bool {
        self.gpu.is_some() || self.src_nv12.is_some()
    }

    /// The buffer that identifies this picture (to tell a new frame from the one before it).
    pub fn identity(&self) -> &Arc<Vec<u8>> {
        self.src_nv12.as_ref().unwrap_or(&self.data)
    }

    /// The same picture with BGRA pixels: this frame itself unless it is NV12-only, which is converted
    /// here on the CPU (a shared GPU frame has no CPU pixels and comes back unchanged).
    pub fn to_bgra(&self) -> VideoFrame {
        let Some(nv12) = &self.src_nv12 else {
            return self.clone();
        };
        let (w, h) = (self.width as usize, self.height as usize);
        let mut bgra = vec![0u8; w * h * 4];
        nv12_to_bgra(nv12, w, h, &mut bgra);
        VideoFrame::new(self.width, self.height, bgra)
    }

    /// The length of the CPU pixel buffer in bytes (0 for a GPU-only or NV12-only frame).
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// Finds out which rows differ from `before`, the source's previous picture, and remembers it in
    /// [`Self::changes`]. Returns whether any do. Reads only the rows that are the same, from both
    /// ends inwards, so a picture that changed everywhere costs nothing.
    pub fn compare_with(&mut self, before: &VideoFrame) -> bool {
        let size = (self.width, self.height);
        if size != (before.width, before.height) || self.is_gpu_only() || before.is_gpu_only() {
            return true;
        }
        let line = self.width as usize * 4;
        if line == 0 {
            // A zero-width frame has no rows to compare; treat it as changed rather than
            // panicking on `chunks_exact(0)`.
            return true;
        }
        let differ = |(a, b): (&[u8], &[u8])| a != b;
        let rows = || {
            self.data
                .chunks_exact(line)
                .zip(before.data.chunks_exact(line))
        };
        let Some(first) = rows().position(differ) else {
            return false;
        };
        let last = rows().rposition(differ).unwrap_or(first);
        let rows = first as u32..last as u32 + 1;
        let mut since = vec![(before.data.clone(), rows.clone())];
        for (held, r) in before.changes.iter().flat_map(|c| &c.since) {
            if since.len() == CHANGES_KEPT {
                break;
            }
            since.push((held.clone(), r.start.min(rows.start)..r.end.max(rows.end)));
        }
        self.changes = Some(Arc::new(Changes { since }));
        true
    }
}

/// NV12 (BT.709, limited range, as the hardware codecs are fed) to BGRA, in parallel. `out` must hold
/// `w * h * 4` bytes. Fixed point (Q13); chroma is not interpolated (each Cb, Cr pair covers 2x2 pixels).
/// The GPU compositor's shader does the same integer maths, and a test holds the two equal byte for byte.
pub fn nv12_to_bgra(nv12: &[u8], w: usize, h: usize, out: &mut [u8]) {
    use rayon::prelude::*;
    // Producers mask to even sizes, but a short buffer or odd dimension must not panic here:
    // leave `out` untouched instead of indexing past the planes.
    if w == 0 || h == 0 || nv12.len() < w * h + w * h.div_ceil(2) || out.len() < w * h * 4 {
        return;
    }
    let (y_plane, uv_plane) = nv12.split_at(w * h);
    out.par_chunks_exact_mut(w * 4 * 2)
        .enumerate()
        .for_each(|(pair, rows)| {
            let uv = &uv_plane[pair * w..pair * w + w];
            for (dy, row) in rows.chunks_exact_mut(w * 4).enumerate() {
                let y_row = &y_plane[(pair * 2 + dy) * w..][..w];
                for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let c = (y_row[x] as i32 - 16) * 9539;
                    let d = uv[x & !1] as i32 - 128;
                    // Odd `w`: the last pixel's pair has no second chroma byte; reuse the first.
                    let e = uv.get((x & !1) + 1).copied().unwrap_or(uv[x & !1]) as i32 - 128;
                    let r = (c + 14688 * e + 4096) >> 13;
                    let g = (c - 1747 * d - 4366 * e + 4096) >> 13;
                    let b = (c + 17307 * d + 4096) >> 13;
                    px[0] = b.clamp(0, 255) as u8;
                    px[1] = g.clamp(0, 255) as u8;
                    px[2] = r.clamp(0, 255) as u8;
                    px[3] = 255;
                }
            }
        });
    if h % 2 == 1 {
        // `par_chunks_exact_mut` only covers whole 2-row pairs; fill the last row the same way.
        let pair = (h - 1) / 2;
        let uv = &uv_plane[pair * w..pair * w + w];
        let y_row = &y_plane[(h - 1) * w..][..w];
        let row = &mut out[(h - 1) * w * 4..h * w * 4];
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let c = (y_row[x] as i32 - 16) * 9539;
            let d = uv[x & !1] as i32 - 128;
            let e = uv.get((x & !1) + 1).copied().unwrap_or(uv[x & !1]) as i32 - 128;
            let r = (c + 14688 * e + 4096) >> 13;
            let g = (c - 1747 * d - 4366 * e + 4096) >> 13;
            let b = (c + 17307 * d + 4096) >> 13;
            px[0] = b.clamp(0, 255) as u8;
            px[1] = g.clamp(0, 255) as u8;
            px[2] = r.clamp(0, 255) as u8;
            px[3] = 255;
        }
    }
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VideoFrame({}x{})", self.width, self.height)
    }
}

/// Recycles frame buffers (compositor output, captured frames). A frame's
/// buffer comes back once every consumer (encoders, previews, links) has
/// dropped it, instead of a fresh 8 MB allocation per 1080p frame. On Windows each fresh one is new pages
/// from the OS, faulted in and zeroed on first touch.
#[derive(Default)]
pub struct FramePool {
    handed_out: Vec<Arc<Vec<u8>>>,
}

/// Recent frames tracked for reuse; more in flight just means a fresh buffer.
const POOL_FRAMES: usize = 6;

impl FramePool {
    /// A buffer of `len` bytes. Returns it and whether it is fresh (zeroed);
    /// a recycled one holds an old frame and must be fully overwritten.
    pub fn take(&mut self, len: usize) -> (Vec<u8>, bool) {
        if let Some(i) = self
            .handed_out
            .iter()
            .position(|a| Arc::strong_count(a) == 1 && a.len() == len)
        {
            if let Ok(v) = Arc::try_unwrap(self.handed_out.swap_remove(i)) {
                return (v, false);
            }
        }
        (vec![0u8; len], true)
    }

    /// Remembers a frame this pool's buffer went into.
    pub fn track(&mut self, frame: &VideoFrame) {
        self.track_buffer(&frame.data);
    }

    /// Remembers a buffer handed out as part of a frame (e.g. the NV12 planes of an NV12-only frame).
    pub fn track_buffer(&mut self, buf: &Arc<Vec<u8>>) {
        if self.handed_out.iter().any(|a| Arc::ptr_eq(a, buf)) {
            return;
        }
        if self.handed_out.len() >= POOL_FRAMES {
            self.handed_out.remove(0);
        }
        self.handed_out.push(buf.clone());
    }

    /// Pictures this pool is holding (including any a consumer still references, so this is what
    /// the pool would forget in [`Self::clear`], not necessarily what it alone keeps alive).
    pub fn retained_buffers(&self) -> usize {
        self.handed_out.len()
    }

    /// Bytes of the pictures this pool is holding, by their frame length.
    pub fn retained_bytes(&self) -> usize {
        self.handed_out.iter().map(|a| a.len()).sum()
    }

    /// Drops every picture beyond `keep`, oldest first, and returns `(pictures, bytes)` that **only
    /// this pool** was keeping alive (the same accounting as [`Self::clear`]: a buffer a consumer
    /// still holds is forgotten, not freed).
    ///
    /// `keep` is the working set the next frame actually needs, so an idle trim that leaves it pays
    /// no allocation when the source resumes; [`Self::clear`] is the destroy-everything form for a
    /// release that will reallocate anyway.
    pub fn trim(&mut self, keep: usize) -> (usize, usize) {
        let mut pictures = 0;
        let mut bytes = 0;
        while self.handed_out.len() > keep {
            let a = self.handed_out.remove(0);
            if Arc::strong_count(&a) == 1 {
                pictures += 1;
                bytes += a.len();
            }
        }
        (pictures, bytes)
    }

    /// Drops every picture this pool holds. Returns `(pictures, bytes)` that **only this pool** was
    /// keeping alive, i.e. the memory the call actually releases: a buffer a consumer still
    /// references stays alive (and is simply forgotten by the pool, so it is not reused later).
    ///
    /// Used to give back a worker's idle pixels; the next [`Self::take`] allocates fresh, which is
    /// the measured 0.5–1.5 ms first-touch cost per 8 MB picture.
    pub fn clear(&mut self) -> (usize, usize) {
        let mut pictures = 0;
        let mut bytes = 0;
        for a in &self.handed_out {
            if Arc::strong_count(a) == 1 {
                pictures += 1;
                bytes += a.len();
            }
        }
        self.handed_out.clear();
        (pictures, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Changed rows add up over the last few pictures, and a picture that did not change says so.
    #[test]
    fn changes_reach_back_a_few_pictures() {
        let with = |rows: &[usize]| {
            let mut d = vec![0u8; 4 * 10 * 4];
            for &y in rows {
                d[y * 16] = 1;
            }
            VideoFrame::new(4, 10, d)
        };
        let a = with(&[]);
        let mut b = with(&[3]);
        assert!(b.compare_with(&a));
        let mut c = with(&[3, 7]);
        assert!(c.compare_with(&b));
        let seen = c.changes.as_ref().unwrap();
        assert_eq!(seen.since(&b.data), Some(7..8));
        assert_eq!(seen.since(&a.data), Some(3..8));
        assert_eq!(seen.since(&with(&[]).data), None);
        assert!(!with(&[3, 7]).compare_with(&c));
        let mut last = c;
        for i in 0..6 {
            let mut next = with(&[i]);
            assert!(next.compare_with(&last));
            assert!(next.changes.as_ref().unwrap().since.len() <= CHANGES_KEPT);
            last = next;
        }
        // Another size has nothing in common.
        assert!(VideoFrame::solid(4, 9, [0; 4]).compare_with(&last));
    }

    #[test]
    fn zero_width_compare_and_odd_nv12_do_not_panic() {
        let mut empty = VideoFrame::new(0, 4, vec![]);
        assert!(empty.compare_with(&VideoFrame::new(0, 4, vec![])));
        // Odd dimensions: no panic, and every row is filled (not just whole pairs).
        let (w, h) = (3usize, 3usize);
        let mut nv12 = vec![16u8; w * h];
        nv12.extend(vec![128u8; w * h.div_ceil(2)]);
        let mut out = vec![0u8; w * h * 4];
        nv12_to_bgra(&nv12, w, h, &mut out);
        assert!(out.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        // A short buffer is left alone instead of panicking.
        let mut short = vec![0u8; w * h * 4];
        nv12_to_bgra(&nv12[..4], w, h, &mut short);
        assert!(short.iter().all(|&b| b == 0));
    }

    struct DropCount(Arc<AtomicUsize>);

    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A shared GPU frame has no CPU pixels, and its guard (the producer's texture/handle lifetime)
    /// is released only when the last clone of the frame is dropped. That is the contract a producer
    /// such as a media decoder relies on before reusing the surface.
    #[test]
    fn a_gpu_frames_guard_outlives_every_clone() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let frame = VideoFrame::from_gpu(
            4,
            4,
            SharedFrame {
                id: 7,
                seq: 1,
                handle: 0x1234,
                luid: 42,
                guard: Arc::new(DropCount(dropped.clone())),
                fence: Some(SharedFence {
                    id: 9,
                    handle: 0x5678,
                    value: 3,
                }),
            },
        );

        assert!(frame.is_gpu_only());
        assert!(frame.data.is_empty(), "a GPU frame has no CPU pixels");
        assert_eq!(frame.byte_len(), 0);
        assert_eq!(frame.identity().len(), 0);
        // `to_bgra` can't invent pixels for a shared texture: the frame comes back GPU-only.
        let converted = frame.to_bgra();
        assert!(converted.gpu.is_some());
        assert!(converted.data.is_empty());
        drop(converted);

        let shared = frame.gpu.as_ref().expect("a GPU frame").clone();
        assert_eq!(shared.fence.expect("the fence is carried").value, 3);

        let clone = frame.clone();
        drop(frame);
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            0,
            "a clone still holds the producer's guard"
        );
        drop(shared);
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        drop(clone);
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            1,
            "the guard is released with the last frame clone"
        );
    }

    /// An idle trim keeps the working set: the newest `keep` pictures stay for the next frame, the
    /// rest are handed back, and a picture a consumer still holds is only forgotten.
    #[test]
    fn a_trim_keeps_the_working_set_and_counts_only_what_it_frees() {
        let mut pool = FramePool::default();
        let bufs: Vec<Arc<Vec<u8>>> = (0..6u8).map(|i| Arc::new(vec![i; 64])).collect();
        for b in &bufs {
            pool.track_buffer(b);
        }
        // The consumer let go of them (the engine drops the picture when the next one replaces it).
        drop(bufs);
        assert_eq!(pool.retained_buffers(), 6);
        assert_eq!(pool.retained_bytes(), 6 * 64);

        // Nothing beyond the working set to release yet.
        assert_eq!(pool.trim(6), (0, 0));

        // Five are only the pool's: they go back, with exact bytes.
        let (pictures, bytes) = pool.trim(1);
        assert_eq!((pictures, bytes), (5, 5 * 64));
        assert_eq!(pool.retained_buffers(), 1);
        assert_eq!(pool.retained_bytes(), 64);
        // The one that stays is the newest, so the next frame reuses the most recent memory.
        assert_eq!(*pool.take(64).0, vec![5u8; 64]);

        // A picture a consumer still holds is not freed by the pool, only forgotten.
        let held = Arc::new(vec![9u8; 64]);
        pool.track_buffer(&held);
        pool.track_buffer(&Arc::new(vec![7u8; 64]));
        let (pictures, bytes) = pool.trim(0);
        assert_eq!(
            (pictures, bytes),
            (1, 64),
            "the 7 stays alive in the caller's hand"
        );
        assert_eq!(pool.retained_buffers(), 0);
        assert_eq!(held[0], 9, "the consumer's picture is untouched");
        // Trimming an empty pool is a no-op, not an allocation.
        assert_eq!(pool.trim(1), (0, 0));
    }
}
