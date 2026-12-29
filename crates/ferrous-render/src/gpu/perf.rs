//! GPU pass-timestamp collection and the pipeline-counter / VRAM gauges.
//!
//! Split out of gpu.rs so the perf read-out lives in one place. These methods hand out the
//! compositor's timing and counter state; the compose path records the marks (via
//! [GpuCompositor::segment_mark] and [GpuCompositor::main_pass_timestamps]) and the engine polls
//! the counters once per frame ([GpuCompositor::take_pipeline_counters]). The four marks that the
//! compose path also calls are pub(super); everything else is either pub (engine-facing) or an
//! internal helper.

use super::*;

impl GpuCompositor {
    /// Turns GPU pass timestamp collection on or off (see [`PipelineCounters::timestamp_resolves`]).
    ///
    /// Off by default: while it is off a composition records no timestamp writes, resolves no
    /// query, copies no timing buffer and maps none, so a frame does exactly the picture work. The
    /// readings then report `None` instead of a stale number; nothing is fabricated.
    ///
    /// The engine turns this on while a stats consumer is active (the Stats/Performance dock, or
    /// `FERROUS_GPU_STATS` / `FERROUS_PERF_LOG` at startup) and off again when it closes. The
    /// adapter must support `TIMESTAMP_QUERY`; without it the flag is remembered but no timing is
    /// produced.
    pub fn set_timestamp_collection(&mut self, on: bool) {
        if self.timestamp_collection == on {
            return;
        }
        self.timestamp_collection = on;
        if !on {
            // Drop every reading: a disabled compositor must not keep reporting an old number.
            self.last_gpu_ms = None;
            self.perf_pass_ms = None;
            self.perf_yuv_ms = None;
            self.perf_preview_ms = None;
            self.perf_total_ms = None;
            self.perf_seg_ms = None;
            self.yuv_timed_now = 0;
        }
    }

    /// Whether GPU pass timestamps are collected (see [`Self::set_timestamp_collection`]).
    pub fn timestamp_collection(&self) -> bool {
        self.timestamp_collection
    }

    /// Whether timestamp work is recorded this frame: collection was asked for and the adapter can
    /// do it. When false, no pass writes, resolve, copy or map is added.
    pub(super) fn timestamps_on(&self) -> bool {
        self.timestamp_collection && self.timing.is_some()
    }

    /// Write one segment mark on the command encoder, when this submission is being timed.
    ///
    /// The marks are only read when the slot has a timestamp buffer, so a missing buffer makes them
    /// free rather than wrong.
    pub(super) fn segment_mark(&self, enc: &mut wgpu::CommandEncoder, index: u32) {
        if !(self.encoder_timestamps && self.timestamps_on()) {
            return;
        }
        if let Some(t) = &self.timing {
            enc.write_timestamp(&t.queries, index);
        }
    }

