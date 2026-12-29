//! The NV12 conversion settings: JPEG vs video YCbCr, full chroma, output size and scale filter.
//!
//! Split out of gpu.rs so the NV12 configuration lives in one place. These setters drop the pass
//! and its read-back buffers when the target changes; the compose path reads the resolved size and
//! filter via [GpuCompositor::nv12_size] and [GpuCompositor::nv12_kind] (the latter is
//! pub(super) because the core's ensure_nv12 calls it). Pure code motion out of gpu.rs.

use super::*;

impl GpuCompositor {
    /// Whether the NV12 is JPEG's YCbCr (BT.601 full range) instead of video's (see the field).
    pub fn set_nv12_jfif(&mut self, on: bool) {
        self.nv12_jfif = on;
    }

    /// Make the JPEG YCbCr's chroma full resolution (4:4:4 instead of 4:2:0).
    ///
    /// A 4:4:4 JPEG cannot come from the 4:2:0 NV12 target, so the chroma pass writes one Cb/Cr
    /// pair per pixel (`n * 3` bytes back instead of `n * 3/2`). Only meaningful together with
    /// [`Self::set_nv12_jfif`]: the pair is the link's format, and `ensure_nv12` asserts it rather
    /// than silently writing video-range 4:4:4. A change drops the pass and its read-backs (a new
    /// chroma target size), exactly like [`Self::set_nv12_size`].
    pub fn set_nv12_chroma(&mut self, full: bool) {
        if self.nv12_full_chroma == full {
            return;
        }
        self.nv12_full_chroma = full;
        self.nv12 = None;
        self.nv12_pool.clear();
        for s in &mut self.slots {
            s.planes = None;
            s.has_nv12 = false;
        }
    }

    /// Whether the NV12 is JPEG's YCbCr.
    pub fn nv12_jfif(&self) -> bool {
        self.nv12_jfif
    }

    /// Whether the JPEG YCbCr is 4:4:4 (see [`Self::set_nv12_chroma`]).
    pub fn nv12_full_chroma(&self) -> bool {
        self.nv12_full_chroma
    }

    /// Makes the NV12 pass write `size` instead of the canvas size, scaling as it converts (P1-1).
    ///
    /// This is the encoder's input size: a 4K canvas with a 1080p output pays two passes over
    /// 1080p instead of a CPU scale of the whole picture, and the two-pass shape is unchanged.
    /// `None` restores the plain canvas-size conversion. Call it before the composition that uses
    /// it: a change drops the pass and its read-back buffers.
    pub fn set_nv12_size(&mut self, size: Option<(u32, u32)>) {
        let size = size.map(|(w, h)| (w.max(2) & !1, h.max(2) & !1));
        if self.nv12_target == size {
            return;
        }
        self.nv12_target = size;
        self.nv12 = None;
        self.nv12_pool.clear();
        for s in &mut self.slots {
            s.planes = None;
            s.has_nv12 = false;
        }
    }

    /// The filter used when [`Self::set_nv12_size`] scales the canvas (the scene item scaler's
    /// choice, applied to the output). `Auto` and `Bilinear` keep the single bilinear tap this pass
    /// has always used, so the default output is unchanged; `Area` selects the area/box filter,
    /// which applies the 2:1 rule (Q1, [`Nv12Filter::resolved`]).
    pub fn set_nv12_filter(&mut self, filter: ferrous_core::ScaleFilter) {
        if self.nv12_filter == filter {
            return;
        }
        self.nv12_filter = filter;
        let kind = self.nv12_kind();
        if let Some(p) = &mut self.nv12 {
            p.set_filter(&self.queue, kind);
        }
    }

    /// The output-scale mode the next NV12 frame will use: `Auto`/`Bilinear` widen to the area
    /// filter beyond 2:1 (Q1's default), narrowed by the ratio rule; `FERROUS_NV12_SCALE=auto` is
    /// the escape hatch that restores the pre-Q1 tap. Also what the counter reports.
    pub(super) fn nv12_kind(&self) -> Nv12Filter {
        resolve_nv12(
            self.nv12_scale,
            self.nv12_filter,
            (self.width, self.height),
            self.nv12_size(),
        )
    }

    /// The size the NV12 planes are written at (the canvas unless [`Self::set_nv12_size`] set one).
    pub fn nv12_size(&self) -> (u32, u32) {
        self.nv12_target.unwrap_or((self.width, self.height))
    }
}
