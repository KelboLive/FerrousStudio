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

impl VideoFrame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Self {
        debug_assert_eq!(data.len(), (width * height * 4) as usize);
        Self {
            width,
            height,
            data: Arc::new(data),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
        }
    }

    pub fn solid(width: u32, height: u32, bgra: [u8; 4]) -> Self {
        let mut data = vec![0u8; (width * height * 4) as usize];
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
        }
    }

    /// A frame that exists only as NV12 (`w * h` luma bytes, then `w * h / 2` of interleaved Cb, Cr);
    /// `width` and `height` are even.
    pub fn from_nv12(width: u32, height: u32, nv12: Arc<Vec<u8>>) -> Self {
        debug_assert_eq!(nv12.len(), (width * height * 3 / 2) as usize);
        Self {
            width,
            height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: Some(nv12),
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

    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}

/// NV12 (BT.709, limited range, as the hardware codecs are fed) to BGRA, in parallel. `out` must hold
/// `w * h * 4` bytes. Fixed point (Q13); chroma is not interpolated (each Cb, Cr pair covers 2x2 pixels).
/// The GPU compositor's shader does the same integer maths, and a test holds the two equal byte for byte.
pub fn nv12_to_bgra(nv12: &[u8], w: usize, h: usize, out: &mut [u8]) {
    use rayon::prelude::*;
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
                    let e = uv[(x & !1) + 1] as i32 - 128;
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
    /// Sum of `handed_out` lengths, to enforce [`POOL_BYTES`] without re-adding them every time.
    bytes: usize,
}

/// Recent frames tracked for reuse; more in flight just means a fresh buffer.
const POOL_FRAMES: usize = 6;

/// Most memory kept in recycled buffers. The count cap alone let a few 4K buffers (33 MB each) pin
/// hundreds of MB; with this, 1080p still keeps its six frames while oversized ones are trimmed.
const POOL_BYTES: usize = 64 << 20;

impl FramePool {
    /// A buffer of `len` bytes. Returns it and whether it is fresh (zeroed);
    /// a recycled one holds an old frame and must be fully overwritten.
    pub fn take(&mut self, len: usize) -> (Vec<u8>, bool) {
        match self.recycle(len) {
            Some(v) => (v, false),
            None => (vec![0u8; len], true),
        }
    }

    /// A buffer of `len` bytes whose contents are uninitialised, for callers that overwrite every
    /// byte before reading any (a pipe read, a capture row copy): no zeroing pass on a fresh
    /// allocation.
    ///
    /// # Safety
    ///
    /// The buffer's bytes are uninitialised. The caller must write every one of the `len` bytes
    /// before reading any of them; reading uninitialised memory is undefined behaviour. A recycled
    /// buffer instead holds an old frame, so it must be overwritten just the same.
    #[allow(clippy::uninit_vec)] // intentional: the caller overwrites every byte before reading
    pub unsafe fn take_uninit(&mut self, len: usize) -> Vec<u8> {
        match self.recycle(len) {
            Some(v) => v,
            None => {
                let mut v = Vec::with_capacity(len);
                // SAFETY: the capacity is `len`, and the caller overwrites all of it before
                // reading (see this method's contract); `u8` has no drop glue.
                unsafe { v.set_len(len) };
                v
            }
        }
    }

    /// A recycled buffer of exactly `len` bytes, if one has been released by every consumer.
    fn recycle(&mut self, len: usize) -> Option<Vec<u8>> {
        let i = self
            .handed_out
            .iter()
            .position(|a| Arc::strong_count(a) == 1 && a.len() == len)?;
        let a = self.handed_out.swap_remove(i);
        let bytes = a.len();
        match Arc::try_unwrap(a) {
            Ok(v) => {
                self.bytes = self.bytes.saturating_sub(bytes);
                Some(v)
            }
            // Lost a race with a late clone: keep accounting honest and try a fresh buffer.
            Err(a) => {
                self.handed_out.push(a);
                None
            }
        }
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
        // A buffer over the whole budget buys nothing: keeping it would evict every other one.
        if buf.len() > POOL_BYTES {
            return;
        }
        // Trim the oldest buffers until this one fits both caps.
        while !self.handed_out.is_empty()
            && (self.handed_out.len() >= POOL_FRAMES || self.bytes + buf.len() > POOL_BYTES)
        {
            let old = self.handed_out.remove(0);
            self.bytes = self.bytes.saturating_sub(old.len());
        }
        self.bytes += buf.len();
        self.handed_out.push(buf.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_recycles_a_released_buffer() {
        let mut pool = FramePool::default();
        let (mut buf, fresh) = pool.take(64);
        assert!(fresh, "nothing handed out yet");
        buf[0] = 9;
        let frame = VideoFrame::new(4, 4, buf);
        pool.track(&frame);
        // Still held by the frame: a fresh, zeroed buffer comes out.
        let (mut other, fresh) = pool.take(64);
        assert!(fresh);
        assert!(other.iter().all(|&b| b == 0));
        drop(frame);
        // Released: the same memory comes back, old contents and all.
        let (recycled, fresh) = pool.take(64);
        assert!(!fresh);
        assert_eq!(recycled.len(), 64);
        assert_eq!(recycled[0], 9);
        other[0] = 1;
    }

    #[test]
    fn byte_cap_evicts_the_oldest_buffers() {
        let mut pool = FramePool::default();
        // Three buffers fit in the budget; a fourth must evict the oldest.
        let per = POOL_BYTES / 3;
        let bufs: Vec<Arc<Vec<u8>>> = (0..4).map(|_| Arc::new(vec![0u8; per])).collect();
        for b in &bufs {
            pool.track_buffer(b);
        }
        assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
        assert_eq!(pool.handed_out.len(), 3);
        assert!(
            !pool.handed_out.iter().any(|a| Arc::ptr_eq(a, &bufs[0])),
            "the oldest buffer must be the one evicted"
        );
        assert!(pool.handed_out.iter().any(|a| Arc::ptr_eq(a, &bufs[3])));
        // A buffer larger than the whole budget is never kept.
        let huge = Arc::new(vec![0u8; POOL_BYTES + 1]);
        pool.track_buffer(&huge);
        assert!(!pool.handed_out.iter().any(|a| Arc::ptr_eq(a, &huge)));
    }

    #[test]
    fn take_uninit_returns_the_requested_length() {
        let mut pool = FramePool::default();
        // SAFETY: the buffer is filled before anything reads it.
        let mut v = unsafe { pool.take_uninit(1024) };
        assert_eq!(v.len(), 1024);
        assert!(v.capacity() >= 1024);
        v.fill(7);
        let frame = VideoFrame::new(16, 16, v);
        pool.track(&frame);
        drop(frame);
        // SAFETY: the recycled buffer is filled before anything reads it.
        let mut again = unsafe { pool.take_uninit(1024) };
        assert_eq!(again.len(), 1024);
        assert_eq!(again[0], 7, "the pool recycles the same buffer");
        again.fill(0);
    }
}