    /// Timestamp writes for a frame's main pass, or `None` when collection is off.
    pub(super) fn main_pass_timestamps(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        if !self.timestamps_on() {
            return None;
        }
        self.timing
            .as_ref()
            .map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.queries,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            })
    }

    /// GPU time of the last compositing pass, when collection is on and the adapter supports it.
    pub fn last_gpu_ms(&self) -> Option<f32> {
        self.last_gpu_ms
    }

    /// GPU milliseconds of the composite pass and of the NV12 conversion passes since last asked
    /// (None when nothing new, collection is off, or the adapter has no timestamps).
    pub fn take_perf_ms(&mut self) -> (Option<f32>, Option<f32>) {
        (self.perf_pass_ms.take(), self.perf_yuv_ms.take())
    }

    /// GPU milliseconds of the whole compose submission (the timed passes, the copies and restore
    /// passes between them, and the encoder feed), or `None` when the device cannot timestamp an
    /// encoder.
    pub fn take_perf_total_ms(&mut self) -> Option<f32> {
        self.perf_total_ms.take()
    }

    /// The last submission's segment spans in milliseconds, handed out once:
    /// `[copy+restore, read-back copy, NV12 conversion, preview, encoder feed]`.
    ///
    /// `compose total` spans the whole submission, so these are what a reader can subtract from it
    /// to see where the remainder (`other` in the perf line) actually went.
    pub fn take_perf_segments_ms(&mut self) -> Option<[f32; SEGMENTS]> {
        self.perf_seg_ms.take()
    }

    /// GPU milliseconds of the preview pass's own render pass since last asked (`None` when it did
    /// not run, collection is off, or the adapter has no timestamps).
    pub fn take_preview_perf_ms(&mut self) -> Option<f32> {
        self.perf_preview_ms.take()
    }

    /// Pipeline work since the last call, with the current encoder/VRAM gauges (D8's counts).
    ///
    /// Cheap enough to call every frame: it only adds integers and reads the encoders' atomics; it
    /// allocates nothing. The perf log and the pipeline bench both poll it once per composition.
    pub fn take_pipeline_counters(&mut self) -> PipelineCounters {
        #[cfg(windows)]
        {
            self.poll_encoder_stats();
            self.retain_live_encoder_groups();
        }
        // Before the take: the estimate bumps `vram_walks` in `self.pipe`, so the walk must be counted
        // into the interval it belongs to (R9).
        let (encoder, nv12, spare, canvas_vram, cache_vram, sources_vram) = self.vram_estimate();
        let mut out = std::mem::take(&mut self.pipe);
        // R8: the per-frame scratch's growths belong to this interval, like the pass counters.
        out.scratch_growths = std::mem::take(&mut self.scratch.growths);
        out.prefix_layers = self.prefix_layers_gauge;
        out.damage_canvas_tiles = self.damage_canvas_tiles_gauge;
        out.compose_width = self.width;
        out.compose_height = self.height;
        out.nv12_filter = self.nv12_kind().mode() as u8;
        #[cfg(windows)]
        {
            out.encoder_sessions = self.encoder_session_count() as u64;
        }
        out.encoder_groups = self.encoder_count() as u64;
        #[cfg(windows)]
        {
            out.encoder_consumers = self
                .encoders
                .iter()
                .flat_map(|g| g.sessions.iter())
                .map(|s| s.session.consumer_count() as u64)
                .sum();
        }
        out.vram_encoder_bytes = encoder;
        out.vram_nv12_bytes = nv12;
        out.vram_spare_bytes = spare;
        out.vram_canvas_bytes = canvas_vram;
        out.vram_cache_bytes = cache_vram;
        out.vram_sources_bytes = sources_vram;
        // The whole compositor footprint: the three pools, its own canvas targets, and the
        // prefix/filter caches (R9).
        out.vram_bytes = encoder + nv12 + spare + canvas_vram + cache_vram + sources_vram;
        // #25: the BGRA read-back slots are host-visible, so they are reported beside the VRAM
        // estimate rather than inside it.
        let (host_bytes, host_slots) = self.host_readback_gauge();
        out.host_readback_bytes = host_bytes;
        out.host_readback_slots = host_slots;
        self.pipe_total.accumulate(&out);
        self.pipe_last = out;
        out
    }

    /// The counters handed out by the last [`Self::take_pipeline_counters`] call.
    pub fn pipeline_counters(&self) -> PipelineCounters {
        self.pipe_last
    }

    /// VRAM estimate in bytes, by what owns it:
    /// `(encoder, nv12, spare, canvas, cache, sources)`.
    ///
    /// - `encoder` / `nv12` / `spare`: the three pools `pipeline-budget` has always reported, kept
    ///   separate so a delta is attributable (R2/R10's acceptance reads them).
    /// - `canvas`: the compositor's own canvas-shaped render targets - the persistent canvas, the
    ///   CPU preview target when one exists, and a transition's two scratch pictures plus its mask.
    ///   These exist for the compositor's life and were missing from the gauge (R9).
    /// - `cache`: what tiling and filtering own - the B4 static-prefix texture and the B5/`Fx`
    ///   filter pool's free + in-use targets. Also missing before (R9).
    /// - `sources`: every live source texture in the cache, and the NV12 planes of an NV12 source
    ///   (AUDIT-VRAM V1). It was the last class the gauge reported as 0, and it is the biggest.
    ///
    /// The estimate assumes one mip, BGRA8 for the canvases and target pools, and R8 for a luma
    /// mask. LUT 3D textures and the `shared` wrappers (they wrap a producer's texture, not a new
    /// allocation) are not counted.
    /// Whether anything the pool walk counts can be non-zero: an encoder group, an NV12 target (and
    /// its read-back buffers), or a spare conversion buffer. `Vec::is_empty`/`Option::is_some` on
    /// three fields — the R9 gate: an idle compositor pays these three checks, not the walk.
    fn pools_attached(&self) -> bool {
        #[cfg(windows)]
        let encoders = !self.encoders.is_empty();
        #[cfg(not(windows))]
        let encoders = false;
        encoders || self.nv12.is_some() || !self.spare.is_empty() || !self.spare_yuv.is_empty()
    }

    /// The live BGRA read-back slots as `(bytes, slots)` (#25, gauge). These are `MAP_READ` host
    /// buffers allocated by the first frame that copies the canvas back, so this is 0 for a session
    /// with no BGRA consumer and 2 x padded canvas once one exists. Host memory, not VRAM: it is not
    /// part of [`Self::vram_estimate`] or [`PipelineCounters::vram_bytes`].
    pub(super) fn host_readback_gauge(&self) -> (u64, u64) {
        let mut bytes = 0u64;
        let mut slots = 0u64;
        for s in &self.slots {
            if let Some(b) = &s.bgra {
                bytes += b.size();
                slots += 1;
            }
        }
        (bytes, slots)
    }

    /// The pools' share of [`Self::vram_estimate`]: encoder slots and NV12 rings, the compositor's
    /// NV12 targets and read-back buffers, and the spare conversion buffers. Three loops, so it is
    /// only called when [`Self::pools_attached`] (R9); with all three empty every term is zero.
    fn vram_pools(&self, canvas: u64) -> (u64, u64, u64) {
        #[cfg(windows)]
        let mut encoder = 0u64;
        #[cfg(windows)]
        let mut ring = 0u64;
        #[cfg(windows)]
        for g in &self.encoders {
            // The shared BGRA canvas slots: three per conversion group, counted once however many
            // sessions read them (B1).
            encoder += g.slots.len() as u64 * canvas;
            // The shared NV12 ring: its depth is the deepest session pool in the group.
            ring += g.ring.depth() as u64 * g.conversion.bytes_per_frame();
        }
        #[cfg(not(windows))]
        let encoder = 0u64;
        #[cfg(not(windows))]
        let ring = 0u64;

        let mut nv12 = ring;
        if let Some(p) = &self.nv12 {
            // The two conversion targets: luma (w x h) and interleaved chroma (half or full size).
            let chroma = if p.full_chroma {
                u64::from(p.dst.0) * u64::from(p.dst.1) * 2
            } else {
                u64::from(p.dst.0) * u64::from(p.dst.1) / 2
            };
            nv12 += u64::from(p.dst.0) * u64::from(p.dst.1) + chroma;
            // Per read-back slot, the luma and chroma buffers (padded rows).
            let chroma_rows = if p.full_chroma { p.dst.1 } else { p.dst.1 / 2 };
            nv12 += self.slots.len() as u64
                * (u64::from(p.y_row) * u64::from(p.dst.1)
                    + u64::from(p.uv_row) * u64::from(chroma_rows));
        }

        let mut spare = 0u64;
        for ((w, h), _, _) in &self.spare {
            spare += u64::from(*w) * u64::from(*h) * 4;
        }
        for set in &self.spare_yuv {
            let (w, h) = set.size;
            // Conversion target (BGRA) plus the two source planes.
            spare += u64::from(w) * u64::from(h) * 4
                + u64::from(w) * u64::from(h)
                + u64::from(w) * u64::from(h) / 2;
        }

        (encoder, nv12, spare)
    }

    pub(super) fn vram_estimate(&mut self) -> (u64, u64, u64, u64, u64, u64) {
        // Zero while the canvas is released (R14), so the gauge and the pipeline budget see the
        // saving a vertical-only or idle landscape session gets.
        let canvas = self.canvas_texture_bytes();
        // R9: the three pool terms are zero when nothing is attached, and finding that out is the
        // `pools_attached` check; the walk itself is skipped (and counted as not taken).
        let (encoder, nv12, spare) = if self.pools_attached() {
            self.pipe.vram_walks += 1;
            self.vram_pools(canvas)
        } else {
            (0, 0, 0)
        };

        // R9: the compositor's own canvas-shaped targets. The persistent canvas always exists; the
        // preview target only while a CPU preview was asked for; a transition keeps its two scratch
        // pictures and its mask for the compositor's life once it has run (a cut never makes them).
        let mut canvas_targets = canvas;
        if let Some(pass) = &self.preview_pass {
            canvas_targets += u64::from(pass.w) * u64::from(pass.h) * 4;
        }
        if let Some(pass) = &self.transition {
            canvas_targets += 2 * u64::from(pass.size.0) * u64::from(pass.size.1) * 4;
            // The mask is R8Unorm; a matte video makes it canvas-sized, a luma map its own size.
            canvas_targets += u64::from(pass.mask_size.0) * u64::from(pass.mask_size.1);
        }

        // R9: what tiling and filtering own. The prefix texture is one canvas when B4 has built a
        // cache (it is kept across rebuilds, R5); the filter pool holds up to a handful of
        // layer-sized intermediate targets.
        let mut caches = 0u64;
        if let Some(prefix) = &self.prefix_target {
            caches += u64::from(prefix.size.0) * u64::from(prefix.size.1) * 4;
        }
        if let Some(fx) = &self.fx {
            caches += fx.vram_bytes();
        }
        caches += self.store.vram_bytes();

        // AUDIT-VRAM V1: every live source texture. This is the class the gauge used to report as 0
        // while it was the largest thing on screen (8 x 4K = 253 MB); the walk is over the layers and
        // sprites of one frame, so it only runs while the cache is non-empty.
        let mut sources = 0u64;
        for c in self.cache.values() {
            sources += bgra_bytes(c.size);
            if c.yuv.is_some() {
                // The BGRA conversion target is `c.texture` (counted above); the two planes are extra.
                let n = u64::from(c.size.0) * u64::from(c.size.1);
                sources += n + n / 2;
            }
        }

        (encoder, nv12, spare, canvas_targets, caches, sources)
    }

    /// Milliseconds the last read-back blocked waiting for the GPU.
    pub fn last_wait_ms(&self) -> f32 {
        self.last_wait_ms
    }

    /// (waits in a row that gave up, all of them since start). A GPU that has hung or been reset
    /// never finishes its work; after `GPU_WAIT_LIMIT` the frame is given up instead of waiting forever.
    pub fn stalls(&self) -> (u32, u64) {
        (self.stalls, self.stalls_total)
    }
}
