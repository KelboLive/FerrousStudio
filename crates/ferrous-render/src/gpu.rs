//! GPU compositor (wgpu: Direct3D 12 / Vulkan on Windows).
//!
//! Produces the same image as the CPU [`crate::Compositor`] (bilinear
//! sampling, with area averaging when a layer is shrunk, straight-alpha "over" blending in gamma space) so either can be
//! used interchangeably. Source textures are cached by frame identity, so
//! static sources (images, colors) are uploaded once, not every frame.

mod aside;
pub use aside::{AsideKind, AsidePixels, AsideSize};

mod timing;
pub use timing::SEGMENTS;
use timing::{
    SideTiming, Timing, PREVIEW_TS_INDEX, PREVIEW_TS_OFFSET, PREVIEW_TS_SLOT, SEG_TS_INDEX,
    SEG_TS_OFFSET, SEG_TS_SLOT, TOTAL_TS_INDEX, TOTAL_TS_OFFSET, TOTAL_TS_SLOT, YUV_TIMED,
    YUV_TS_OFFSET,
};

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use ferrous_core::scene::{TransitionDirection, TransitionKind};
use ferrous_core::{Transform, VideoFrame};

use crate::gpufx::Fx;
#[cfg(windows)]
use crate::shared::{SharedCanvasRing, RING_SIZE};
use crate::shared::{SharedPreview, SharedPreviewFormat};
use crate::{Backend, Layer, Renderer};

/// A shareable canvas a compositor publishes. The shell's three targets map onto two compositors:
/// `"program"` and `"preview"` are targets of the main renderer, `"vertical"` is the program target
/// of the vertical renderer. That renderer composes at the vertical canvas size (1080x1920, say)
/// while the main one composes at the program size, so the vertical ring is allocated by the
/// vertical renderer and never by the main compositor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanvasTarget {
    /// The program picture: what the outputs encode and the main pane shows.
    Program,
    /// Studio mode's preview scene: composed on its own tick, never on the program's path.
    Preview,
    /// The vertical canvas's program picture. Owned by the vertical renderer (a separate compositor
    /// at the vertical canvas size); the main renderer keeps a slot for it but never allocates it.
    Vertical,
}

impl CanvasTarget {
    /// Targets the main renderer hosts (program and studio preview). [`Self::ALL`] is this list:
    /// the vertical target is applied to its own renderer so it cannot be allocated at the main
    /// canvas size.
    pub const COUNT: usize = 2;

    /// Every main-renderer target, in index order.
    pub const ALL: [CanvasTarget; Self::COUNT] = [Self::Program, Self::Preview];

    /// Per-target storage arity, covering [`Self::Vertical`] too. Both renderers size their ring
    /// arrays with this; a renderer only ever allocates the targets it composes.
    pub const SLOTS: usize = 3;

    pub fn index(self) -> usize {
        match self {
            CanvasTarget::Program => 0,
            CanvasTarget::Preview => 1,
            CanvasTarget::Vertical => 2,
        }
    }

    /// The name the C ABI uses.
    pub fn as_str(self) -> &'static str {
        match self {
            CanvasTarget::Program => "program",
            CanvasTarget::Preview => "preview",
            CanvasTarget::Vertical => "vertical",
        }
    }
}

impl std::str::FromStr for CanvasTarget {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, ()> {
        match name {
            "program" => Ok(CanvasTarget::Program),
            "preview" => Ok(CanvasTarget::Preview),
            "vertical" => Ok(CanvasTarget::Vertical),
            _ => Err(()),
        }
    }
}

/// One target's ring. The metadata of its last published slot lives beside the ring so a target can
/// be read back without touching the other one.
#[cfg(windows)]
struct TargetRing {
    ring: SharedCanvasRing,
    /// What each slot holds: the canvas content generation it was last copied at, with the shape it
    /// was copied from. A publication may skip its copy only when its slot's entry still describes
    /// the canvas (`may_skip_publication`). R2b of `AUDIT-RENDER-PIPELINE.md`.
    content: [Option<SlotContent>; RING_SIZE],
}

/// The canvas format. Ring slots use the same format (a slot copy is a plain texel copy), and a
/// publication's freshness carries it so a format change can never be skipped (R2b).
#[cfg(windows)]
const CANVAS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// Bytes of a BGRA8 canvas texture: what a released canvas gives back (R14).
///
/// 2560x1440 = 14,745,600 (~15 MB), 1920x1080 and 1080x1920 = 8,294,400 (~8 MB) each.
pub const fn canvas_texture_size(width: u32, height: u32) -> u64 {
    width as u64 * height as u64 * 4
}

/// What a shared ring slot holds: the canvas **content generation** it was last copied at (or drawn
/// at), and the canvas shape. A generation is bumped by `canvas_changed` for everything that can
/// change canvas pixels, so a mismatching entry means "copy".
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotContent {
    generation: u64,
    size: (u32, u32),
    format: wgpu::TextureFormat,
}

/// R2b's predicate: a publication may skip its copy **only** when the slot already holds the canvas
/// picture of `now` — same content generation, same size, same format. Any doubt (including "no
/// entry": a new ring, a resize, a disabled target) copies. No "0 damaged tiles" shortcut: the
/// generation is the only evidence.
#[cfg(windows)]
fn may_skip_publication(held: Option<SlotContent>, now: SlotContent) -> bool {
    matches!(held, Some(held) if held == now)
}

/// B4 step 1: the picture a preview side render last published, with the inputs it was drawn from.
///
/// The studio pane is a staging view, and a staging scene is still most of the time: recomposing the
/// same layers 30 times a second is 30 submits, 30 ring publications and 30 full-canvas clears for
/// one picture. While `inputs` still describes the layers handed in, the slot the ring published is
/// the picture those layers produce, so the compose is skipped and that publication stands.
///
/// Invalidated by anything that changes the picture:
/// - a source (frame identity or size), a transform, or a filter plan: `same_inputs` compares all
///   of them, exactly as the program's memo does;
/// - the caller's chain serial ([`SideMemo::serial`]): an accepted edit whose plan compares equal
///   (a LUT file rewritten in place at the same path) still has to redraw;
/// - a scene/settings change: it arrives as different layers (or a different ring generation);
/// - the ring's generation: `generation` must still match the ring being composed into, so a
///   re-enable, a resize/rebuild and a device loss (which builds a new compositor, hence a new memo)
///   all start from a full compose;
/// - the target's publication: no published slot means nothing to reuse.
#[cfg(windows)]
struct SideMemo {
    /// Generation of the ring that holds the reused publication.
    generation: u64,
    /// The caller's serial the reused picture was drawn for. Studio mode has no such notion and
    /// composes with `0`; the filters pane's A/B passes its staged-chain serial, so an edit that
    /// leaves every layer input equal — a `.cube` rewritten in place, FILTERS-AB's finding 4 —
    /// still forces one compose instead of serving the old picture ([`Self::compose_side_serial`]).
    serial: u64,
    /// What the reused picture was drawn from (`crate::inputs_of`).
    inputs: crate::Inputs,
}

/// One tile of the multiview sheet: the picture for one cell of the grid, in sheet pixels.
///
/// Tier (b) of `docs/archive/wip/perf/MULTIVIEW-DESIGN.md` 4.3. The sheet is a single ring at the tile-grid
/// size (`columns * tile_w` by `rows * tile_h`); every tile's picture is drawn into its own cell, so
/// the grid can show a different source per tile while the programme compose is untouched. It is
/// deliberately **not** a [`CanvasTarget`]: it is allocated at a size the compositor does not own,
/// it has no `force_base` term, and nothing else publishes into it.
pub struct MultiviewTile<'a> {
    /// Row-major cell index (`%` columns picks the column, `/` picks the row).
    pub index: u32,
    /// The cell's rectangle in the sheet, in sheet pixels: `[x, y, width, height]`.
    pub cell: [u32; 4],
    /// The caller's per-tile serial: a new value redraws this cell even when every layer input
    /// compares equal (the [`SideMemo`] rule, per cell).
    pub serial: u64,
    /// The tile's picture. A one-item scene has one layer; the transform already places it in
    /// `cell` (sheet pixels), so the sheet's prepare sees the sheet as its canvas.
    pub layers: &'a [Layer<'a>],
}

/// One cell's memo entry: what the cell's pixels were drawn from (the [`SideMemo`] rule, per cell).
/// One cell's memo entry: what the cell's pixels were drawn from (the [`SideMemo`] rule, per cell).
#[cfg(windows)]
struct TileMemo {
    /// Ring slot the pixels live in: the three slots rotate, so a cell drawn into slot 0 is not in
    /// slot 1 until it is drawn there.
    slot: usize,
    /// Row-major cell index.
    index: u32,
    /// The cell's rectangle in the sheet: a tile moved to another cell redraws.
    cell: [u32; 4],
    /// The caller's per-tile serial.
    serial: u64,
    /// Generation of the sheet ring that holds the reused cell.
    generation: u64,
    /// The inputs the cell's pixels were drawn from (`crate::inputs_of`).
    inputs: crate::Inputs,
}

/// The multiview grid's sheet ring and its per-cell memo.
///
/// One ring serves all tiles: the cells are regions of one texture, so the shell takes **one** lease
/// and samples each tile's cell with its own uv — the item T0 already draws, with a per-cell uv.
#[cfg(windows)]
struct TileSheet {
    ring: SharedCanvasRing,
    /// Sheet size in pixels (`columns * tile_w` by `rows * tile_h`).
    size: (u32, u32),
    /// Per-cell memos, for the cells the last published sheet drew.
    memo: Vec<TileMemo>,
    /// The last published slot, handed back when no cell changed (nothing is composed).
    last: Option<SharedPreview>,
    /// GPU time of the last sheet pass that could be read, and the cells that pass drew.
    last_ms: Option<f32>,
    drawn: u32,
}

/// What the pipeline was asked to do, counted per composition (D8's counts).
///
/// All fields are plain integers: a sample is `Copy`, so collecting counters never allocates. Work
/// counters accumulate between [`GpuCompositor::take_pipeline_counters`] calls; the gauge fields
/// ([`Self::encoder_sessions`], [`Self::encoder_groups`], [`Self::encoder_consumers`] and the VRAM
/// estimate) describe the moment of the call.
///
/// `canvas_copies` is the number of `copy_texture_to_texture` calls (the D3D12 `CopyResource` on the
/// queue) that copy the finished canvas into an encoder slot. `encoder_conversions`,
/// `video_processor_blits`, `encoder_dropped_frames`, `frame_repeats`, `repeat_copies`,
/// `idle_holds` and `skipped_frames` come from the encoder side (the conversion rings and the
/// encoder threads), so they trail the render thread by a frame or two.
///
/// Three program-canvas counters answer "what did one frame actually cost" (R11): `compose_passes`
/// counts submissions (kept under that name because every `pipeline-budget` baseline keys on it),
/// `compose_draws` counts frames that really drew, and `compose_skips` counts frames the ring's rate
/// gate served from the previous picture. `ring_publishes` / `ring_gated` split the ring's own
/// frames into "a slot was handed out" and "the rate gate suppressed it".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineCounters {
    /// Render passes over the canvas (one per `record`, so a pipelined prime counts two submits;
    /// R11: read it as *submissions*).
    pub compose_passes: u64,
    /// The subset of [`Self::compose_passes`] that actually began a pass and drew: a tile-mode frame
    /// with no damaged tiles, and the copy-out half of a pipeline prime, are submissions only. A
    /// transition counts its two scene pictures and the mix (R11).
    pub compose_draws: u64,
    /// Program-canvas frames the ring's rate gate served from the previous picture instead of
    /// composing (R1). Counted by the render loop, because the gate is the loop's decision, not the
    /// compositor's — [`Self::compose_draws`] falls by the same amount, which is what makes R1's win
    /// visible in the one line a reviewer reads.
    pub compose_skips: u64,
    /// Full-screen filter passes (`GpuFilter`s run over a layer), one per filter.
    pub filter_passes: u64,
    /// Filter parameter buffers created (R4). Steady state: 0 — the groups share one buffer behind
    /// a dynamic offset, allocated once and grown on demand.
    pub filter_buffers_created: u64,
    /// Filter bind groups created (R4). 0 on a steady frame for a layer whose source texture did
    /// not change; a live source needs one per frame because the bind group holds its view.
    pub filter_bind_groups_created: u64,
    /// Layer bind groups created. 0 on a steady frame while the source's texture (and its view)
    /// stays in the compositor's cache or spare pool: the view is the slot, so a resampled source
    /// reuses the same group instead of allocating one per frame (AUDIT-CPU §6, lever D5).
    pub layer_bind_groups_created: u64,
    /// Queue writes of the filter parameters (R4). 0 when no group's parameters changed; one per
    /// frame that changed any of them.
    pub filter_param_writes: u64,
    /// Transition mask uploads (R3): a luma wipe's map is uploaded once per transition, not once per
    /// frame, because the pass compares the map's process-unique version.
    pub mask_uploads: u64,
    /// NV12 conversion render passes (two per conversion: luma and chroma).
    pub nv12_passes: u64,
    /// Ingest conversion passes: an NV12 source converted to BGRA before compositing.
    pub source_nv12_passes: u64,
    /// Canvas -> encoder slot copies (`copy_texture_to_texture`, one per encoder per frame), plus
    /// the full-canvas blit into a shared-preview ring slot when damage tiles are active.
    pub canvas_copies: u64,
    /// NVENC worker `CopyResource`s for repeated frames (one per repeat, an upper bound).
    pub repeat_copies: u64,
    /// Picture read-backs queued for the CPU (BGRA, preview, or one NV12 frame).
    pub readbacks: u64,
    /// The part of [`Self::readbacks`] that is the full BGRA picture. When a fused NV12 pass
    /// serves every encoder (P1-1) this is zero: no frame is copied back as BGRA at all.
    pub bgra_readbacks: u64,
    /// Timestamp query resolves (plus the copy into the slot's read buffer) recorded per
    /// composition. Zero unless GPU timestamp collection is on
    /// ([`GpuCompositor::set_timestamp_collection`]).
    pub timestamp_resolves: u64,
    /// Timestamp buffers mapped and read back when a frame is collected. Zero unless collection is
    /// on; together with [`Self::timestamp_resolves`] this proves a composition did no timestamp
    /// work at all.
    pub timestamp_reads: u64,
    /// `VideoProcessorBlt` calls that actually wrote an NV12 slot, from the conversion rings. With
    /// B1 this is one per conversion group per fed frame (not one per session), and it trails the
    /// render thread by a frame or two.
    pub video_processor_blits: u64,
    /// Fresh pictures submitted to an encoder (`GpuEncoder::submitted`).
    pub encode_submits: u64,
    /// Frames encoded again because no new picture was composed (static scenes / catch-up).
    pub frame_repeats: u64,
    /// Ticks a static-holding Link kept the last picture without encoding.
    pub idle_holds: u64,
    /// Frames the render thread left out because the encoder was behind.
    pub skipped_frames: u64,
    /// Compositions that reused the cached static prefix (B4).
    pub prefix_hits: u64,
    /// Compositions with no usable static prefix (first frame, a change, or an unsafe scene).
    pub prefix_misses: u64,
    /// Static-prefix precompose passes (one per cache miss that built a prefix).
    pub prefix_builds: u64,
    /// Prefix textures allocated (R5): the first build and the first build after a canvas resize.
    /// A rebuild at the same size re-renders into the texture it already has.
    pub prefix_reallocations: u64,
    /// Ring publications that copied the canvas into the slot (R2b).
    pub publication_copies: u64,
    /// Ring publications whose slot already held the picture (same content generation), so the
    /// **copy** was skipped (R2b) — a publication still happened. Printed as `reused`, not
    /// `skipped`, because "skipped publication" means the other thing
    /// ([`Self::ring_gated`]). A skip is only ever taken when the slot's bytes are proven current.
    pub publication_skips: u64,
    /// Program-ring publications: frames the target was due and live, so a slot was handed to its
    /// consumers. A publication that reused its slot ([`Self::publication_skips`]) counts here too;
    /// the two are different questions (did it publish / did it copy).
    pub ring_publishes: u64,
    /// Program-ring frames the rate gate suppressed: the ring is requested but this is not one of
    /// its due frames, so nothing was published. [`Self::compose_skips`] is the part of these that
    /// also skipped the composition (the ring was the program picture's only consumer); the rest
    /// were composed for another consumer that needed the frame.
    pub ring_gated: u64,
    /// Preview pipelines compiled (R6): one per target format for the compositor's life.
    pub preview_pipelines_created: u64,
    /// Growable buffers that had to (re)allocate: 0 on a steady frame (R8, the counter).
    pub scratch_growths: u64,
    /// Preview textures allocated: one per preview size the pass is asked for.
    pub preview_targets_created: u64,
    /// Preview passes that **cleared** their target before drawing: the dead fill this change takes
    /// away (0.52 MB per preview frame at 480x270, 0.92 MB at 640x360). Zero after it, because the
    /// quad covers every texel (`PREVIEW_CLEAR`); a non-zero reading means a clear crept back in.
    pub preview_clears: u64,
    /// Layer quads drawn into the canvas (the cached prefix counts as one). Offscreen prefix
    /// precompose draws are not included; compare with `compose_passes` to see the work saved.
    /// In tile mode a layer that overlaps several damaged tiles is counted once per tile.
    pub layer_draws: u64,
    /// Compositions that redrew only damaged tiles (B3).
    pub damage_tile_frames: u64,
    /// Tiles redrawn: damaged tiles on a tile-mode frame, every tile on a full-compose fallback.
    pub damage_tiles_drawn: u64,
    /// The part of `damage_tiles_drawn` that came from full-compose fallbacks (whole canvases).
    pub damage_fallback_tiles: u64,
    /// Compositions that fell back to a full-canvas redraw while damage tracking was enabled
    /// (first frame, a changed static prefix, an unsafe layer, or damage covering half the canvas).
    pub damage_full_fallbacks: u64,
    /// Tiles considered across all composed frames (`damage_tile_frames` x the canvas's tiles). The
    /// accurate denominator for the damaged fraction when several canvases are aggregated.
    pub damage_canvas_tiles_sum: u64,
    /// Tiles in the canvas (gauge).
    pub damage_canvas_tiles: u64,
    /// Layers in the static prefix cached by the last composition (gauge).
    pub prefix_layers: u64,
    /// Live in-process encoder sessions on this compositor (gauge). With B1 one conversion group
    /// may run more than one session (stream + record with different profiles at the same size).
    pub encoder_sessions: u64,
    /// Canvas -> encoder BGRA slot copies from [`GpuCompositor::feed_encoders`] (work). One per
    /// conversion group per composited frame (P0-2 / D1-A), or none in the D1-B slot-sharing
    /// prototype ([`Self::encoder_direct_composes`]); the shared-preview blit is not included, so
    /// `encoder_slot_copies / encoder_groups` is the copies per group.
    pub encoder_slot_copies: u64,
    /// Live conversion groups: one BGRA slot set, one BGRA→NV12 conversion and one NV12 ring,
    /// shared by every session in the group (B1, gauge).
    pub encoder_groups: u64,
    /// Outputs attached to those groups (gauge). More consumers than groups means sharing.
    pub encoder_consumers: u64,
    /// Frames queued for the groups' one conversion each (work). One per group per frame with an
    /// encoder picture, no matter how many sessions read it; `video_processor_blits` counts the
    /// ones that actually wrote an NV12 slot.
    pub encoder_conversions: u64,
    /// Frames the conversion ring resolved without a picture because no NV12 slot was free in
    /// time (work). A session repeats its last picture for each of them.
    pub encoder_dropped_frames: u64,
    /// Frames the D1-B prototype composed straight into a group's slot, removing the copy (work).
    pub encoder_direct_composes: u64,
    /// Encoder slot textures: conversion groups x BGRA slots x canvas (gauge).
    pub vram_encoder_bytes: u64,
    /// NVENC NV12 rings (shared per conversion group) plus the compositor's NV12 conversion
    /// targets and read-back buffers (gauge).
    pub vram_nv12_bytes: u64,
    /// Pooled BGRA and NV12 conversion textures kept for reuse (gauge).
    pub vram_spare_bytes: u64,
    /// The compositor's own canvas-shaped render targets: the persistent canvas, the CPU preview
    /// target, and a transition's two scratch pictures and its mask (gauge, R9). These were missing
    /// from the gauge, which made `pipeline-budget`'s VRAM row under-report the app by a canvas.
    pub vram_canvas_bytes: u64,
    /// Targets that exist because tiling/filtering is on: the B4 static-prefix texture and the
    /// B5/`Fx` filter pool (gauge, R9). LUT 3D textures are not counted.
    pub vram_cache_bytes: u64,
    /// Live source textures: every layer's and sprite's picture in the compositor's source cache, and
    /// the NV12 planes an NV12 source needed (gauge, AUDIT-VRAM V1). These are the largest thing on
    /// screen - 8 x 4K is 253 MB - and they were the one class the gauge reported as 0, so
    /// `pipeline-budget` under-reported a scene of large sources by everything on it.
    pub vram_sources_bytes: u64,
    /// Total of all six terms above (encoder slots + NVENC NV12 pool + spare pools + the canvas
    /// targets + the prefix/filter caches + the live source textures). This is the number
    /// `pipeline-budget` gates on.
    pub vram_bytes: u64,
    /// The BGRA canvas read-back slots, allocated on demand (#25, gauge). These buffers are
    /// `COPY_DST | MAP_READ` **host-visible** memory, not VRAM, so they are deliberately kept out of
    /// [`Self::vram_bytes`] (its six terms are GPU allocations only). Reported here so a reader can
    /// still see what a session with a BGRA consumer really holds: 0 with no consumer, and
    /// 2 x padded canvas (`HUNT-RSS` §5: "2 BGRA host-visible") once one appears.
    pub host_readback_bytes: u64,
    /// Allocated BGRA read-back slots (0 or 2 today), the companion count for
    /// [`Self::host_readback_bytes`] (gauge).
    pub host_readback_slots: u64,
    /// Encoder stat sweeps (`poll_encoder_stats` calls): work, not a gauge. One per frame **while a
    /// group is attached** and 0 when none is (R9: an idle compositor used to sweep the empty list
    /// every frame); it used to run twice per encoding frame (the encode tick and the counter take).
    pub encoder_polls: u64,
    /// VRAM pool walks (`vram_estimate`'s loops over the encoder groups, the spare pools and the
    /// NV12 read-back buffers). 0 on an idle compositor: with no group, no NV12 target and no spare
    /// buffer the three terms are zero by construction, so the walk is skipped (R9).
    pub vram_walks: u64,
    /// Canvas size the compositor is composing at this instant (gauge).
    pub compose_width: u32,
    pub compose_height: u32,
    /// The output-scale mode the NV12 pass resolved to (a gauge): 0 bilinear (one tap), 1 bicubic,
    /// 2 lanczos, 3 point, 4 area (Q1). Reported so a log line says which one was used.
    pub nv12_filter: u8,
}

/// A short name for [`PipelineCounters::nv12_filter`]'s value.
pub fn nv12_filter_name(mode: u8) -> &'static str {
    match mode {
        1 => "bicubic",
        2 => "lanczos",
        3 => "point",
        4 => "area",
        _ => "bilinear",
    }
}

impl PipelineCounters {
    /// Adds another sample's work into this one and leaves the gauges alone.
    pub fn add_work(&mut self, other: &Self) {
        self.compose_passes += other.compose_passes;
        self.compose_draws += other.compose_draws;
        self.compose_skips += other.compose_skips;
        self.filter_passes += other.filter_passes;
        self.filter_buffers_created += other.filter_buffers_created;
        self.filter_bind_groups_created += other.filter_bind_groups_created;
        self.layer_bind_groups_created += other.layer_bind_groups_created;
        self.filter_param_writes += other.filter_param_writes;
        self.mask_uploads += other.mask_uploads;
        self.nv12_passes += other.nv12_passes;
        self.source_nv12_passes += other.source_nv12_passes;
        self.canvas_copies += other.canvas_copies;
        self.repeat_copies += other.repeat_copies;
        self.readbacks += other.readbacks;
        self.bgra_readbacks += other.bgra_readbacks;
        self.timestamp_resolves += other.timestamp_resolves;
        self.timestamp_reads += other.timestamp_reads;
        self.video_processor_blits += other.video_processor_blits;
        self.encode_submits += other.encode_submits;
        self.frame_repeats += other.frame_repeats;
        self.idle_holds += other.idle_holds;
        self.skipped_frames += other.skipped_frames;
        self.prefix_hits += other.prefix_hits;
        self.prefix_misses += other.prefix_misses;
        self.prefix_builds += other.prefix_builds;
        self.prefix_reallocations += other.prefix_reallocations;
        self.publication_copies += other.publication_copies;
        self.publication_skips += other.publication_skips;
        self.ring_publishes += other.ring_publishes;
        self.ring_gated += other.ring_gated;
        self.scratch_growths += other.scratch_growths;
        self.preview_pipelines_created += other.preview_pipelines_created;
        self.preview_targets_created += other.preview_targets_created;
        self.preview_clears += other.preview_clears;
        self.layer_draws += other.layer_draws;
        self.damage_tile_frames += other.damage_tile_frames;
        self.damage_tiles_drawn += other.damage_tiles_drawn;
        self.damage_fallback_tiles += other.damage_fallback_tiles;
        self.damage_full_fallbacks += other.damage_full_fallbacks;
        self.damage_canvas_tiles_sum += other.damage_canvas_tiles_sum;
        self.encoder_slot_copies += other.encoder_slot_copies;
        self.encoder_conversions += other.encoder_conversions;
        self.encoder_dropped_frames += other.encoder_dropped_frames;
        self.encoder_direct_composes += other.encoder_direct_composes;
        self.encoder_polls += other.encoder_polls;
        self.vram_walks += other.vram_walks;
    }

    /// Adds another sample's work into this one. Gauges take `other`'s value: they describe an
    /// instant, not a sum, so this doubles as "remember the latest resource footprint". Sum work
    /// from several compositors with [`Self::add_work`] first, then set their gauges explicitly.
    pub fn accumulate(&mut self, other: &Self) {
        self.add_work(other);
        self.damage_canvas_tiles = other.damage_canvas_tiles;
        self.prefix_layers = other.prefix_layers;
        self.encoder_sessions = other.encoder_sessions;
        self.encoder_groups = other.encoder_groups;
        self.encoder_consumers = other.encoder_consumers;
        self.vram_encoder_bytes = other.vram_encoder_bytes;
        self.vram_nv12_bytes = other.vram_nv12_bytes;
        self.vram_spare_bytes = other.vram_spare_bytes;
        self.vram_canvas_bytes = other.vram_canvas_bytes;
        self.vram_cache_bytes = other.vram_cache_bytes;
        self.vram_sources_bytes = other.vram_sources_bytes;
        self.vram_bytes = other.vram_bytes;
        self.host_readback_bytes = other.host_readback_bytes;
        self.host_readback_slots = other.host_readback_slots;
        self.compose_width = other.compose_width;
        self.compose_height = other.compose_height;
        self.nv12_filter = other.nv12_filter;
    }

    /// The work done since `before`, with `self`'s gauges. Saturates, so a counter reset (a new
    /// compositor) can't make the difference wrap.
    pub fn since(&self, before: &Self) -> Self {
        Self {
            compose_passes: self.compose_passes.saturating_sub(before.compose_passes),
            compose_draws: self.compose_draws.saturating_sub(before.compose_draws),
            compose_skips: self.compose_skips.saturating_sub(before.compose_skips),
            filter_passes: self.filter_passes.saturating_sub(before.filter_passes),
            filter_buffers_created: self
                .filter_buffers_created
                .saturating_sub(before.filter_buffers_created),
            filter_bind_groups_created: self
                .filter_bind_groups_created
                .saturating_sub(before.filter_bind_groups_created),
            layer_bind_groups_created: self
                .layer_bind_groups_created
                .saturating_sub(before.layer_bind_groups_created),
            filter_param_writes: self
                .filter_param_writes
                .saturating_sub(before.filter_param_writes),
            mask_uploads: self.mask_uploads.saturating_sub(before.mask_uploads),
            nv12_passes: self.nv12_passes.saturating_sub(before.nv12_passes),
            source_nv12_passes: self
                .source_nv12_passes
                .saturating_sub(before.source_nv12_passes),
            canvas_copies: self.canvas_copies.saturating_sub(before.canvas_copies),
            repeat_copies: self.repeat_copies.saturating_sub(before.repeat_copies),
            encoder_slot_copies: self
                .encoder_slot_copies
                .saturating_sub(before.encoder_slot_copies),
            encoder_conversions: self
                .encoder_conversions
                .saturating_sub(before.encoder_conversions),
            encoder_dropped_frames: self
                .encoder_dropped_frames
                .saturating_sub(before.encoder_dropped_frames),
            encoder_direct_composes: self
                .encoder_direct_composes
                .saturating_sub(before.encoder_direct_composes),
            encoder_polls: self.encoder_polls.saturating_sub(before.encoder_polls),
            vram_walks: self.vram_walks.saturating_sub(before.vram_walks),
            readbacks: self.readbacks.saturating_sub(before.readbacks),
            bgra_readbacks: self.bgra_readbacks.saturating_sub(before.bgra_readbacks),
            timestamp_resolves: self
                .timestamp_resolves
                .saturating_sub(before.timestamp_resolves),
            timestamp_reads: self.timestamp_reads.saturating_sub(before.timestamp_reads),
            video_processor_blits: self
                .video_processor_blits
                .saturating_sub(before.video_processor_blits),
            encode_submits: self.encode_submits.saturating_sub(before.encode_submits),
            frame_repeats: self.frame_repeats.saturating_sub(before.frame_repeats),
            idle_holds: self.idle_holds.saturating_sub(before.idle_holds),
            skipped_frames: self.skipped_frames.saturating_sub(before.skipped_frames),
            prefix_hits: self.prefix_hits.saturating_sub(before.prefix_hits),
            prefix_misses: self.prefix_misses.saturating_sub(before.prefix_misses),
            prefix_builds: self.prefix_builds.saturating_sub(before.prefix_builds),
            prefix_reallocations: self
                .prefix_reallocations
                .saturating_sub(before.prefix_reallocations),
            publication_copies: self
                .publication_copies
                .saturating_sub(before.publication_copies),
            publication_skips: self
                .publication_skips
                .saturating_sub(before.publication_skips),
            ring_publishes: self.ring_publishes.saturating_sub(before.ring_publishes),
            ring_gated: self.ring_gated.saturating_sub(before.ring_gated),
            scratch_growths: self.scratch_growths.saturating_sub(before.scratch_growths),
            preview_pipelines_created: self
                .preview_pipelines_created
                .saturating_sub(before.preview_pipelines_created),
            preview_targets_created: self
                .preview_targets_created
                .saturating_sub(before.preview_targets_created),
            preview_clears: self.preview_clears.saturating_sub(before.preview_clears),
            layer_draws: self.layer_draws.saturating_sub(before.layer_draws),
            damage_tile_frames: self
                .damage_tile_frames
                .saturating_sub(before.damage_tile_frames),
            damage_tiles_drawn: self
                .damage_tiles_drawn
                .saturating_sub(before.damage_tiles_drawn),
            damage_fallback_tiles: self
                .damage_fallback_tiles
                .saturating_sub(before.damage_fallback_tiles),
            damage_full_fallbacks: self
                .damage_full_fallbacks
                .saturating_sub(before.damage_full_fallbacks),
            damage_canvas_tiles_sum: self
                .damage_canvas_tiles_sum
                .saturating_sub(before.damage_canvas_tiles_sum),
            ..*self
        }
    }

    /// A compact per-frame summary (allocates: call it only when logging).
    pub fn summary(&self, frames: u64) -> String {
        let n = frames.max(1) as f64;
        let per = |v: u64| v as f64 / n;
        let mb = |v: u64| v as f64 / (1024.0 * 1024.0);
        format!(
            "compose {}x{}, compose passes {:.2} ({:.2} draws), layer draws {:.2}, filter passes {:.2}, filter resources {} buffers / {} binds / {} writes, mask uploads {}, nv12 filter {}, nv12 passes {:.2}, source nv12 {:.2}, canvas copies {:.2}, \
             slot copies {:.2} ({} groups, {} consumers, {} conversions, {} dropped, {} direct), repeat copies {:.2}, \
             readbacks {:.2} (bgra {:.2}), ts resolves {:.2}, ts reads {:.2}, vp blits {:.2}, encode submits {:.2}, repeats {:.2}, idle {:.2}, skipped {:.2}, \
             prefix hits {:.2} ({} layers), misses {:.2}, builds {:.2} ({} reallocations), publication copies {}, reused {}, program ring {} published, {} gated, {} composes skipped, preview pipelines {}, preview targets {}, preview clears {:.2}, encoder polls {:.2}, vram walks {:.2}, scratch growths {}, \
             damage {:.2} tiles/frame over {} frames ({:.2}% of {} tiles), fallbacks {:.2}, \
             sessions {}, vram {:.0} MB (encoder {:.0} / nv12 {:.0} / spare {:.0}) + canvas {:.0} MB, cache {:.0} MB, sources {:.0} MB, host readback {:.1} MB ({} slots), layer bind groups created {}",
            self.compose_width,
            self.compose_height,
            per(self.compose_passes),
            per(self.compose_draws),
            per(self.layer_draws),
            per(self.filter_passes),
            self.filter_buffers_created,
            self.filter_bind_groups_created,
            self.filter_param_writes,
            self.mask_uploads,
            nv12_filter_name(self.nv12_filter),
            per(self.nv12_passes),
            per(self.source_nv12_passes),
            per(self.canvas_copies),
            per(self.encoder_slot_copies),
            self.encoder_groups,
            self.encoder_consumers,
            per(self.encoder_conversions),
            self.encoder_dropped_frames,
            per(self.encoder_direct_composes),
            per(self.repeat_copies),
            per(self.readbacks),
            per(self.bgra_readbacks),
            per(self.timestamp_resolves),
            per(self.timestamp_reads),
            per(self.video_processor_blits),
            per(self.encode_submits),
            per(self.frame_repeats),
            per(self.idle_holds),
            per(self.skipped_frames),
            per(self.prefix_hits),
            self.prefix_layers,
            per(self.prefix_misses),
            per(self.prefix_builds),
            self.prefix_reallocations,
            self.publication_copies,
            self.publication_skips,
            self.ring_publishes,
            self.ring_gated,
            self.compose_skips,
            self.preview_pipelines_created,
            self.preview_targets_created,
            per(self.preview_clears),
            per(self.encoder_polls),
            per(self.vram_walks),
            self.scratch_growths,
            if self.damage_tile_frames > 0 {
                self.damage_tiles_drawn
                    .saturating_sub(self.damage_fallback_tiles) as f64
                    / self.damage_tile_frames as f64
            } else {
                0.0
            },
            self.damage_tile_frames,
            if self.damage_tile_frames > 0 && self.damage_canvas_tiles_sum > 0 {
                self.damage_tiles_drawn as f64 / self.damage_canvas_tiles_sum as f64 * 100.0
            } else {
                0.0
            },
            self.damage_canvas_tiles,
            per(self.damage_full_fallbacks),
            self.encoder_sessions,
            mb(self.vram_bytes),
            mb(self.vram_encoder_bytes),
            mb(self.vram_nv12_bytes),
            mb(self.vram_spare_bytes),
            mb(self.vram_canvas_bytes),
            mb(self.vram_cache_bytes),
            mb(self.vram_sources_bytes),
            mb(self.host_readback_bytes),
            self.host_readback_slots,
            self.layer_bind_groups_created,
        )
    }
}

impl std::ops::AddAssign for PipelineCounters {
    fn add_assign(&mut self, rhs: Self) {
        self.accumulate(&rhs);
    }
}

const SHADER: &str = r#"
struct Params {
    center: vec4<f32>,   // centre x, y (canvas px), half width, half height
    uv: vec4<f32>,       // u0, v0, u1, v1
    opacity: vec4<f32>,  // x = opacity, y = cos, z = sin, w = 1 if rotated (soft edges)
    canvas: vec4<f32>,   // canvas width, height
    mode: vec4<f32>,     // x = scale filter, y = blend mode (see ScaleFilter / BlendMode)
};
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    let fx = f32(i & 1u);
    let fy = f32((i >> 1u) & 1u);
    // Rotated quads grow by a pixel so their edges can be antialiased.
    let pad = p.opacity.w;
    let half = p.center.zw + vec2<f32>(pad, pad);
    let local = vec2<f32>(mix(-half.x, half.x, fx), mix(-half.y, half.y, fy));
    let c = p.opacity.y;
    let s = p.opacity.z;
    let px = p.center.xy + vec2<f32>(local.x * c - local.y * s, local.x * s + local.y * c);
    var o: VsOut;
    o.pos = vec4<f32>(px.x / p.canvas.x * 2.0 - 1.0, 1.0 - px.y / p.canvas.y * 2.0, 0.0, 1.0);
    // UV extrapolated over the padding (the sampler clamps).
    let t = (local + p.center.zw) / (2.0 * p.center.zw);
    o.uv = vec2<f32>(mix(p.uv.x, p.uv.z, t.x), mix(p.uv.y, p.uv.w, t.y));
    o.local = local;
    return o;
}

// Source texels covered by one output pixel. Above ~1.25 a single bilinear tap skips texels (thin
// lines vanish or shimmer), so shrunk layers average an n x n grid of taps over the pixel's footprint
// (premultiplied, so transparent edges don't bleed). 1:1 and upscaled layers keep the single tap.
fn shrink_sample(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    let r = max(length(dx * dims), length(dy * dims));
    if (r <= 1.25) {
        return textureSampleLevel(tex, samp, uv, 0.0);
    }
    let n = i32(min(ceil(r), 8.0));
    let inv = 1.0 / f32(n);
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < n; j = j + 1) {
        for (var k = 0; k < n; k = k + 1) {
            let o = (vec2<f32>(f32(k), f32(j)) + 0.5) * inv - 0.5;
            let s = textureSampleLevel(tex, samp, uv + dx * o.x + dy * o.y, 0.0);
            acc = acc + vec4<f32>(s.rgb * s.a, s.a);
        }
    }
    acc = acc * (inv * inv);
    if (acc.a <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(acc.rgb / acc.a, acc.a);
}

fn texel_at(ip: vec2<i32>, d: vec2<i32>) -> vec4<f32> {
    return textureLoad(tex, clamp(ip, vec2<i32>(0, 0), d - vec2<i32>(1, 1)), 0);
}

fn texel(ip: vec2<i32>) -> vec4<f32> {
    return texel_at(ip, vec2<i32>(textureDimensions(tex)));
}

// Catmull-Rom.
fn cubic_w(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1.0) {
        return 1.5 * a * a * a - 2.5 * a * a + 1.0;
    }
    if (a < 2.0) {
        return -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0;
    }
    return 0.0;
}

fn lanczos_w(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1e-5) {
        return 1.0;
    }
    if (a >= 3.0) {
        return 0.0;
    }
    let px = 3.14159265 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

// Bicubic (4 x 4 taps) or Lanczos-3 (6 x 6), premultiplied so transparent edges don't bleed.
fn kernel_sample(uv: vec2<f32>, lanczos: bool) -> vec4<f32> {
    // The texel size is queried once per fragment, not once per tap, and the horizontal weights
    // are evaluated once per column instead of once per (row, column) pair: 6 kernel evaluations
    // (12 `sin`) instead of 36 (72) for Lanczos. The weights are the same expressions on the same
    // inputs, multiplied and summed in the same order, so the picture is bit-identical.
    let dims = textureDimensions(tex);
    let d = vec2<f32>(dims);
    let di = vec2<i32>(dims);
    let pos = uv * d - 0.5;
    let base = floor(pos);
    let ib = vec2<i32>(base);
    let f = pos - base;
    let r = select(1, 2, lanczos);
    var wx: array<f32, 6>;
    for (var k = -r; k <= r + 1; k = k + 1) {
        wx[k + 2] = select(cubic_w(f32(k) - f.x), lanczos_w(f32(k) - f.x), lanczos);
    }
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var j = -r; j <= r + 1; j = j + 1) {
        let wy = select(cubic_w(f32(j) - f.y), lanczos_w(f32(j) - f.y), lanczos);
        for (var k = -r; k <= r + 1; k = k + 1) {
            let w = wy * wx[k + 2];
            let s = texel_at(ib + vec2<i32>(k, j), di);
            acc = acc + vec4<f32>(s.rgb * s.a, s.a) * w;
            wsum = wsum + w;
        }
    }
    acc = acc / max(wsum, 1e-5);
    let a = clamp(acc.a, 0.0, 1.0);
    if (a <= 0.0) {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(clamp(acc.rgb / max(acc.a, 1e-5), vec3<f32>(0.0), vec3<f32>(1.0)), a);
}

@fragment
fn fs(i: VsOut) -> @location(0) vec4<f32> {
    // Derivatives must be taken in uniform control flow, before any branch.
    let dx = dpdx(i.uv);
    let dy = dpdy(i.uv);
    var c: vec4<f32>;
    switch u32(p.mode.x + 0.5) {
        case 1u: {
            c = texel(vec2<i32>(floor(i.uv * vec2<f32>(textureDimensions(tex)))));
        }
        case 2u: {
            c = textureSampleLevel(tex, samp, i.uv, 0.0);
        }
        case 3u: {
            c = kernel_sample(i.uv, false);
        }
        case 4u: {
            c = kernel_sample(i.uv, true);
        }
        default: {
            c = shrink_sample(i.uv, dx, dy);
        }
    }
    var cover = 1.0;
    if (p.opacity.w > 0.0) {
        let d = p.center.zw - abs(i.local);
        cover = clamp(min(d.x, d.y) + 0.5, 0.0, 1.0);
    }
    let a = c.a * p.opacity.x * cover;
    let blend = u32(p.mode.y + 0.5);
    if (blend == 0u) {
        return vec4<f32>(c.rgb, a);
    }
    // Multiply and Darken fade towards white (no change); the rest are premultiplied.
    if (blend == 4u || blend == 6u) {
        return vec4<f32>(mix(vec3<f32>(1.0), c.rgb, a), a);
    }
    return vec4<f32>(c.rgb * a, a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    center: [f32; 4],
    uv: [f32; 4],
    opacity: [f32; 4],
    canvas: [f32; 4],
    mode: [f32; 4],
}

/// The layer pipeline for one blend mode. The canvas alpha is never touched (it stays opaque, like
/// the CPU path); colour uses fixed-function blending, with the shader shaping its output to suit.
fn composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    mode: ferrous_core::BlendMode,
) -> wgpu::RenderPipeline {
    use ferrous_core::BlendMode as M;
    use wgpu::{BlendFactor as F, BlendOperation as O};
    let c = |src_factor, dst_factor, operation| wgpu::BlendComponent {
        src_factor,
        dst_factor,
        operation,
    };
    let color = match mode {
        M::Normal => c(F::SrcAlpha, F::OneMinusSrcAlpha, O::Add),
        M::Additive => c(F::One, F::One, O::Add),
        M::Subtract => c(F::One, F::One, O::ReverseSubtract),
        M::Screen => c(F::OneMinusDst, F::One, O::Add),
        M::Multiply => c(F::Dst, F::Zero, O::Add),
        M::Lighten => c(F::One, F::One, O::Max),
        M::Darken => c(F::One, F::One, O::Min),
    };
    layer_pipeline(device, layout, module, color, mode as u8)
}

/// The monochrome-cursor pipeline: the same shader and layout, with the hardware cursor's
/// destination-inverting blend (`src * (1 - dst) + dst * (1 - srcA)`), which turns the cursor
/// encoding's opaque white into an inversion of the desktop.
fn invert_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
) -> wgpu::RenderPipeline {
    use wgpu::{BlendFactor as F, BlendOperation as O};
    layer_pipeline(
        device,
        layout,
        module,
        wgpu::BlendComponent {
            src_factor: F::OneMinusDst,
            dst_factor: F::OneMinusSrcAlpha,
            operation: O::Add,
        },
        // Same cache identity as the last ordinary pipeline (the cache key is the descriptor; the
        // label only matters for debugging).
        u8::MAX,
    )
}

fn layer_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    module: &wgpu::ShaderModule,
    color: wgpu::BlendComponent,
    mode: u8,
) -> wgpu::RenderPipeline {
    use wgpu::BlendFactor as F;
    let alpha = wgpu::BlendComponent {
        src_factor: F::Zero,
        dst_factor: F::One,
        operation: wgpu::BlendOperation::Add,
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if mode == u8::MAX {
            "composite invert"
        } else {
            "composite"
        }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Bgra8Unorm,
                blend: Some(wgpu::BlendState { color, alpha }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

/// Checks once whether NVIDIA's encoder can run inside Ferrous on the compositor's own D3D12 device
/// (the first step towards zero-copy encoding); the answer goes to the log.
#[cfg(windows)]
fn probe_nvenc(device: &wgpu::Device) {
    use windows::core::Interface;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: the hal device is only borrowed for the duration of the probe, which opens and
        // closes its encode session before returning.
        unsafe {
            if let Some(hal) = device.as_hal::<wgpu::hal::api::Dx12>() {
                ferrous_nvenc::probe(hal.raw_device().as_raw());
            }
        }
    });
}

/// Pixel format of the canvas that an encoder group reads. BGRA8 today; the enum keeps the group
/// key open for an NV12 feed (B1's shared conversion ring) without changing the key's shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EncoderSlotFormat {
    Bgra8Unorm,
}

impl EncoderSlotFormat {
    /// Bytes per pixel of a slot in this format.
    pub const fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::Bgra8Unorm => 4,
        }
    }
}

/// The output group key (D1-A/P0-2): what must match before encoders can share one BGRA canvas
/// slot.
///
/// It is deliberately small and owned by the compositor: the input size and pixel format. It says
/// nothing about the encoding settings or the output size; those live in the conversion ring's own
/// key (B1) and in the session identity ([`ferrous_nvenc::share::ConfigHash`]). Two outputs with
/// the same key share one canvas copy and one BGRA→NV12 conversion, and may still run separate
/// sessions. See [`EncoderGroupOptions`] and [`GpuCompositor::add_encoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EncoderGroupKey {
    pub width: u32,
    pub height: u32,
    pub format: EncoderSlotFormat,
}

impl EncoderGroupKey {
    /// The key for a BGRA8 canvas of this size (the only format the compositor produces today).
    pub const fn bgra(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            format: EncoderSlotFormat::Bgra8Unorm,
        }
    }

    /// One slot of this key, in bytes (a VRAM estimate).
    pub const fn bytes_per_frame(self) -> u64 {
        self.width as u64 * self.height as u64 * self.format.bytes_per_pixel()
    }
}

/// Per-output options for [`GpuCompositor::add_encoder`]. They are not part of the session's
/// encoding identity (D5): the group records its own pace and queue policy for each consumer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderGroupOptions {
    /// Hold the last picture on unchanged frames instead of re-encoding it (a live link). This is a
    /// property of the encoder thread, so only outputs that agree may share a session.
    pub hold_static: bool,
    /// The output changes its bitrate while running: it can never share a session (D5), even when
    /// its static settings match. It still reads the group's shared conversion, so it gets its own
    /// session but not its own copy.
    pub dynamic_bitrate: bool,
    /// Bound on this consumer's unsent packet queue.
    pub queue_capacity: usize,
    /// What happens when that queue is full (drop the oldest, or the newest).
    pub overflow: ferrous_nvenc::share::OverflowPolicy,
}

impl EncoderGroupOptions {
    /// A recording or stream: repeats the last picture on a static scene, and drops the oldest
    /// unsent packet when its muxer falls behind.
    pub const fn new(hold_static: bool) -> Self {
        Self {
            hold_static,
            dynamic_bitrate: false,
            queue_capacity: 16,
            overflow: ferrous_nvenc::share::OverflowPolicy::DropOldest,
        }
    }

    pub const fn with_dynamic_bitrate(mut self, dynamic: bool) -> Self {
        self.dynamic_bitrate = dynamic;
        self
    }

    pub const fn with_queue_capacity(mut self, capacity: usize) -> Self {
        self.queue_capacity = capacity;
        self
    }

    pub const fn with_overflow(mut self, overflow: ferrous_nvenc::share::OverflowPolicy) -> Self {
        self.overflow = overflow;
        self
    }
}

/// An output attached to a compositor encoder group: its own bounded packet queue, the shared
/// session's stats and the group it joined.
///
/// Dropping the [`Consumer`](ferrous_nvenc::share::Consumer) inside detaches the output; the last
/// detach stops the session. The engine hands the consumer to the output's drain thread, never to
/// the render thread.
pub struct EncoderAttachment {
    /// The slot key the output was attached to (input size/format).
    pub key: EncoderGroupKey,
    /// Encoding identity of the session (`ferrous_nvenc::share::ConfigHash`).
    pub config_hash: u64,
    /// The shared session's counters.
    pub stats: Arc<ferrous_nvenc::Stats>,
    /// This output's packet queue.
    pub consumer: ferrous_nvenc::share::Consumer,
    /// Consumers attached to the group, including this one. `> 1` means the session is shared.
    pub session_consumers: usize,
    /// Whether this output joined an existing session (its muxer starts mid-stream and was sent a
    /// keyframe request).
    pub shared: bool,
    /// D1-B: slots are composed into directly (no canvas copy) for this compositor.
    pub slot_shared: bool,
}

/// Whether an encoder request may join a running group's session (P0-1/D5), before the session is
/// asked.
///
/// [`ferrous_nvenc::share::ConsumerHub::attach`] is the final authority; this predicate is kept pure
/// so the fallback rules are testable without a GPU: same slot key, same encoding identity (minus
/// the keyframe cadence, which `attach` checks), same hold-static behaviour, and no dynamic bitrate.
fn group_accepts(
    group_key: EncoderGroupKey,
    group_config: &ferrous_nvenc::Config,
    group_hold_static: bool,
    config: &ferrous_nvenc::Config,
    options: EncoderGroupOptions,
) -> bool {
    use ferrous_nvenc::share::ConfigHash;
    group_key == EncoderGroupKey::bgra(config.input.0, config.input.1)
        && !options.dynamic_bitrate
        && options.hold_static == group_hold_static
        && config.keyframe_interval_frames == group_config.keyframe_interval_frames
        && ConfigHash::of(config) == ConfigHash::of(group_config)
}

/// D1-B: compose straight into the group's slot instead of copying the canvas.
///
/// Opt-in. Measured 2026-12-05 at 1080p60 NVENC: enabling it removed both canvas copies
/// (`canvas copies 0`, `slot copies 0`) and 3D did **not** fall (13.1 % vs 10.5 %, and it loses B3
/// tile reuse), so the copies are not the cost. Keeping the copy path keeps tiling. Enable with
/// `FERROUS_ENCODER_SLOT_SHARED=1` for experiments.
fn slot_shared_enabled() -> bool {
    std::env::var("FERROUS_ENCODER_SLOT_SHARED").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// One conversion group (B1): a shared BGRA canvas ring, one video-processor conversion per frame
/// and the NV12 ring every session in the group reads.
///
/// Its key is what the *picture* must match ([`ConversionKey`]: size, format, colour), not the
/// encoding settings. Two outputs with different configs at the same size share this group and run
/// two sessions; two outputs with the same config share one session too.
#[cfg(windows)]
struct EncoderGroup {
    /// Input canvas size/format (the BGRA slot identity, D1-A/P0-2).
    key: EncoderGroupKey,
    /// Output size/format/colour (the shared NV12 ring identity).
    conversion: ferrous_nvenc::fabric::ConversionKey,
    /// The shared conversion side (BGRA slots, video processor, NV12 ring, fences).
    ring: Arc<ferrous_nvenc::fabric::Conversions>,
    /// wgpu wrappers of the ring's BGRA slots. The render thread copies into them (D1-A) or, with
    /// the D1-B prototype, composes into them.
    slots: Vec<wgpu::Texture>,
    slot_views: Vec<wgpu::TextureView>,
    /// The ring's ready fence, cached because [`GpuCompositor::feed_encoders`] signals it each
    /// frame (the group's fence never changes).
    ready: windows::Win32::Graphics::Direct3D12::ID3D12Fence,
    /// One per distinct encoding identity (P0-1's `ConfigHash`), usually one. Stream and record at
    /// the same size with different profiles are two sessions reading the one conversion.
    sessions: Vec<EncoderSession>,
    /// Conversions the ring has completed, already folded into [`PipelineCounters`].
    seen_conversions: u64,
    /// Frames the ring dropped (no NV12 slot free), already folded into the counters.
    seen_dropped: u64,
    /// Frames the ring refused because every BGRA slot was busy, already folded into the counters.
    seen_stalled: u64,
}

/// One NVENC session inside a conversion group.
#[cfg(windows)]
struct EncoderSession {
    session: ferrous_nvenc::session::SessionGroup,
    /// Agrees with the session's encoder thread (see [`EncoderGroupOptions::hold_static`]).
    hold_static: bool,
    /// NV12 inputs this session keeps in flight, fixed when it opened (a VRAM gauge).
    nv12_pool: u64,
    stats: Arc<ferrous_nvenc::Stats>,
    /// Encoder-thread counters already folded into [`PipelineCounters`].
    seen: EncoderProgress,
}

#[cfg(windows)]
impl EncoderGroup {
    /// Whether at least one session still has an output attached.
    fn has_consumers(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| s.session.is_alive() && s.session.consumer_count() > 0)
    }

    /// Sessions that should be fed this frame (alive, with at least one output).
    fn live_sessions(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| s.session.is_alive() && s.session.consumer_count() > 0)
            .count()
    }
}

/// The encoder thread's counters as of the last poll (see [`GpuCompositor::poll_encoder_stats`]).
#[cfg(windows)]
#[derive(Clone, Copy, Default)]
struct EncoderProgress {
    repeats: u64,
    idle: u64,
    skipped: u64,
}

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
    fn nv12_kind(&self) -> Nv12Filter {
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

    /// Draw a preview-sized RGBA copy at most this wide (keeping the aspect) with the next
    /// compositions, read back instead of the full picture for the UI. `None` stops it.
    pub fn set_preview_width(&mut self, width: Option<u32>) {
        self.preview_width = width;
    }

    /// The preview copy that came back with the last collected frame, if any.
    pub fn take_preview(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        self.last_preview.take()
    }

    /// On the window's device: the texture the last composition drew the preview into, as (texture,
    /// generation). The texture is plain RGBA8 (sRGB-encoded values, as egui's own textures), for the window to sample directly.
    pub fn window_preview(&self) -> Option<(wgpu::Texture, u64)> {
        if !self.preview_drawn {
            return None;
        }
        self.preview_pass
            .as_ref()
            .map(|p| (p.tex.clone(), self.preview_generation))
    }

    /// Whether a preview texture of `width` exists from an earlier composition: an unchanged scene
    /// can reuse it instead of composing again.
    pub fn has_preview_width(&self, width: u32) -> bool {
        self.preview_pass.as_ref().is_some_and(|p| p.w == width)
    }

    /// Whether this compositor runs on the window's own device.
    pub fn on_window_device(&self) -> bool {
        self.on_window
    }

    fn preview_size(&self) -> Option<(u32, u32)> {
        let pw = self.preview_width?.clamp(16, self.width.max(16));
        let pw = pw.min(self.width);
        let ph =
            ((u64::from(self.height) * u64::from(pw)) / u64::from(self.width.max(1))).max(1) as u32;
        Some((pw, ph))
    }

    /// Makes `preview_pass` the pass for `pw x ph`.
    ///
    /// The pipeline is built once and reused for every width (R6 of `AUDIT-RENDER-PIPELINE.md`): it
    /// depends on the shader, the bindings and the target format, not on the pass's size. A resize
    /// therefore allocates a texture and a bind group, never a pipeline — and it survives
    /// [`Self::reconfigure`], which drops only the pass.
    fn ensure_preview_pass(&mut self, pw: u32, ph: u32) {
        if self
            .preview_pass
            .as_ref()
            .is_some_and(|p| (p.w, p.h) == (pw, ph))
        {
            return;
        }
        let format = wgpu::TextureFormat::Rgba8Unorm;
        if self
            .preview_pipeline
            .as_ref()
            .is_none_or(|p| p.format != format)
        {
            self.preview_pipeline = Some(PreviewPipeline::new(&self.device, format));
            self.pipe.preview_pipelines_created += 1;
        }
        let pipeline = self.preview_pipeline.as_ref().expect("made above");
        self.preview_pass = Some(PreviewPass::new(
            &self.device,
            pipeline,
            self.canvas(),
            pw,
            ph,
        ));
        self.pipe.preview_targets_created += 1;
        self.preview_generation = next_window_preview_generation();
    }

    /// R2b: the canvas picture may have changed. **The** single place that decision is recorded.
    ///
    /// Bumped by every path that can change what the canvas holds: the layer/sprite signature or a
    /// stale canvas in `prepare_mode`, the transition mix in `record`, and `reconfigure`
    /// (size/format). A missed bump would let a publication skip its copy into a slot holding an
    /// older picture, so the paths are enumerated in
    /// `the_canvas_generation_bumps_for_every_path_that_changes_the_picture`; a path that forgets
    /// fails that test.
    fn canvas_changed(&mut self) {
        self.canvas_generation += 1;
    }

    /// The canvas as a publication sees it: content generation, size and format (R2b).
    #[cfg(windows)]
    fn canvas_content(&self) -> SlotContent {
        SlotContent {
            generation: self.canvas_generation,
            size: (self.width, self.height),
            format: CANVAS_FORMAT,
        }
    }

    /// Whether this compositor can host the shareable preview: a Direct3D 12 wgpu device.
    pub fn shared_preview_supported(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            if unsafe { self.device.as_hal::<wgpu::hal::api::Dx12>() }.is_some() {
                return Ok(());
            }
            Err("the compositor is not on Direct3D 12".into())
        }
        #[cfg(not(windows))]
        {
            Err("shared preview requires Direct3D 12 on Windows".into())
        }
    }

    /// Creates the 3-slot shared ring for `target` at the compositor's canvas size, with one
    /// consumer (the shape every existing caller uses). Existing rings for that target are retired
    /// until their consumer releases the generation.
    pub fn enable_shared_target(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
    ) -> anyhow::Result<()> {
        self.enable_shared_target_for(target, format, 1)
    }

    /// [`Self::enable_shared_target`] with a consumer count (`1..=4`): every consumer of the same
    /// generation gets its own fence per slot. `1` is byte-for-byte today's protocol.
    ///
    /// The ring is allocated at *this* compositor's canvas size, so enable
    /// [`CanvasTarget::Vertical`] on the vertical renderer only: it composes the vertical canvas.
    pub fn enable_shared_target_for(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        #[cfg(windows)]
        {
            self.shared_preview_supported()
                .map_err(anyhow::Error::msg)?;
            let generation = SHARED_PREVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
            let ring = SharedCanvasRing::new(
                &self.device,
                (self.width, self.height),
                format,
                generation,
                consumers,
            )?;
            if let Some(old) = self.shared_rings[target.index()].take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            prune_retired_rings();
            self.shared_rings[target.index()] = Some(TargetRing {
                ring,
                content: [None; RING_SIZE],
            });
            self.shared_last[target.index()] = None;
            // B4: a new generation holds no preview picture yet, so the memo must not reuse the old
            // ring's publication.
            self.side_memo[target.index()] = None;
            if self.shared_live == Some(target) {
                self.shared_live = None;
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (target, format, consumers);
            anyhow::bail!("shared preview requires Direct3D 12 on Windows")
        }
    }

    /// Stops composing into `target`'s ring. A ring a consumer still holds stays alive.
    pub fn disable_shared_target(&mut self, target: CanvasTarget) {
        #[cfg(windows)]
        {
            if let Some(old) = self.shared_rings[target.index()].take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            // B4: nothing is published for this target any more, so nothing is reusable either.
            self.side_memo[target.index()] = None;
        }
        self.shared_last[target.index()] = None;
        if self.shared_live == Some(target) {
            self.shared_live = None;
        }
    }

    /// Stops publishing the program target (the old single-target API).
    pub fn disable_shared_preview(&mut self) {
        self.disable_shared_target(CanvasTarget::Program);
    }

    /// Enables the program ring (the old single-target API).
    pub fn enable_shared_preview(&mut self, format: SharedPreviewFormat) -> anyhow::Result<()> {
        self.enable_shared_target(CanvasTarget::Program, format)
    }

    /// Routes the next composition to the program ring (the old single-target API).
    pub fn set_shared_preview_live(&mut self, on: bool) {
        self.set_shared_target_live(on.then_some(CanvasTarget::Program));
    }

    /// Whether the next composition goes to `Some(target)`'s ring (or the private canvas for
    /// `None`). A target without a ring is refused, so the caller keeps the private path.
    pub fn set_shared_target_live(&mut self, target: Option<CanvasTarget>) {
        #[cfg(windows)]
        {
            self.shared_live = target.filter(|t| self.shared_rings[t.index()].is_some());
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            self.shared_live = None;
        }
    }

    /// Whether the next composition is destined for `target`'s ring.
    pub fn shared_target_live(&self, target: CanvasTarget) -> bool {
        self.shared_live == Some(target)
    }

    /// Whether the next composition is destined for a shared ring of any target (program, studio
    /// preview or vertical). A live ring must draw every composition: a memo hit would skip the
    /// submit the ring's consumer waits on, so `Renderer` turns the memo off while this is true.
    pub fn shared_preview_live(&self) -> bool {
        self.shared_live.is_some()
    }

    /// Metadata of the last slot submitted to `target`'s ring.
    pub fn shared_target(&self, target: CanvasTarget) -> Option<SharedPreview> {
        self.shared_last[target.index()].clone()
    }

    /// Metadata of the last program slot (the old single-target API).
    pub fn shared_preview(&self) -> Option<SharedPreview> {
        self.shared_target(CanvasTarget::Program)
    }

    /// VRAM held by `target`'s ring, if enabled (three canvases).
    pub fn shared_target_vram(&self, target: CanvasTarget) -> Option<u64> {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .map(|r| r.ring.vram_bytes())
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            None
        }
    }

    /// VRAM held by the program ring, if enabled (the old single-target API).
    pub fn shared_preview_vram(&self) -> Option<u64> {
        self.shared_target_vram(CanvasTarget::Program)
    }

    /// Consumers `target`'s ring serves per generation (0 when it has no ring).
    pub fn shared_target_consumers(&self, target: CanvasTarget) -> usize {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .map(|r| r.ring.consumers())
                .unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            0
        }
    }

    /// Whether a window currently holds `target`'s ring. The engine's own publication hold does
    /// not count: a target nobody displays must not compose.
    pub fn shared_target_held(&self, target: CanvasTarget) -> bool {
        #[cfg(windows)]
        {
            self.shared_rings[target.index()]
                .as_ref()
                .is_some_and(|r| r.ring.is_held())
        }
        #[cfg(not(windows))]
        {
            let _ = target;
            false
        }
    }

    /// Enables the multiview grid's sheet ring at `size` (`columns * tile_w` by `rows * tile_h`),
    /// with `consumers` fences per generation (the grid item takes one).
    ///
    /// This is **not** a [`CanvasTarget`]: the ring is allocated at a size this compositor does not
    /// compose at, it is filled by [`Self::compose_multiview_sheet`] and nothing else, and it never
    /// appears in `shared_preview_cfg` — so it cannot make the programme compose at the base size
    /// (`force_base`), which is the trap the thumbnail carousel in `ferrous-engine` falls into
    /// (`MULTIVIEW-DESIGN.md` 1.2).
    pub fn enable_multiview_sheet(
        &mut self,
        size: (u32, u32),
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(size.0 > 0 && size.1 > 0, "tile sheet size must be non-zero");
        #[cfg(windows)]
        {
            self.shared_preview_supported()
                .map_err(anyhow::Error::msg)?;
            let generation = SHARED_PREVIEW_GENERATION.fetch_add(1, Ordering::Relaxed);
            let ring = SharedCanvasRing::new(&self.device, size, format, generation, consumers)?;
            if let Some(old) = self.multiview_sheet.take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
            prune_retired_rings();
            self.multiview_sheet = Some(TileSheet {
                ring,
                size,
                memo: Vec::new(),
                last: None,
                last_ms: None,
                drawn: 0,
            });
            self.last_multiview_sheet_gpu_ms = None;
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (size, format, consumers);
            anyhow::bail!("shared preview requires Direct3D 12 on Windows")
        }
    }

    /// Stops composing the multiview sheet. A ring a consumer still holds stays alive.
    pub fn disable_multiview_sheet(&mut self) {
        #[cfg(windows)]
        {
            if let Some(old) = self.multiview_sheet.take() {
                self.shared_retired.push(old.ring);
            }
            self.shared_retired.retain(|r| r.in_use());
        }
        self.last_multiview_sheet_gpu_ms = None;
    }

    /// The sheet size the grid's ring is allocated at (`None` when it has no ring).
    pub fn multiview_sheet_size(&self) -> Option<(u32, u32)> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map(|s| s.size)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Metadata of the last slot published into the sheet ring.
    pub fn multiview_sheet(&self) -> Option<SharedPreview> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().and_then(|s| s.last.clone())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// On the window's own device (see [`share_window_device`]): the slot the sheet last published,
    /// as a texture the window samples directly, and the generation to register it under. No
    /// read-back and no copy — the ring's canvases are built on the device the window draws with.
    ///
    /// `None` on a compositor with a device of its own (there is nothing the window can sample),
    /// before the sheet has published, and once the grid is withdrawn.
    ///
    /// The generation moves when the **slot** does: the ring rotates three canvases, so the window
    /// re-points its texture on the publishes that land in a different slot
    /// (`register_window_preview`'s rule). A still sheet publishes nothing, so the texture, the
    /// generation and the serial all stand until a cell actually changes.
    pub fn window_multiview_sheet(&self) -> Option<(wgpu::Texture, u64)> {
        #[cfg(windows)]
        {
            if !self.on_window {
                return None;
            }
            let sheet = self.multiview_sheet.as_ref()?;
            let published = sheet.last.as_ref()?;
            let slot = usize::try_from(published.slot).ok()?;
            if slot >= published.ring_size as usize {
                return None;
            }
            Some((
                sheet.ring.slot_texture(slot).clone(),
                // Unique per (ring, slot): the ring's generation is process-unique and the slot
                // is 0..3, so 4 is a wide enough stride to keep every pair distinct.
                published
                    .generation
                    .wrapping_mul(4)
                    .wrapping_add(u64::from(published.slot)),
            ))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Whether a window currently holds the sheet ring (the engine's publication hold does not count).
    pub fn multiview_sheet_held(&self) -> bool {
        #[cfg(windows)]
        {
            self.multiview_sheet
                .as_ref()
                .is_some_and(|s| s.ring.is_held())
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Consumers the sheet ring serves per generation (0 when it has no ring).
    pub fn multiview_sheet_consumers(&self) -> usize {
        #[cfg(windows)]
        {
            self.multiview_sheet
                .as_ref()
                .map(|s| s.ring.consumers())
                .unwrap_or(0)
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// VRAM held by the sheet ring (three canvases at the sheet size).
    pub fn multiview_sheet_vram(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map(|s| s.ring.vram_bytes())
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// GPU time of the last multiview sheet compose that could be read (milliseconds). It is the
    /// **whole pass** — the cells drawn together — so a per-tile figure divides it by
    /// [`Self::multiview_sheet_drawn`].
    pub fn last_multiview_sheet_gpu_ms(&self) -> Option<f32> {
        self.last_multiview_sheet_gpu_ms
    }

    /// How many cells the last sheet publish drew (0 when every cell was reused, or when the call
    /// reused the previous publication).
    pub fn multiview_sheet_drawn(&self) -> u32 {
        #[cfg(windows)]
        {
            self.multiview_sheet.as_ref().map_or(0, |s| s.drawn)
        }
        #[cfg(not(windows))]
        {
            0
        }
    }

    /// Composes `tiles` into the sheet ring and publishes it, as a side render: no read-back, no
    /// damage plan, no prefix cache, no encoder slot, and nothing on the programme's path.
    ///
    /// Every tile whose layers or serial changed since it was last drawn **into the selected slot**
    /// is redrawn; a tile whose memo still describes that slot keeps its pixels, so a still tile
    /// costs nothing (B4's memo, per cell). One prepare writes one layer table, one render pass
    /// draws the due cells with a scissor each, and one submit publishes the slot — so a frame that
    /// draws all nine tiles is still one pass, and `compose passes` rises by one, not by nine.
    ///
    /// Returns `None` when the sheet has no ring (CPU backend, not enabled, or a ring that failed).
    pub fn compose_multiview_sheet(
        &mut self,
        tiles: &[MultiviewTile<'_>],
    ) -> Option<SharedPreview> {
        #[cfg(windows)]
        {
            let (generation, next, next_free) = {
                let sheet = self.multiview_sheet.as_ref()?;
                (
                    sheet.ring.generation(),
                    sheet.ring.next_index(),
                    sheet.ring.next_is_free(),
                )
            };
            // The cells a slot holds are remembered per slot: the ring rotates three canvases, and a
            // cell drawn into slot 0 is *not* in slot 1 until it is drawn there. A memo is reusable
            // when it describes the same cell, in the same slot, from the same generation, serial
            // and layer inputs.
            let reusable = |sheet: &TileSheet, slot: usize, tile: &MultiviewTile<'_>| {
                sheet.memo.iter().any(|memo| {
                    memo.slot == slot
                        && memo.index == tile.index
                        && memo.cell == tile.cell
                        && memo.generation == generation
                        && memo.serial == tile.serial
                        && crate::same_inputs(&memo.inputs, tile.layers)
                })
            };
            if let Some(sheet) = self.multiview_sheet.as_mut() {
                sheet
                    .memo
                    .retain(|memo| tiles.iter().any(|tile| tile.index == memo.index));
                // Nothing to do at all: the slot `prepare` would take already holds every tile, so
                // the previous publication stands unchanged (no submit, no fence, no pass). Only
                // safe while that slot is free, i.e. while `prepare` is certain to take it.
                if next_free
                    && sheet.last.is_some()
                    && tiles.iter().all(|tile| reusable(sheet, next, tile))
                {
                    self.side_held.clear();
                    sheet.drawn = 0;
                    return sheet.last.clone();
                }
            }
            let slot = self.begin_sheet_frame()?;
            // Which of the chosen slot's cells are stale?
            let dirty: Vec<usize> = {
                let sheet = self.multiview_sheet.as_ref()?;
                tiles
                    .iter()
                    .enumerate()
                    .filter(|(_, tile)| !reusable(sheet, slot, tile))
                    .map(|(i, _)| i)
                    .collect()
            };
            let view = self.multiview_sheet.as_ref()?.ring.slot_view(slot).clone();
            if dirty.is_empty() {
                // The slot already holds every tile: publish it as is. The submit is still needed
                // because the ring staged this slot's fence signal on it.
                let _ = self.queue.submit([self
                    .device
                    .create_command_encoder(&Default::default())
                    .finish()]);
                settle(&self.queue);
                if let Some(sheet) = self.multiview_sheet.as_mut() {
                    let published = sheet.ring.publish(slot);
                    sheet.last = Some(published.clone());
                    sheet.drawn = 0;
                    return Some(published);
                }
                return None;
            }
            // One flat layer list for every due cell; `cells` keeps one (rect, range) per cell so the
            // pass can scissor each cell and the layer indices stay meaningful after `prepare` drops
            // the layers that would draw nothing.
            let mut flat: Vec<Layer<'_>> = Vec::new();
            let mut ranges: Vec<([u32; 4], std::ops::Range<usize>)> = Vec::new();
            let mut cell_of_layer: Vec<usize> = Vec::new();
            for &i in &dirty {
                let tile = &tiles[i];
                let at = ranges.len();
                let start = flat.len();
                for layer in tile.layers {
                    flat.push(Layer {
                        frame: layer.frame,
                        transform: layer.transform,
                        filters: layer.filters,
                    });
                    cell_of_layer.push(at);
                }
                ranges.push((tile.cell, start..flat.len()));
            }
            let size = self.multiview_sheet.as_ref()?.size;
            let (groups, index_of) = self.prepare_sheet(&flat, size);
            // Rebuild the cells against the groups that survived: `prepare` drops a layer whose
            // frame, size or scale would draw nothing, so group order matches `index_of`. A cell
            // whose layers all dropped still gets an entry (an empty range): it is repainted to
            // black instead of keeping the previous picture.
            let cells: Vec<([u32; 4], std::ops::Range<usize>)> = {
                let mut out: Vec<([u32; 4], std::ops::Range<usize>)> = Vec::new();
                let mut group_at = 0usize;
                for (k, (rect, _)) in ranges.iter().enumerate() {
                    let start = group_at;
                    while group_at < index_of.len() && cell_of_layer[index_of[group_at]] == k {
                        group_at += 1;
                    }
                    out.push((*rect, start..group_at));
                }
                out
            };
            self.record_side_cells(&groups, &cells, &view);
            self.scratch.groups = groups;
            self.scratch.inputs = index_of;
            let published = self.multiview_sheet.as_mut()?.ring.publish(slot);
            {
                let sheet = self.multiview_sheet.as_mut()?;
                sheet.last = Some(published.clone());
                sheet.drawn = cells.len() as u32;
                for &i in &dirty {
                    let tile = &tiles[i];
                    sheet
                        .memo
                        .retain(|memo| !(memo.slot == slot && memo.index == tile.index));
                    sheet.memo.push(TileMemo {
                        slot,
                        index: tile.index,
                        cell: tile.cell,
                        serial: tile.serial,
                        generation,
                        inputs: crate::inputs_of(tile.layers),
                    });
                }
            }
            self.last_multiview_sheet_gpu_ms = self
                .multiview_sheet
                .as_ref()
                .and_then(|sheet| sheet.last_ms);
            Some(published)
        }
        #[cfg(not(windows))]
        {
            let _ = tiles;
            None
        }
    }

    /// Picks and stages the sheet ring's next slot before a submit.
    #[cfg(windows)]
    fn begin_sheet_frame(&mut self) -> Option<usize> {
        let Self {
            multiview_sheet,
            queue,
            ..
        } = self;
        let sheet = multiview_sheet.as_mut()?;
        match sheet.ring.prepare(queue) {
            Ok(slot) => Some(slot),
            Err(error) => {
                log::error!("multiview sheet: {error:#}; the grid keeps the schematic");
                *multiview_sheet = None;
                None
            }
        }
    }

    /// Picks and stages the next shared slot of `target` before a submit. Retires that target's ring
    /// if the ring cannot stage its fence operations (for example a non-DX12 queue), so the private
    /// canvas is used again instead of failing the frame.
    #[cfg(windows)]
    fn begin_shared_frame(&mut self, target: CanvasTarget) -> Option<usize> {
        let Some(ring) = self.shared_rings[target.index()].as_mut() else {
            if self.shared_live == Some(target) {
                self.shared_live = None;
            }
            return None;
        };
        match ring.ring.prepare(&self.queue) {
            Ok(slot) => Some(slot),
            Err(error) => {
                log::error!(
                    "shared {} preview: {error:#}; retiring the ring and falling back to the \
                     private canvas (re-enable the target to retry)",
                    target.as_str()
                );
                // HUNT-LOGGING #7: the failure is deterministic — a non-DX12 queue can never stage
                // ring fences, and a staged fence does not fail transiently — so retire the ring
                // instead of re-attempting it every frame and writing the same line 60 times a
                // second. The engine re-arms `shared_live` from config each frame, but
                // `set_shared_target_live` filters a target without a ring, so the private canvas
                // takes over with no further log lines. The engine's compose gates read config, not
                // ring health, and fail conservatively (`ring_has_picture` forces a compose when the
                // ring holds no picture), so the preview keeps compositing and cannot freeze. A
                // config change (off/on, format or consumer count) builds a fresh generation. Rings
                // a consumer still holds stay alive in `shared_retired`, exactly as
                // `disable_shared_target` leaves them.
                if let Some(old) = self.shared_rings[target.index()].take() {
                    self.shared_retired.push(old.ring);
                    self.shared_retired.retain(|r| r.in_use());
                }
                prune_retired_rings();
                if self.shared_live == Some(target) {
                    self.shared_live = None;
                }
                self.shared_last[target.index()] = None;
                // B4: nothing is published for this target any more, so nothing is reusable either
                // (as in `disable_shared_target`).
                self.side_memo[target.index()] = None;
                None
            }
        }
    }

    #[cfg(not(windows))]
    fn begin_shared_frame(&mut self, target: CanvasTarget) -> Option<usize> {
        let _ = target;
        self.shared_live = None;
        None
    }

    /// The view the next composite draws into, and the shared texture if it is a ring slot.
    #[cfg(windows)]
    fn shared_frame_targets(
        &self,
        target: CanvasTarget,
        slot: usize,
    ) -> (wgpu::TextureView, Option<wgpu::Texture>) {
        let Some(existing) = self.shared_rings[target.index()].as_ref() else {
            return (self.canvas_view().clone(), None);
        };
        (
            existing.ring.slot_view(slot).clone(),
            Some(existing.ring.slot_texture(slot).clone()),
        )
    }

    #[cfg(not(windows))]
    fn shared_frame_targets(
        &self,
        _target: CanvasTarget,
        _slot: usize,
    ) -> (wgpu::TextureView, Option<wgpu::Texture>) {
        (self.canvas_view().clone(), None)
    }

    /// Whether compositions copy the picture back as BGRA (see the field). Default on.
    pub fn set_want_bgra(&mut self, on: bool) {
        self.want_bgra = on;
    }

    /// Marks the next composition as the program picture for output frame `pts` (or none).
    pub fn set_encode_pts(&mut self, pts: Option<u64>) {
        self.encode_pts = pts;
    }

    /// Tell the compositor a scene transition is being blended this frame: damage tile mode is
    /// disabled while it is set (BEYOND-OBS B3's fallback rule; the CPU blend sees both pictures).
    pub fn set_transition_active(&mut self, on: bool) {
        self.transition_active = on;
    }

    /// Attaches an output to a conversion group (B1/P0-1/P0-2).
    ///
    /// The group is chosen by what the picture needs ([`EncoderGroupKey`] + the output size,
    /// format and colour), so two outputs at the same size always share **one** BGRA slot set and
    /// **one** BGRA→NV12 conversion per frame. Within the group the output joins a running session
    /// when its encoding settings match (D5), otherwise a new session is opened on the same NV12
    /// ring. Either way the output gets its own bounded packet queue.
    ///
    /// Only on Windows with the D3D12 backend and an NVIDIA GPU; the error says why otherwise.
    pub fn add_encoder(
        &mut self,
        config: ferrous_nvenc::Config,
        options: EncoderGroupOptions,
    ) -> anyhow::Result<EncoderAttachment> {
        #[cfg(windows)]
        {
            use ferrous_nvenc::fabric::{ConversionKey, Conversions};
            use ferrous_nvenc::session::{GroupOptions, SessionGroup};
            use ferrous_nvenc::share::AttachOptions;

            anyhow::ensure!(self.shared_ok, "the compositor isn't on Direct3D 12");
            anyhow::ensure!(
                config.input == (self.width, self.height),
                "encoder input must be the canvas size"
            );
            let key = EncoderGroupKey::bgra(self.width, self.height);
            let conversion = ConversionKey::nv12(config.input, config.output);
            let attach_options = AttachOptions::new()
                .with_queue_capacity(options.queue_capacity)
                .with_overflow(options.overflow)
                .with_dynamic_bitrate(options.dynamic_bitrate);

            // 1. A conversion group already exists for this picture: join a session of it, or open
            //    a second session on the same shared NV12 ring when the encoding identity differs.
            if let Some(gi) = self
                .encoders
                .iter()
                .position(|g| g.key == key && g.conversion == conversion)
            {
                // 1a. Join a session whose encoding identity matches (P0-1). `group_accepts` is the
                //     cheap predicate; `attach_consumer` re-checks it and owns the final say.
                for si in 0..self.encoders[gi].sessions.len() {
                    let g = &self.encoders[gi];
                    let s = &g.sessions[si];
                    if !group_accepts(g.key, s.session.config(), s.hold_static, &config, options) {
                        if s.session.is_alive() {
                            // Say why two outputs of the same size did not share: the next person
                            // looking at a "2 sessions" log needs the hash and the reason.
                            log::info!(
                                "GPU encoder group {:#x} not reused for {:#x}: {}",
                                s.session.config_hash().raw(),
                                ferrous_nvenc::share::ConfigHash::of(&config).raw(),
                                if options.dynamic_bitrate {
                                    "the output changes bitrate while running"
                                } else if options.hold_static != s.hold_static {
                                    "hold-static behaviour differs"
                                } else if config.keyframe_interval_frames
                                    != s.session.config().keyframe_interval_frames
                                {
                                    "the keyframe cadence differs"
                                } else {
                                    "the encoding settings differ"
                                }
                            );
                        }
                        continue;
                    }
                    if !s.session.is_alive() {
                        continue;
                    }
                    match s.session.attach_consumer(&config, attach_options) {
                        Ok(consumer) => {
                            let consumers = s.session.consumer_count();
                            // A muxer that starts mid-GOP needs an IDR to decode; the next picture
                            // is made one for the whole session (the existing outputs see one
                            // extra IDR).
                            if consumers > 1 {
                                consumer.request_keyframe();
                            }
                            let hash = s.session.config_hash().raw();
                            let sessions = g.sessions.len();
                            log::info!(
                                "GPU encoder group {:#x}: attached output ({} consumers, sharing one {}x{} session and one conversion with {} session(s))",
                                hash,
                                consumers,
                                conversion.input.0,
                                conversion.input.1,
                                sessions
                            );
                            return Ok(EncoderAttachment {
                                key,
                                config_hash: hash,
                                stats: s.stats.clone(),
                                consumer,
                                session_consumers: consumers,
                                shared: true,
                                slot_shared: self.slot_shared,
                            });
                        }
                        // The session cannot serve this output (cadence, hash, closed): open
                        // another one on the group's ring below.
                        Err(e) => log::info!("encoder session not reused: {e}"),
                    }
                }

                // 1b. Same picture, different encoding identity: a second session reads the same
                //     conversions. This is B1's stream + record case when their profiles differ.
                let ring = Arc::clone(&self.encoders[gi].ring);
                let session = SessionGroup::new_on_ring(
                    ring,
                    config,
                    options.hold_static,
                    GroupOptions { idle_grace: None },
                )?;
                // `group_accepts` refuses to let anything join a dynamic-bitrate output, so the
                // flag is not passed here: it is alone by construction.
                let consumer = session.attach(attach_options.with_dynamic_bitrate(false))?;
                let hash = session.config_hash().raw();
                let stats = session
                    .stats()
                    .ok_or_else(|| anyhow::anyhow!("the encoder has no stats"))?;
                let nv12_pool = session.config().input_pool_size() as u64;
                self.encoders[gi].sessions.push(EncoderSession {
                    session,
                    hold_static: options.hold_static,
                    nv12_pool,
                    stats: stats.clone(),
                    seen: EncoderProgress::default(),
                });
                log::info!(
                    "GPU encoder group ({}x{} -> {}x{}): opened a second session {:#x} on the shared NV12 ring; one conversion now feeds {} sessions",
                    conversion.input.0,
                    conversion.input.1,
                    conversion.output.0,
                    conversion.output.1,
                    hash,
                    self.encoders[gi].sessions.len()
                );
                return Ok(EncoderAttachment {
                    key,
                    config_hash: hash,
                    stats,
                    consumer,
                    session_consumers: 1,
                    shared: false,
                    slot_shared: self.slot_shared,
                });
            }

            // 2. A new conversion group: one BGRA slot set, one ring, one session to start.
            // SAFETY: the hal device is borrowed only while the ring and the encoder are created;
            // the group keeps its own references to everything it shares with this device.
            let ring = unsafe {
                let hal = self
                    .device
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .ok_or_else(|| anyhow::anyhow!("not a D3D12 device"))?;
                Conversions::new(
                    hal.raw_device(),
                    conversion,
                    config.fps,
                    config.input_pool_size(),
                )?
            };
            let ready = ring.ready_fence();
            let size = wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            };
            let desc = wgpu::TextureDescriptor {
                label: Some("encoder slot"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                // D1-B composes into a slot, so the wrapper needs a render-target usage. The
                // underlying D3D11 texture is already a render target (the video processor reads
                // it); off by default because it is part of the measured experiment.
                usage: wgpu::TextureUsages::COPY_DST
                    | if self.slot_shared {
                        // D1-B: composed into (RENDER_ATTACHMENT) and read back by the test's parity
                        // check (COPY_SRC).
                        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
                    } else {
                        wgpu::TextureUsages::empty()
                    },
                view_formats: &[],
                texture_binding_view_dimension: None,
            };
            let hal_usage = if self.slot_shared {
                // The first recorded use is the composite render pass that draws into the slot.
                wgpu::TextureUses::COLOR_TARGET
            } else {
                wgpu::TextureUses::COPY_DST
            };
            let slots: Vec<wgpu::Texture> = ring
                .bg_resources()
                .iter()
                .map(|r| {
                    // SAFETY: a BGRA texture of the canvas size, kept alive by the ring (and by the
                    // extra reference given to wgpu here).
                    unsafe {
                        let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                            r.clone(),
                            wgpu::TextureFormat::Bgra8Unorm,
                            wgpu::TextureDimension::D2,
                            size,
                            1,
                            1,
                            None,
                        );
                        self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                            hal_tex, &desc, hal_usage,
                            // The ring's BG resources are created with a clear value, so their
                            // contents are valid; without this, wgpu's lazy clear fails against
                            // `clear_mode: None`.
                            true,
                        )
                    }
                })
                .collect();
            let slot_views: Vec<wgpu::TextureView> = if self.slot_shared {
                slots
                    .iter()
                    .map(|t| t.create_view(&Default::default()))
                    .collect()
            } else {
                Vec::new()
            };
            let session = SessionGroup::new_on_ring(
                Arc::clone(&ring),
                config,
                options.hold_static,
                GroupOptions { idle_grace: None },
            )?;
            // The session starts with no consumer; attach this output before the first frame.
            let consumer = session.attach(attach_options.with_dynamic_bitrate(false))?;
            let hash = session.config_hash().raw();
            let stats = session
                .stats()
                .ok_or_else(|| anyhow::anyhow!("the encoder has no stats"))?;
            let nv12_pool = session.config().input_pool_size() as u64;
            log::info!(
                "GPU encoder group ({}x{} -> {}x{}): opened session {:#x} with {} ring slot(s){}",
                conversion.input.0,
                conversion.input.1,
                conversion.output.0,
                conversion.output.1,
                hash,
                ring.depth(),
                if self.slot_shared {
                    ", composing into the slot (D1-B)"
                } else {
                    ""
                }
            );
            self.encoders.push(EncoderGroup {
                key,
                conversion,
                ring,
                slots,
                slot_views,
                ready,
                sessions: vec![EncoderSession {
                    session,
                    hold_static: options.hold_static,
                    nv12_pool,
                    stats: stats.clone(),
                    seen: EncoderProgress::default(),
                }],
                seen_conversions: 0,
                seen_dropped: 0,
                seen_stalled: 0,
            });
            Ok(EncoderAttachment {
                key,
                config_hash: hash,
                stats,
                consumer,
                session_consumers: 1,
                shared: false,
                slot_shared: self.slot_shared,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (config, options);
            anyhow::bail!("in-process hardware encoding is only available on Windows")
        }
    }

    /// Once per output frame, after the program picture: repeats the last picture for sessions that
    /// didn't get a new one, and drops sessions/groups that have ended.
    pub fn encoders_tick(&mut self, pts: u64) {
        #[cfg(windows)]
        {
            for g in &mut self.encoders {
                for s in &g.sessions {
                    s.session.tick(pts);
                }
            }
            // Every 5 s at 60 fps: what each session has done, so a stream that looks wrong can be
            // told apart (frames repeated or skipped, no bytes coming out) from the log.
            if pts > 0 && pts.is_multiple_of(300) {
                use std::sync::atomic::Ordering::Relaxed;
                self.poll_encoder_stats();
                for g in &self.encoders {
                    for s in &g.sessions {
                        let st = &s.stats;
                        log::info!(
                            "GPU encoder session {:#x} ({} consumer(s)): {}x{} -> {}x{}: {} frames encoded, {} repeated, {} held, {} skipped, {} KB out ({} NV12 inputs, {} conversions so far, {} refused by a full session queue)",
                            s.session.config_hash().raw(),
                            s.session.consumer_count(),
                            g.conversion.input.0,
                            g.conversion.input.1,
                            g.conversion.output.0,
                            g.conversion.output.1,
                            st.frames.load(Relaxed),
                            st.repeats.load(Relaxed),
                            st.idle.load(Relaxed),
                            st.skipped.load(Relaxed),
                            st.bytes.load(Relaxed) / 1024,
                            s.nv12_pool,
                            g.ring.conversions(),
                            g.ring.feed_refused()
                        );
                    }
                }
            }
            self.retain_live_encoder_groups();
            // R9: the poll itself is the counter take's job (`take_pipeline_counters` runs later in
            // the same frame and folds in the same deltas), so doing it here too walked every
            // session twice per encoding frame. The 5 s log above still polls for its own print.
        }
        #[cfg(not(windows))]
        let _ = pts;
    }

    /// Drops sessions whose encoder has ended (last consumer detached, output failed, encoder
    /// error), then groups with no sessions left.
    ///
    /// The worker thread has already exited when a session is dead, so `SessionGroup::drop` joins a
    /// finished thread and does not block the render thread. The group's ring is dropped with it;
    /// its conversion thread was told to stop and exits promptly.
    #[cfg(windows)]
    fn retain_live_encoder_groups(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        for g in &mut self.encoders {
            g.sessions.retain(|s| {
                let alive = s.session.is_alive();
                if !alive {
                    log::info!(
                        "GPU encoder session {:#x} stopped ({} frames, {} repeated, {} skipped)",
                        s.session.config_hash().raw(),
                        s.stats.frames.load(Relaxed),
                        s.stats.repeats.load(Relaxed),
                        s.stats.skipped.load(Relaxed)
                    );
                }
                alive
            });
        }
        self.encoders.retain(|g| {
            let live = !g.sessions.is_empty();
            if !live {
                log::info!(
                    "GPU encoder conversion group ({}x{} -> {}x{}) closed after {} conversion(s), {} dropped, {} refused",
                    g.conversion.input.0,
                    g.conversion.input.1,
                    g.conversion.output.0,
                    g.conversion.output.1,
                    g.ring.conversions(),
                    g.ring.dropped(),
                    g.ring.feed_refused()
                );
            }
            live
        });
    }

    /// Makes the next picture of every session that holds static frames an IDR, so a receiver that
    /// joins while the scene is unchanged gets a fresh keyframe immediately.
    pub fn force_link_keyframes(&self) {
        #[cfg(windows)]
        for g in &self.encoders {
            for s in &g.sessions {
                if s.hold_static {
                    s.session.force_keyframe();
                }
            }
        }
    }

    /// Pictures the in-process encoders had to leave out so far, because the graphics card did not
    /// get to them in time. Falls when a session ends.
    pub fn encoder_skipped(&self) -> u64 {
        #[cfg(windows)]
        return self
            .encoders
            .iter()
            .flat_map(|g| &g.sessions)
            .map(|s| s.stats.skipped.load(std::sync::atomic::Ordering::Relaxed))
            .sum();
        #[cfg(not(windows))]
        0
    }

    /// Conversion groups currently encoding: at least one live session with an output attached.
    ///
    /// A group whose last output detached is on its way out; it must not keep the canvas composing.
    pub fn encoder_count(&self) -> usize {
        #[cfg(windows)]
        return self.encoders.iter().filter(|g| g.has_consumers()).count();
        #[cfg(not(windows))]
        0
    }

    /// Live sessions across all conversion groups (a gauge for the counters).
    #[cfg(windows)]
    fn encoder_session_count(&self) -> usize {
        self.encoders
            .iter()
            .map(|g| g.live_sessions())
            .sum::<usize>()
    }

    /// Copies the canvas into each group's next free BGRA slot (in `enc`, before it is submitted)
    /// and stages the one fence signal the group's conversion waits for.
    ///
    /// One copy and one signal per conversion group, no matter how many sessions or outputs are
    /// attached (P0-2 / D1-A). In the D1-B prototype the current frame may already have been composed
    /// into a group's slot; that group only gets its fence and submit.
    #[cfg(windows)]
    fn feed_encoders(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
    ) -> Vec<(usize, ferrous_nvenc::fabric::Pending, u64)> {
        let Some(pts) = self.encode_pts.take() else {
            return Vec::new();
        };
        let prepared = self.slot_compose.take();
        // Clone the handle (cheap) before the encoders are borrowed mutably below.
        let canvas = self.target.clone();
        let Some(canvas) = canvas else {
            return Vec::new();
        };
        let mut fed = Vec::new();
        let size = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        };
        for (k, g) in self.encoders.iter_mut().enumerate() {
            // A group whose last output detached is closing: copying into it would be wasted work
            // (and its sinks already told the workers to stop).
            if !g.has_consumers() {
                continue;
            }
            let direct = match prepared {
                Some((group, pending)) if group == k => Some(pending),
                _ => None,
            };
            let Some(p) = direct.or_else(|| g.ring.begin()) else {
                continue;
            };
            if direct.is_none() {
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &canvas,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &g.slots[p.slot],
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    size,
                );
                self.pipe.canvas_copies += 1;
                self.pipe.encoder_slot_copies += 1;
            } else {
                // The picture is already in the slot: the composite pass drew it there.
                self.pipe.encoder_direct_composes += 1;
            }
            // SAFETY: staging a signal on wgpu's own D3D12 queue for its next submit (ours, right
            // after). One signal covers the group's single conversion, hence every session.
            unsafe {
                if let Some(q) = self.queue.as_hal::<wgpu::hal::api::Dx12>() {
                    q.add_signal_fence(g.ready.clone(), p.value);
                }
            }
            // One picture, one conversion, N encodes.
            self.pipe.encoder_conversions += 1;
            self.pipe.encode_submits += g.live_sessions() as u64;
            fed.push((k, p, pts));
        }
        fed
    }

    /// Folds the encoder threads' counters into [`Self::pipe`]. Deltas, so a poll in `encoders_tick`
    /// and a later one in `take_pipeline_counters` don't count the same picture twice.
    #[cfg(windows)]
    fn poll_encoder_stats(&mut self) {
        // R9: nothing attached, nothing to sweep. Both callers (the counter take, and the periodic
        // log tick every 300 frames) reach this with an empty list on an idle compositor.
        if self.encoders.is_empty() {
            return;
        }
        self.pipe.encoder_polls += 1;
        use std::sync::atomic::Ordering::Relaxed;
        for g in &mut self.encoders {
            let conversions = g.ring.conversions();
            let dropped = g.ring.dropped();
            let stalled = g.ring.stalled();
            self.pipe.video_processor_blits += conversions.saturating_sub(g.seen_conversions);
            self.pipe.encoder_dropped_frames += dropped.saturating_sub(g.seen_dropped);
            // A frame the ring could not take is one the render thread left out, exactly like a
            // busy encoder slot in the pre-B1 path.
            self.pipe.skipped_frames += stalled.saturating_sub(g.seen_stalled);
            g.seen_conversions = conversions;
            g.seen_dropped = dropped;
            g.seen_stalled = stalled;
            for s in &mut g.sessions {
                let repeats = s.stats.repeats.load(Relaxed);
                let idle = s.stats.idle.load(Relaxed);
                let skipped = s.stats.skipped.load(Relaxed);
                self.pipe.frame_repeats += repeats.saturating_sub(s.seen.repeats);
                // A repeat re-encodes the same NV12 slot: no copy. The counter stays in the
                // pipeline report so a regression that reintroduces one is visible.
                self.pipe.idle_holds += idle.saturating_sub(s.seen.idle);
                self.pipe.skipped_frames += skipped.saturating_sub(s.seen.skipped);
                s.seen = EncoderProgress {
                    repeats,
                    idle,
                    skipped,
                };
            }
        }
    }
}

/// Whether a layer can put any pixel on a canvas of `cw` x `ch`: it has size and opacity, and its box
/// (a circle round it when rotated, with a little room for soft edges) overlaps the canvas.
fn layer_draws(l: &Layer<'_>, cw: f32, ch: f32) -> bool {
    let t = &l.transform;
    let [cl, ct, cr, cb] = t.crop;
    let (src_w, src_h) = (
        l.frame.width.saturating_sub(cl + cr),
        l.frame.height.saturating_sub(ct + cb),
    );
    if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0 {
        return false;
    }
    let (hw, hh) = (
        src_w as f32 * t.scale_x / 2.0,
        src_h as f32 * t.scale_y / 2.0,
    );
    let (cx, cy) = (t.x + hw, t.y + hh);
    // Anything not a number can't be shown to be off the canvas: leave it to the shader.
    if !(cx.is_finite() && cy.is_finite() && hw.is_finite() && hh.is_finite()) {
        return true;
    }
    let (rx, ry) = if t.is_rotated() {
        let r = hw.hypot(hh);
        (r, r)
    } else {
        (hw, hh)
    };
    const MARGIN: f32 = 2.0;
    cx + rx + MARGIN > 0.0
        && cx - rx - MARGIN < cw
        && cy + ry + MARGIN > 0.0
        && cy - ry - MARGIN < ch
}

/// Whether a sprite can put any pixel on the canvas (same box test as a layer, no crop).
fn sprite_draws(s: &crate::Sprite, cw: f32, ch: f32) -> bool {
    layer_draws(
        &Layer {
            frame: &s.frame,
            transform: s.transform,
            filters: &[],
        },
        cw,
        ch,
    )
}

/// What must change for a sprite to need redrawing: its picture, placement and blend.
#[derive(Clone)]
struct SpriteKey {
    data: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    transform: Transform,
    invert: bool,
}

impl SpriteKey {
    /// Whether `s` is the same sprite in the same place: the same picture (identity), size,
    /// transform and invert flag. The sprite half of R2b's "the canvas still holds this picture".
    fn matches(&self, s: &crate::Sprite) -> bool {
        Arc::ptr_eq(&self.data, &s.frame.data)
            && self.width == s.frame.width
            && self.height == s.frame.height
            && self.transform == s.transform
            && self.invert == s.invert
    }

    fn of(s: &crate::Sprite) -> Self {
        Self {
            data: s.frame.data.clone(),
            width: s.frame.width,
            height: s.frame.height,
            transform: s.transform,
            invert: s.invert,
        }
    }
}

/// The part of an NV12 picture a layer can show on a canvas of `cw` x `ch`, as (x, y, width, height) in
/// picture pixels, all even, with room for the filter to look past the edge of what is visible. `None`
/// when the layer is rotated, or when most of the picture shows anyway (the whole picture is simpler).
fn nv12_region(l: &Layer<'_>, cw: f32, ch: f32) -> Option<[u32; 4]> {
    let t = &l.transform;
    // Flipped, the visible part is on the picture's other side: use the whole picture.
    if t.is_rotated() || t.flip_x || t.flip_y || !(t.scale_x > 0.0 && t.scale_y > 0.0) {
        return None;
    }
    let (fw, fh) = (l.frame.width & !1, l.frame.height & !1);
    let [cl, ct, cr, cb] = t.crop;
    let (src_w, src_h) = (fw.saturating_sub(cl + cr), fh.saturating_sub(ct + cb));
    if src_w == 0 || src_h == 0 || !(t.x.is_finite() && t.y.is_finite()) {
        return None;
    }
    // At 1:1 with a source exactly half a pixel off the canvas grid, nearest sampling lands on a
    // texel boundary and the cropped and whole textures can round it differently. Use the whole
    // picture: the result is exact and the extra conversion only happens for this rare placement.
    let half = |v: f32| (v.fract().abs() - 0.5).abs() < 1e-4;
    if (t.scale_x - 1.0).abs() < 1e-4 && (half(t.x) || half(t.y)) {
        return None;
    }
    // Visible span along one axis, in picture pixels: from where the canvas starts to where it ends, mapped
    // back through the scale, then widened by what a filter tap can reach (the sampled footprint of one
    // output pixel is 1/scale picture pixels, the widest kernel reaches 3 more).
    let span = |pos: f32,
                scale: f32,
                canvas: f32,
                crop_lo: u32,
                len: u32,
                full: u32|
     -> Option<(u32, u32)> {
        let margin = (1.0 / scale).ceil() + 4.0;
        // In picture pixels: the visible stretch of the cropped picture, then widened past the crop edge
        // too (a filter reads the real pixels beside it), but never outside the picture.
        let lo = crop_lo as f32 + ((0.0 - pos) / scale).max(0.0);
        let hi = crop_lo as f32 + ((canvas - pos) / scale).min(len as f32);
        if !(lo.is_finite() && hi.is_finite()) {
            return None;
        }
        let lo = ((lo - margin).max(0.0).floor() as u32 & !1).min(full);
        let hi = (((hi + margin).max(0.0).ceil() as u32 + 1) & !1).min(full);
        (hi > lo).then_some((lo, hi))
    };
    let (x0, x1) = span(t.x, t.scale_x, cw, cl, src_w, fw)?;
    let (y0, y1) = span(t.y, t.scale_y, ch, ct, src_h, fh)?;
    let (w, h) = (x1 - x0, y1 - y0);
    // Not worth a different texture unless it saves a good part of the work.
    (u64::from(w) * u64::from(h) * 10 < u64::from(fw) * u64::from(fh) * 8).then_some([x0, y0, w, h])
}

#[cfg(test)]
pub(crate) fn nv12_region_for_test(l: &Layer<'_>, cw: f32, ch: f32) -> Option<[u32; 4]> {
    nv12_region(l, cw, ch)
}

fn params_buffer(device: &wgpu::Device, stride: u64, slots: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("params"),
        size: stride * slots as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

struct CachedTexture {
    /// Keeps the frame alive so its pointer can't be reused by a new frame.
    _frame: Arc<Vec<u8>>,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    size: (u32, u32),
    /// The picture the texture holds, when it is a plan slot's (`_frame` is empty then, so the
    /// source's pool gets its buffer back). The same picture again needs no upload.
    content: std::sync::Weak<Vec<u8>>,
    /// Where this texture's top-left sits in the source picture. Zero except for an NV12 picture of
    /// which only the visible part was converted (see `nv12_region`).
    origin: (u32, u32),
    /// For a picture that arrived as NV12: the planes and the conversion target (`texture` and `view`
    /// are the target). Goes back to `spare_yuv` rather than `spare` when the frame is gone.
    yuv: Option<YuvSet>,
}

/// The textures an NV12 source frame needs: its two planes, and the BGRA picture the conversion pass
/// draws from them (which the layer then samples like any other source texture).
struct YuvSet {
    size: (u32, u32),
    y: wgpu::Texture,
    uv: wgpu::Texture,
    out: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    out_view: wgpu::TextureView,
}

/// Converts NV12 planes to BGRA with exactly the integer arithmetic of `ferrous_core::nv12_to_bgra`
/// (BT.709, limited range, Q13, chroma not interpolated), reading the planes as raw bytes so no sampling
/// or float rounding can change a value. A test holds it byte-equal to the CPU function.
const YUV_SHADER: &str = r#"
@group(0) @binding(0) var yt: texture_2d<u32>;
@group(0) @binding(1) var uvt: texture_2d<u32>;
struct V { @builtin(position) pos: vec4<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    var o: V;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    return o;
}
@fragment
fn fs(v: V) -> @location(0) vec4<f32> {
    let p = vec2<i32>(v.pos.xy);
    let luma = i32(textureLoad(yt, p, 0).r);
    let chroma = textureLoad(uvt, vec2<i32>(p.x >> 1u, p.y >> 1u), 0);
    let d = i32(chroma.r) - 128;
    let e = i32(chroma.g) - 128;
    let c = (luma - 16) * 9539;
    let r = clamp((c + 14688 * e + 4096) >> 13u, 0, 255);
    let g = clamp((c - 1747 * d - 4366 * e + 4096) >> 13u, 0, 255);
    let b = clamp((c + 17307 * d + 4096) >> 13u, 0, 255);
    return vec4<f32>(f32(r), f32(g), f32(b), 255.0) / 255.0;
}
"#;

struct YuvPass {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

impl YuvPass {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12 source"),
            source: wgpu::ShaderSource::Wgsl(YUV_SHADER.into()),
        });
        let plane = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Uint,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12 source"),
            entries: &[plane(0), plane(1)],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12 source"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nv12 source"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipe, layout }
    }
}

/// Source textures no longer on screen, kept for reuse: a live source
/// brings a new frame every tick, and uploading into an existing texture
/// is much cheaper than creating (and destroying) one per frame.
///
/// The count cap alone was a size trap (AUDIT-VRAM V2): eight textures of *whatever size* was last
/// evicted - 8 x 4K = 265 MB - so a byte budget bounds it too. Together: 8 textures **and** 64 MiB
/// (8 x 1080p = 66.4 MB just fits; a 4K source keeps one to two). Evicting is largest-first, so the
/// pool adapts to the size the scene actually uses instead of pinning an old one.
const SPARE_TEXTURES: usize = 8;
/// Byte budget of the BGRA spare pool (and, separately, of the NV12 spare sets).
const SPARE_BYTES: u64 = 64 << 20;

/// Bytes of one BGRA texture.
fn bgra_bytes(size: (u32, u32)) -> u64 {
    u64::from(size.0) * u64::from(size.1) * 4
}

/// Bytes of one NV12 spare set: the conversion target plus its two source planes.
fn yuv_set_bytes(size: (u32, u32)) -> u64 {
    let n = u64::from(size.0) * u64::from(size.1);
    n * 4 + n + n / 2
}

/// Pushes a spare BGRA texture, keeping the pool inside **both** caps: [`SPARE_TEXTURES`] and
/// [`SPARE_BYTES`]. Makes room by evicting the largest resident texture first (a pool of 1080p
/// spares must not refuse the 4K picture the scene now uses); a texture larger than the whole budget
/// is not kept at all - one allocation later beats pinning it for the session.
fn spare_push(
    spare: &mut Vec<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
) {
    let new = bgra_bytes(size);
    if new > SPARE_BYTES {
        return;
    }
    let mut total: u64 = spare.iter().map(|(s, ..)| bgra_bytes(*s)).sum();
    while total + new > SPARE_BYTES || spare.len() >= SPARE_TEXTURES {
        let Some((i, _)) = spare
            .iter()
            .enumerate()
            .max_by_key(|(_, (s, ..))| bgra_bytes(*s))
        else {
            break;
        };
        total -= bgra_bytes(spare[i].0);
        spare.swap_remove(i);
    }
    if total + new <= SPARE_BYTES && spare.len() < SPARE_TEXTURES {
        spare.push((size, texture, view));
    }
}

/// [`spare_push`] for the NV12 sets: same two caps, same largest-first eviction.
fn spare_yuv_push(spare: &mut Vec<YuvSet>, set: YuvSet) {
    let new = yuv_set_bytes(set.size);
    if new > SPARE_BYTES {
        return;
    }
    let mut total: u64 = spare.iter().map(|s| yuv_set_bytes(s.size)).sum();
    while total + new > SPARE_BYTES || spare.len() >= SPARE_TEXTURES {
        let Some((i, _)) = spare
            .iter()
            .enumerate()
            .max_by_key(|(_, s)| yuv_set_bytes(s.size))
        else {
            break;
        };
        total -= yuv_set_bytes(spare[i].size);
        spare.swap_remove(i);
    }
    if total + new <= SPARE_BYTES && spare.len() < SPARE_TEXTURES {
        spare.push(set);
    }
}

/// Cache keys at or above this are shared GPU textures (the rest are frame buffer addresses).
const SHARED_KEY: usize = 1 << (usize::BITS - 1);
/// Cache keys for program layer slots: one texture per plan position, so a source that produces a
/// new frame every tick reuses the same texture, view and bind group. Below `SHARED_KEY` so
/// `view_for` resolves them from the normal cache; far above real `Arc` addresses.
const SLOT_KEY: usize = 1 << (usize::BITS - 2);

/// A texture captured on the GPU by another device, opened here.
struct SharedTex {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    last_used: u64,
}

/// Everything a static prefix layer must keep matching to stay cached: its frame identity and size,
/// the whole transform (position, scale, crop, opacity, rotation, filtering and blend), and the
/// filter plan. Cloned only when a prefix is built or the previous frame's keys are recorded.
struct PrefixLayerKey {
    /// Keeps the frame alive, so its address can't be reused by a different picture.
    frame: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    transform: Transform,
    filters: Vec<crate::filters::GpuFilter>,
    /// False for an unknown/plugin filter whose output might depend on more than its parameters.
    /// Such a layer is never put in the prefix (the whole frame full-composes).
    cacheable: bool,
}

/// Only filters whose output is fully determined by the frame and the parameters stored in the key
/// may live in the static prefix. Built-ins qualify; a future plugin/time-varying filter must be
/// added here explicitly (and normally answer false), so it can never be frozen into the cache.
fn filters_cacheable(filters: &[crate::filters::GpuFilter]) -> bool {
    use crate::filters::GpuFilter::*;
    filters.iter().all(|f| match f {
        ChromaKey { .. } | ColorCorrection { .. } | Scroll { .. } | Lut { .. } | Matte { .. } => {
            true
        }
    })
}

impl PrefixLayerKey {
    fn of(layer: &Layer<'_>) -> Self {
        Self {
            frame: layer.frame.identity().clone(),
            width: layer.frame.width,
            height: layer.frame.height,
            transform: layer.transform,
            filters: layer.filters.to_vec(),
            cacheable: filters_cacheable(layer.filters),
        }
    }

    /// True when `layer` is the same picture with the same placement and filters. Pointer identity
    /// (with the old `Arc` held) is what tells a new frame from the one before it, exactly like the
    /// source-texture cache and the scene memo.
    fn matches(&self, layer: &Layer<'_>) -> bool {
        self.cacheable
            && filters_cacheable(layer.filters)
            && Arc::ptr_eq(&self.frame, layer.frame.identity())
            && self.width == layer.frame.width
            && self.height == layer.frame.height
            && self.transform == layer.transform
            && self.filters.as_slice() == layer.filters
    }
}

/// Whether a cached prefix describes these layers on this canvas. Size and layer count are part of
/// the key: a resize (or a format change, which makes a new compositor), or a source add/remove, must
/// rebuild.
fn prefix_matches(
    keys: &[PrefixLayerKey],
    cache_size: (u32, u32),
    canvas_size: (u32, u32),
    total_layers: usize,
    layers: &[Layer<'_>],
) -> bool {
    cache_size == canvas_size
        && total_layers == layers.len()
        && !keys.is_empty()
        && keys.len() <= layers.len()
        && keys
            .iter()
            .zip(layers)
            .all(|(key, layer)| key.matches(layer))
}

/// Pixels along one canvas edge of a damage tile. 32 keeps a 320x240 overlay to ~2-3 % of a 1440p
/// canvas after tile quantisation. Adjacent damaged tiles are merged into horizontal runs before
/// drawing, so the fine grid costs fill granularity, not one draw call per tile.
const DAMAGE_TILE: u32 = 32;

/// A half-open pixel rectangle in canvas coordinates, used by the B3 damage model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DamageRect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl DamageRect {
    fn is_empty(self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// The smallest rectangle containing both (ignores empty inputs).
    fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Clips to a `w` x `h` canvas; empty when entirely outside.
    fn clip(self, w: u32, h: u32) -> Self {
        Self {
            x0: self.x0.max(0).min(w as i32),
            y0: self.y0.max(0).min(h as i32),
            x1: self.x1.max(0).min(w as i32),
            y1: self.y1.max(0).min(h as i32),
        }
    }
}

/// The box a layer can put pixels on, in canvas pixels (half-open once floored/ceiled). `None` when
/// it draws nothing; infinite bounds when the transform is not finite (conservatively everything).
///
/// The box is the unrotated quad, grown by two pixels for the rasteriser and (for a rotated layer)
/// by the circumscribed radius plus the shader's one-pixel antialias padding. The same bounds drive
/// the damage test and the per-tile overlap test in [`GpuCompositor::draw_damage_tiles`].
fn layer_bounds(t: &Transform, src_w: u32, src_h: u32) -> Option<[f32; 4]> {
    let [cl, ct, cr, cb] = t.crop;
    let w = src_w.saturating_sub(cl + cr) as f32;
    let h = src_h.saturating_sub(ct + cb) as f32;
    if w <= 0.0 || h <= 0.0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0 {
        return None;
    }
    let (hw, hh) = (w * t.scale_x / 2.0, h * t.scale_y / 2.0);
    let (cx, cy) = (t.x + hw, t.y + hh);
    if !(cx.is_finite() && cy.is_finite() && hw.is_finite() && hh.is_finite()) {
        return Some([
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        ]);
    }
    let (rx, ry) = if t.is_rotated() {
        let r = hw.hypot(hh);
        (r, r)
    } else {
        (hw, hh)
    };
    const MARGIN: f32 = 2.0;
    Some([
        cx - rx - MARGIN,
        cy - ry - MARGIN,
        cx + rx + MARGIN,
        cy + ry + MARGIN,
    ])
}

/// Pixel damage for a layer, from the same bounds the tile draw uses.
fn layer_damage(t: &Transform, src_w: u32, src_h: u32, canvas: (u32, u32)) -> DamageRect {
    let Some(b) = layer_bounds(t, src_w, src_h) else {
        return DamageRect::default();
    };
    if !b.iter().all(|v| v.is_finite()) {
        return DamageRect {
            x0: 0,
            y0: 0,
            x1: canvas.0 as i32,
            y1: canvas.1 as i32,
        };
    }
    DamageRect {
        x0: b[0].floor() as i32,
        y0: b[1].floor() as i32,
        x1: b[2].ceil() as i32,
        y1: b[3].ceil() as i32,
    }
    .clip(canvas.0, canvas.1)
}

/// Whether a *dynamic* layer may take part in tile mode. Conservative by design (BEYOND-OBS §6):
/// axis-aligned, normal blend, no filters at all. The static prefix may contain anything: its
/// pixels are cached and a tile blit copies them verbatim, filters included. Any doubt means a
/// full compose.
fn layer_tile_safe(l: &Layer<'_>) -> bool {
    let t = &l.transform;
    !t.is_rotated()
        && t.blend == ferrous_core::BlendMode::Normal
        && t.scale_x > 0.0
        && t.scale_y > 0.0
        // A NaN/infinite position can't be bounded; the shader would draw it somewhere unknown.
        && t.x.is_finite()
        && t.y.is_finite()
        && l.filters.is_empty()
}

/// What [`GpuCompositor::record`] does with the canvas this frame.
///
/// `Full` always redraws everything (the safe default). `Tiles` keeps the canvas from the previous
/// frame and redraws only `tiles`; an empty list is a valid "nothing moved" frame (the canvas is
/// simply copied out). Taking the plan consumes the tile list, so the two `record` calls of a
/// pipelined prime draw the tiles once and copy the canvas twice.
#[derive(Default)]
struct TilePlan {
    /// Total tiles on the canvas for this frame (a counter gauge).
    total: u32,
    /// True when this frame uses tile compositing.
    tile: bool,
    /// This frame's layers are tile-safe even though it may have to full-compose (a prefix build, a
    /// lost canvas, or broad damage). The shared-preview path uses it to keep the persistent canvas
    /// warm so the next frame can tile, instead of drawing into a rotating ring slot.
    wanted: bool,
    /// Row-major indices of the tiles to redraw (empty means the canvas already matches).
    tiles: Vec<u32>,
    /// Horizontal runs of adjacent damaged tiles, as (x, y, width, height) canvas pixels. Merging
    /// them keeps one scissor/draw per run instead of one per 64 px tile.
    runs: Vec<[u32; 4]>,
}

/// A drawn layer: its bind group, blend pipeline index, and canvas-space bounds for tile culling.
struct DrawnLayer {
    bind: wgpu::BindGroup,
    blend: usize,
    /// A cursor sprite drawn with the destination-inverting blend instead of `pipelines[blend]`.
    invert: bool,
    bounds: [f32; 4],
}

/// Solid-fill pipeline for clearing a damaged tile to the canvas background and (with
/// `FERROUS_DAMAGE_DEBUG`) tinting damaged tiles. No bind group: the two fragment entry points
/// return constants.
struct SolidPass {
    clear: wgpu::RenderPipeline,
    tint: wgpu::RenderPipeline,
}

const SOLID_SHADER: &str = r#"
@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// The opaque canvas background (the compositor never touches alpha).
@fragment
fn clear() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0, 0.0, 0.0, 1.0);
}

// Magenta wash for the debug view; alpha keeps the picture visible underneath.
@fragment
fn tint() -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 1.0, 0.30);
}
"#;

impl SolidPass {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("damage solid"),
            source: wgpu::ShaderSource::Wgsl(SOLID_SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("damage solid"),
            bind_group_layouts: &[],
            ..Default::default()
        });
        let pipeline = |label, entry: &str, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Bgra8Unorm,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            clear: pipeline("damage clear", "clear", None),
            tint: pipeline(
                "damage tint",
                "tint",
                Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::SrcAlpha,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
            ),
        }
    }
}

/// What to do with the static prefix this composition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrefixPlan {
    /// No prefix: draw every layer into the canvas (the first frame, a changed bottom layer, or an
    /// unsafe layout). This is the default and must always be correct.
    None,
    /// The cached prefix still matches: draw it as one quad and then the layers above it.
    Hit(usize),
    /// `n` bottom layers are stable; precompose them into a fresh cache and draw that, then the
    /// layers above them. The frame that fills the cache pays an extra offscreen pass.
    Build(usize),
}

/// The canvas-sized texture the static prefix is composed into.
///
/// Kept across rebuilds: a scene change re-renders the bottom layers into the **same** texture, so
/// only the first build (and a canvas resize) allocates one (R5 of `AUDIT-RENDER-PIPELINE.md`).
struct PrefixTarget {
    size: (u32, u32),
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Samples `view`; drawn full-screen on a cache hit.
    bind: wgpu::BindGroup,
}

/// The precomposed static prefix: which layers are cached and for which draw list. The pixels live in
/// [`PrefixTarget`], which outlives the metadata.
struct PrefixCache {
    size: (u32, u32),
    /// Layers in the whole draw list when this cache was built. A source add/remove anywhere is
    /// treated as an invalidation (the brief's conservative rule); the next builds can then absorb
    /// stable layers that were added above the old prefix.
    total_layers: usize,
    layers: Vec<PrefixLayerKey>,
}

/// Copies the cached prefix into the canvas (one full-screen quad, one texel load per pixel).
struct PrefixPass {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

const PREFIX_SHADER: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    // One-to-one: load the exact texel rather than filtering it again.
    return textureLoad(tex, vec2<i32>(pos.xy), 0);
}
"#;

impl PrefixPass {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("static prefix"),
            source: wgpu::ShaderSource::Wgsl(PREFIX_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("static prefix"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("static prefix"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("static prefix"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipe, layout }
    }
}

/// The GPU transition mix (`DESIGN-TRANSITIONS.md` §3.1, variant A): two canvas-sized scratch
/// pictures and one full-screen pass that samples both. The outgoing scene is drawn into `from`,
/// the incoming one into `to`, and the pass writes the program target directly — no CPU read-back,
/// no frame copy, no upload, and no third compose for the encoders.
///
/// Cost (`GPU-BUDGET.md`): one full-canvas fill pass per transition frame, two extra canvas-sized
/// BGRA textures of VRAM, and one extra submit per scene picture. It replaces two BGRA read-backs,
/// a full-frame CPU blend, one upload, and the extra compose the encoders used to need. A cut never
/// creates this pass.
struct TransitionPass {
    pipe: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    uniform: wgpu::Buffer,
    /// Nearest: a transition is a 1:1 composite of two canvas-sized pictures; filtering would blur
    /// the edge the CPU reference keeps sharp.
    pictures: wgpu::Sampler,
    /// Linear: luma maps and matte videos are scaled to the canvas, exactly as the CPU does.
    masks: wgpu::Sampler,
    /// The textures behind the two views (kept so the views own their storage explicitly).
    _from: wgpu::Texture,
    from_view: wgpu::TextureView,
    _to: wgpu::Texture,
    to_view: wgpu::TextureView,
    /// The mask currently bound (1x1 black when the kind has none).
    _mask: wgpu::Texture,
    mask_view: wgpu::TextureView,
    mask_size: (u32, u32),
    /// The identity of the mask's content that is in `_mask` (size + the map's process-unique
    /// version, or 0 for a mask rebuilt every frame). An unchanged luma map is not uploaded again
    /// (R3 of `AUDIT-RENDER-PIPELINE.md`).
    mask_id: Option<(u32, u32, u64)>,
    size: (u32, u32),
}

/// Per-frame parameters of the mix. `params.x` is the kind (see `transition_uniform`), `params.y`
/// the eased progress, `params.z` the raw progress and `params.w` the luma softness. `opts.xy` is
/// the direction unit vector for slide/swipe, `opts.z` the invert flag.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TransitionUniform {
    params: [f32; 4],
    opts: [f32; 4],
    color: [f32; 4],
    size: [f32; 4],
}

/// A mix queued for the next `record`: the scratch views to sample, its parameters, and the layers
/// drawn over the mixed picture (a stinger's video, a matte video's picture half).
struct PendingMix {
    uniform: TransitionUniform,
    from_view: wgpu::TextureView,
    to_view: wgpu::TextureView,
    mask_view: wgpu::TextureView,
    overlay: Vec<DrawnLayer>,
}

const TRANSITION_SHADER: &str = r#"
struct Mix {
    params: vec4<f32>,   // kind, eased progress, raw progress, softness
    opts: vec4<f32>,     // direction x, direction y, invert, 0
    color: vec4<f32>,    // fade-to-colour, in the canvas's component order (BGRA)
    size: vec4<f32>,     // canvas width, height
};
@group(0) @binding(0) var<uniform> u: Mix;
@group(0) @binding(1) var from_tex: texture_2d<f32>;
@group(0) @binding(2) var to_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var pics: sampler;
@group(0) @binding(5) var masks: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// One texel of the finished canvas. The two pictures are BGRA, so sampling and writing keep the
// same component order and the CPU path's semantics hold unchanged.
@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy / u.size.xy;
    let kind = u.params.x;
    let e = u.params.y;
    let p = u.params.z;
    let soft = u.params.w;
    let a = textureSample(from_tex, pics, uv);
    let b = textureSample(to_tex, pics, uv);
    // fade
    if (kind < 0.5) {
        return mix(a, b, e);
    }
    // fade to colour: outgoing -> colour -> incoming
    if (kind < 1.5) {
        if (e < 0.5) {
            return mix(a, u.color, e * 2.0);
        }
        return mix(u.color, b, (e - 0.5) * 2.0);
    }
    // swipe: the incoming picture moves in over the outgoing one
    if (kind < 2.5) {
        let src = uv - u.opts.xy * (1.0 - e);
        if (all(src >= vec2<f32>(0.0)) && all(src <= vec2<f32>(1.0))) {
            return textureSample(to_tex, pics, src);
        }
        return a;
    }
    // slide: both pictures move, the outgoing one out the opposite side
    if (kind < 3.5) {
        let dst_b = uv - u.opts.xy * (1.0 - e);
        if (all(dst_b >= vec2<f32>(0.0)) && all(dst_b <= vec2<f32>(1.0))) {
            return textureSample(to_tex, pics, dst_b);
        }
        let dst_a = uv + u.opts.xy * e;
        if (all(dst_a >= vec2<f32>(0.0)) && all(dst_a <= vec2<f32>(1.0))) {
            return textureSample(from_tex, pics, dst_a);
        }
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    // luma (4) and track matte (5): a greyscale map decides where the incoming picture shows
    var l = textureSample(mask_tex, masks, uv).r;
    if (u.opts.z > 0.5) {
        l = 1.0 - l;
    }
    var t: f32;
    if (kind < 4.5) {
        // OBS's luma wipe: a pixel switches when the sweep passes its luma value, with a
        // `softness`-wide blend band. Same arithmetic as ferrous_render::transitions::luma_mix.
        let time = p * (1.0 + soft);
        if (l <= time - soft) {
            t = 1.0;
        } else if (l >= time) {
            t = 0.0;
        } else {
            t = (time - l) / max(soft, 1e-6);
        }
    } else {
        // matte_mix's `m + (m >> 7)`: white is fully the incoming scene.
        let m = floor(l * 255.0 + 0.5);
        t = (m + select(0.0, 1.0, m >= 128.0)) / 256.0;
    }
    return mix(a, b, clamp(t, 0.0, 1.0));
}
"#;

impl TransitionPass {
    fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("transition mix"),
            source: wgpu::ShaderSource::Wgsl(TRANSITION_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("transition mix"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("transition mix"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("transition mix"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("transition mix"),
            size: std::mem::size_of::<TransitionUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pictures = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("transition pictures"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let masks = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("transition masks"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let scratch = |label: &str| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&Default::default());
            (texture, view)
        };
        let (from, from_view) = scratch("transition outgoing");
        let (to, to_view) = scratch("transition incoming");
        let (mask, mask_view) = mask_texture(device, (1, 1));
        Self {
            pipe,
            layout,
            uniform,
            pictures,
            masks,
            _from: from,
            from_view,
            _to: to,
            to_view,
            _mask: mask,
            mask_view,
            mask_size: (1, 1),
            mask_id: None,
            size,
        }
    }

    /// Binds a mask (a luma map or a matte's brightness), or a 1x1 black texture when the kind has
    /// none. Returns the view the mix's bind group samples, and whether the texture was uploaded.
    ///
    /// `mask` is `(width, height, id, bytes)`; `id` is the map's process-unique content version, or
    /// **0 for "upload every frame"** (a matte video, whose mask is rebuilt per frame). A luma map
    /// keeps its version while the wipe and its size are unchanged, so its 2 MB are uploaded once
    /// per transition instead of once per frame (R3).
    fn set_mask(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: Option<(u32, u32, u64, &[u8])>,
    ) -> (wgpu::TextureView, bool) {
        match mask {
            Some((w, h, id, data)) if w > 0 && h > 0 && data.len() >= (w as usize * h as usize) => {
                if self.mask_size != (w, h) {
                    let (texture, view) = mask_texture(device, (w, h));
                    self._mask = texture;
                    self.mask_view = view;
                    self.mask_size = (w, h);
                }
                let fresh = id == 0 || self.mask_id != Some((w, h, id));
                if fresh {
                    queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self._mask,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &data[..w as usize * h as usize],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(w),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.mask_id = Some((w, h, id));
                }
                (self.mask_view.clone(), fresh)
            }
            _ => {
                if self.mask_size != (1, 1) {
                    let (texture, view) = mask_texture(device, (1, 1));
                    self._mask = texture;
                    self.mask_view = view;
                    self.mask_size = (1, 1);
                }
                self.mask_id = None;
                (self.mask_view.clone(), false)
            }
        }
    }
}

fn mask_texture(device: &wgpu::Device, size: (u32, u32)) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("transition mask"),
        size: wgpu::Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

/// The mix parameters for one kind. `None` means "no mix": a cut is the old single-compose path.
fn transition_uniform(
    kind: &TransitionKind,
    progress: f32,
    size: (u32, u32),
) -> Option<TransitionUniform> {
    let p = progress.clamp(0.0, 1.0);
    let eased = crate::transitions::ease(p);
    let mut u = TransitionUniform {
        params: [0.0; 4],
        opts: [0.0; 4],
        color: [0.0, 0.0, 0.0, 1.0],
        size: [size.0 as f32, size.1 as f32, 0.0, 0.0],
    };
    let direction = |d: TransitionDirection| match d {
        TransitionDirection::Left => (1.0, 0.0),
        TransitionDirection::Right => (-1.0, 0.0),
        TransitionDirection::Up => (0.0, 1.0),
        TransitionDirection::Down => (0.0, -1.0),
    };
    match kind {
        TransitionKind::Cut => return None,
        TransitionKind::Fade => u.params = [0.0, eased, p, 0.0],
        TransitionKind::FadeToColor { bgra } => {
            u.params = [1.0, eased, p, 0.0];
            u.color = [
                bgra[0] as f32 / 255.0,
                bgra[1] as f32 / 255.0,
                bgra[2] as f32 / 255.0,
                bgra[3] as f32 / 255.0,
            ];
        }
        TransitionKind::Swipe { direction: d } => {
            u.params = [2.0, eased, p, 0.0];
            let (x, y) = direction(*d);
            u.opts = [x, y, 0.0, 0.0];
        }
        TransitionKind::Slide { direction: d } => {
            u.params = [3.0, eased, p, 0.0];
            let (x, y) = direction(*d);
            u.opts = [x, y, 0.0, 0.0];
        }
        TransitionKind::Luma {
            softness, invert, ..
        } => {
            u.params = [4.0, eased, p, softness.clamp(0.0, 1.0)];
            u.opts = [0.0, 0.0, if *invert { 1.0 } else { 0.0 }, 0.0];
        }
        TransitionKind::Matte { invert, .. } => {
            u.params = [5.0, eased, p, 0.0];
            u.opts = [0.0, 0.0, if *invert { 1.0 } else { 0.0 }, 0.0];
        }
        // A stinger's picture is the video overlaid after the mix; underneath it is a cut at
        // `cut_point_ms`, which the engine passes as progress 0 or 1.
        TransitionKind::Stinger { .. } => u.params = [0.0, eased, p, 0.0],
    }
    Some(u)
}

/// Process-wide source of shared-preview generation ids. A per-compositor counter would repeat
/// `generation == 1` after a settings change recreated the compositor, making the engine mistake a
/// new ring for the one a consumer still holds.
static SHARED_PREVIEW_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Process-wide source of **window-preview** ids, the same shape as the shared-ring counter above
/// and for the same reason: the shell re-points its egui texture only when the generation it is
/// handed differs from the one it registered (`app/src/app/preview.rs::register_window_preview`), so
/// a rebuilt compositor that started again at `1` would leave the pane sampling the previous
/// compositor's texture (a frozen preview) instead of the live one. One `u64` for the process: it
/// cannot wrap in a session, and every preview texture a compositor creates — including the first
/// one after a rebuild, a canvas resize, a released canvas or a preview-size change — takes a value
/// no earlier texture had.
static WINDOW_PREVIEW_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_window_preview_generation() -> u64 {
    WINDOW_PREVIEW_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// Rings whose compositor is gone but whose generation a consumer may still hold. A settings
/// change recreates the compositor and therefore the wgpu device; keeping these rings here (and
/// hence their wgpu textures, which keep the device alive) makes an in-flight Qt frame safe.
#[cfg(windows)]
static RETIRED_SHARED_RINGS: std::sync::Mutex<Vec<(SharedCanvasRing, std::time::Instant)>> =
    std::sync::Mutex::new(Vec::new());

/// How long a retired generation may stay "held" before the lease is treated as leaked. A consumer
/// releases its lease every Qt frame, so a generation untouched for this long is a bug (a wedged
/// render thread or an abandoned acquire); keeping it would pin the whole D3D12 device for the life of
/// the process. Dropping it is the last resort and is logged.
#[cfg(windows)]
const RETIRED_RING_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(windows)]
fn retain_live_rings(rings: &mut Vec<(SharedCanvasRing, std::time::Instant)>) {
    let now = std::time::Instant::now();
    rings.retain(|(ring, kept)| {
        let live = ring.in_use();
        let age = now.duration_since(*kept);
        if live && age > RETIRED_RING_MAX_AGE {
            log::warn!(
                "[ring] retired shared generation {} still held after {:.1}s; dropping it (leaked lease)",
                ring.generation(),
                age.as_secs_f32()
            );
            return false;
        }
        live
    });
}

#[cfg(windows)]
fn prune_retired_rings() {
    let mut rings = RETIRED_SHARED_RINGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    retain_live_rings(&mut rings);
}

#[cfg(windows)]
fn keep_retired_rings(rings: impl IntoIterator<Item = SharedCanvasRing>) {
    let now = std::time::Instant::now();
    let mut keeper = RETIRED_SHARED_RINGS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    keeper.extend(rings.into_iter().map(|ring| (ring, now)));
    retain_live_rings(&mut keeper);
}

/// A retired shared-preview ring that is still kept, for the per-rebuild log line and the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetiredRingInfo {
    pub generation: u64,
    /// Leases still held on it (a Qt consumer's acquire, or the engine's published-preview hold).
    pub users: usize,
}

/// The retired rings still kept (empty off Windows). Does not prune.
pub fn retired_shared_rings() -> Vec<RetiredRingInfo> {
    #[cfg(windows)]
    {
        RETIRED_SHARED_RINGS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(r, _)| RetiredRingInfo {
                generation: r.generation(),
                users: r.users(),
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Drops every retired ring that nobody holds any more (their textures, fences and shared NT handles
/// go with them) and returns the ones still kept. The engine calls this whenever a lease ends, so a
/// ring is freed when its last consumer lets go instead of waiting for the next rebuild.
pub fn prune_retired_shared_rings() -> Vec<RetiredRingInfo> {
    #[cfg(windows)]
    prune_retired_rings();
    retired_shared_rings()
}

/// How long [`GpuCompositor::teardown_after_loss`] may wait for the dead device's queue to drain.
/// A removed device signals its fences at once, and a destroyed one only has the frames that were in
/// flight; the cap is for a driver that never answers.
#[cfg(windows)]
const TEARDOWN_POLL_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// What [`GpuCompositor::teardown_after_loss`] did (one line in the rebuild log).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceTeardown {
    /// The device is the shell's: left alone (the shell owns and polls it).
    pub lent: bool,
    /// `device.destroy()` and a final poll ran.
    pub polled: bool,
    /// How the poll ended: `queue-empty` (everything was released), `wait-succeeded`, `poll`,
    /// `timeout`, `poll-after-error` or `error`. Empty when no poll ran.
    pub poll_result: &'static str,
    /// Milliseconds the teardown took.
    pub took_ms: u64,
}

/// A compositor's own device, handed to the renderer that replaces it.
///
/// A settings change re-spawns the render thread (the loop captures `VideoSettings` by value), but
/// most video changes only need new *textures*, not a new D3D12 device: canvas size, fps, the
/// vertical size, the encoder sizes, the capture flags. [`GpuCompositor::device_handoff`] offers the
/// adapter/device/queue so the next renderer runs on the same device (R7 of
/// `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`); the ones that change *which* device is wanted (the
/// renderer mode, or whether the compositor borrows the window's device) discard it and rebuild.
pub struct DeviceHandoff {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The [`GpuCompositor::device_serial`] of the device being handed over.
    pub serial: u64,
}

/// Serials handed to devices the compositors create. Never reused, so a rebuilt renderer can prove
/// it kept its predecessor's device by comparing serials.
static NEXT_DEVICE_SERIAL: AtomicU64 = AtomicU64::new(1);

/// How many D3D12/wgpu devices this process has created (the counter behind
/// [`GpuCompositor::device_serial`]): the vertical canvas sharing the program's device must leave it
/// unchanged (R7 follow-up: one device for both canvases).
pub fn device_creations() -> u64 {
    NEXT_DEVICE_SERIAL.load(Ordering::Relaxed) - 1
}

/// Per-frame temporaries of one composition, kept across frames so a steady frame allocates nothing
/// (R8 of `AUDIT-RENDER-PIPELINE.md`).
///
/// The vectors are taken out with [`take_scratch`] while a composition runs (the code needs `&mut
/// self` in between, which a field borrow would forbid) and put back afterwards — by the caller for
/// the returned draw list, by `prepare_mode` for the rest. `growths` counts the times a vector had to
/// grow; a steady frame adds 0.
#[derive(Default)]
struct Scratch {
    order: Vec<usize>,
    regions: Vec<Option<[u32; 4]>>,
    keys: Vec<Option<usize>>,
    live_luts: Vec<usize>,
    views: Vec<Option<wgpu::TextureView>>,
    staged: Vec<u8>,
    /// The draw list a `prepare` built; the caller puts it back after `record`.
    groups: Vec<DrawnLayer>,
    /// The input layer of every group (the multiview sheet maps cells back through it).
    inputs: Vec<usize>,
    reused: Vec<usize>,
    gone: Vec<usize>,
    sprite_keys: Vec<usize>,
    sprite_groups: Vec<Vec<(usize, wgpu::TextureView)>>,
    /// Growable buffers that had to (re)allocate: 0 on a steady frame (the counter).
    growths: u64,
    /// Views found ready-made in the device's store, by layer.
    ready: Vec<Option<wgpu::TextureView>>,
}

/// Takes a scratch vector for use, reserving `n` elements first and counting a growth only when it
/// actually has to allocate. See [`Scratch`].
fn take_scratch<T>(v: &mut Vec<T>, n: usize, growths: &mut u64) -> Vec<T> {
    let mut v = std::mem::take(v);
    if v.capacity() < n {
        *growths += 1;
        v.reserve(n);
    }
    v.clear();
    v
}

/// The frame's last work has gone to `queue`: see [`crate::settle`].
fn settle(queue: &wgpu::Queue) {
    #[cfg(windows)]
    // SAFETY: only used to reach the raw queue, which is a counted reference.
    if let Some(hal) = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() } {
        crate::settle::after(hal.as_raw());
    }
    #[cfg(not(windows))]
    let _ = queue;
}

pub struct GpuCompositor {
    pub(crate) device: wgpu::Device,
    queue: wgpu::Queue,
    /// One per blend mode, indexed by `BlendMode as usize`.
    pipelines: Vec<wgpu::RenderPipeline>,
    /// The destination-inverting pipeline for monochrome cursor sprites.
    invert_pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Per-layer parameters, one aligned slot each, rewritten every frame (grows on demand).
    ubo: wgpu::Buffer,
    /// Bind groups of the layers drawn last frame, by texture view. A group is kept while its view
    /// is still one of the live textures (cache, spare pool or shared set), so it can never hold a
    /// retired texture.
    layer_binds: HashMap<wgpu::TextureView, wgpu::BindGroup>,
    ubo_slots: usize,
    ubo_stride: u64,
    /// The private canvas. `None` while no consumer needs it ([`Self::set_canvas_usage`]): an unused
    /// canvas costs no VRAM, which is what makes a vertical-only session skip the horizontal one.
    target: Option<wgpu::Texture>,
    /// Two readback slots: while the CPU reads one, the GPU fills the other.
    slots: Vec<Slot>,
    /// Slot holding a submitted frame that hasn't been read yet.
    pending: Option<usize>,
    /// When that submission was made. A pipeline frame older than `PENDING_STALE_AFTER` is
    /// discarded instead of handed back after an idle gap (see `compose_pipelined`).
    pending_since: Option<std::time::Instant>,
    /// `frames`' value when `pending` was recorded. A synchronous composition keeps the in-flight
    /// frame only while no composition has happened since (R13); see `compose_into_sprites`.
    pending_frame: u64,
    padded_row: u32,
    nv12: Option<Nv12Pass>,
    width: u32,
    height: u32,
    cache: HashMap<usize, CachedTexture>,
    /// What this device has already uploaded and filtered, shared with the other canvas's
    /// compositor (see [`crate::share`]).
    store: crate::share::PictureStore,
    /// Off with `FERROUS_NO_SOURCE_SHARE=1`: every compositor does all its own work every frame,
    /// for a comparison.
    share_sources: bool,
    /// Source pictures sent to the GPU since the start.
    uploads: u64,
    /// Rows sent into textures that already existed (see `ferrous_core::Changes`).
    uploaded_rows: u64,
    /// Cache keys the last preview side render used. The side render evicts only its own stale
    /// source textures, never the program's, and returns them to the spare pool for reuse.
    side_used: Vec<usize>,
    /// Shared GPU frames drawn by the last preview side render. Kept apart from the program's
    /// `held` slots so a pane that composes while the program is idle cannot pin frames or release
    /// the program's early.
    side_held: Vec<Arc<ferrous_core::SharedFrame>>,
    /// Studio Mode's pane, Multiview tiles and the watched source (see [`aside`]).
    asides: aside::Asides,
    /// Pictures nobody reads back that the card has not finished yet, oldest first (see
    /// [`Self::set_aside`]).
    late: VecDeque<Late>,
    /// Timestamp buffers of finished ones, for the next.
    spare_ts: Vec<wgpu::Buffer>,
    /// Set while a side render uploads its layers (see `texture_for`).
    side_preparing: bool,
    /// Set while the multiview sheet's tiles upload. Kept apart from the preview's set: the pane and
    /// the grid publish in the same frame, and sharing one set would evict each other's textures
    /// (both re-upload every frame) and release the other's capture frames early.
    sheet_preparing: bool,
    /// Shared GPU frames drawn by the last sheet compose.
    sheet_held: Vec<Arc<ferrous_core::SharedFrame>>,
    /// Cache keys the last sheet compose used (its own eviction set, like [`Self::side_used`]).
    sheet_used: Vec<usize>,
    /// Shared textures opened so far, by ring slot id; dropped when unused for a while.
    shared: HashMap<u64, SharedTex>,
    /// The precomposed static prefix (B4), and the pipeline that copies it into the canvas.
    prefix: Option<PrefixCache>,
    /// The texture the prefix is composed into, kept across rebuilds (R5).
    prefix_target: Option<PrefixTarget>,
    /// Per-frame temporaries, reused across frames (R8).
    scratch: Scratch,
    prefix_pass: Option<PrefixPass>,
    /// B3: what the next `record` should redraw. Filled by `prepare`; consumed by `record`.
    tile_plan: TilePlan,
    /// B3: the canvas texture holds the picture described by `last_layers` (so untouched tiles can
    /// be kept). Cleared whenever a composition draws into the shared ring instead of the canvas.
    canvas_fresh: bool,
    /// R2b: the canvas's content generation. Bumped by [`Self::canvas_changed`] whenever the canvas
    /// picture may differ from the one the previous generation described; a ring slot remembers the
    /// generation it was copied at, and a publication at the same generation skips the copy.
    canvas_generation: u64,
    /// B3: reusable per-tile damage marks (one byte per tile), so no frame allocates.
    damage_mark: Vec<u8>,
    /// B3: tiles on the canvas at the last composition (a counter gauge).
    damage_canvas_tiles_gauge: u64,
    /// B3: solid-fill pipeline for clearing/tinting damaged tiles (made on first use).
    solid_pass: Option<SolidPass>,
    /// B3: `FERROUS_NO_DAMAGE` read once at startup: the escape hatch and A/B switch.
    damage_enabled: bool,
    /// B3: `FERROUS_DAMAGE_DEBUG`: tint damaged tiles in the output (the canvas is restored before
    /// the next frame, so the tint never becomes stale content).
    damage_debug: bool,
    /// B3: the engine is blending a scene transition on the CPU this frame; force full composes.
    transition_active: bool,
    /// The previous drawn frame's layers, to find the bottom layers that stayed unchanged. Holds
    /// their frames, so a pointer can't be reused by a different picture.
    last_layers: Vec<PrefixLayerKey>,
    /// The previous frame's sprites (cursor overlays), for damage: their old and new boxes are
    /// marked, so a moving pointer only redraws the tiles it crossed.
    last_sprites: Vec<SpriteKey>,
    /// Layers in the prefix cached by the last composition (a gauge for the counters).
    prefix_layers_gauge: u64,
    /// `FERROUS_NO_STATIC_PREFIX` read once at startup: an escape hatch and an A/B switch.
    prefix_enabled: bool,
    /// Capture fences opened so far, by fence id, with the frame count they were last waited on.
    #[cfg(windows)]
    fences: HashMap<u64, (windows::Win32::Graphics::Direct3D12::ID3D12Fence, u64)>,
    /// Shared frames drawn by the last two compositions: their ring slots stay off limits to the
    /// capture until the GPU is done reading them.
    held: [Vec<Arc<ferrous_core::SharedFrame>>; 2],
    frames: u64,
    /// False once a shared texture could not be opened (wrong adapter, not DX12): the engine then
    /// uses CPU frames for good.
    shared_ok: bool,
    spare: Vec<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
    /// NV12 source conversion (made when the first NV12 frame arrives) and its spare texture sets.
    yuv: Option<YuvPass>,
    spare_yuv: Vec<YuvSet>,
    /// Video filter passes (chroma key, colour, scroll, LUT, background mask).
    /// Created the first time a layer has filters, so a driver problem with these shaders can't stop startup.
    fx: Option<Fx>,
    /// The scene-transition mix: two canvas scratch pictures, one full-screen pass. Made on the
    /// first transition (a cut never touches it) and kept for the compositor's life: the canvases
    /// are recycled, so allocating them per switch would stall the render thread.
    transition: Option<TransitionPass>,
    /// The mix `record` must draw instead of composing `groups` (set for one call).
    pending_mix: Option<PendingMix>,
    /// Set while a transition's scene pictures upload, so shared capture frames are held with the
    /// transition (never released before its submit) instead of with the program's rotation.
    transition_preparing: bool,
    transition_held: Vec<Arc<ferrous_core::SharedFrame>>,
    /// B5: run consecutive built-in filters in one pass. `FERROUS_NO_FILTER_FUSION=1` forces the
    /// old one-pass-per-filter path (the reference the parity test compares against).
    fx_fusion: bool,
    adapter_name: String,
    /// The adapter this compositor runs on, kept so a rebuilt renderer can reuse the device
    /// instead of creating another one (R7; see [`GpuCompositor::device_handoff`]).
    adapter: wgpu::Adapter,
    /// Process-unique id of the device this compositor runs on: 0 for a device the compositor does
    /// not own (the window's), otherwise the serial assigned when it was created. A handoff keeps
    /// it, a fresh device gets a new one — which is what the reuse test compares.
    device_serial: u64,
    software: bool,
    /// Timestamp queries around the compositing pass, when supported.
    timing: Option<Timing>,
    /// Timestamp queries around a preview target's side render, when supported. Read one side
    /// frame late (a poll, never a wait), so measuring the pane never stalls the render thread.
    side_timing: Option<SideTiming>,
    /// Timestamp ticks per nanosecond (the query period), for [`SideTiming`].
    timestamp_period: f32,
    /// GPU time of the last preview side render that could be read, in milliseconds.
    last_side_gpu_ms: Option<f32>,
    /// The multiview grid's tile sheet (tier (b)): a side-rendered target at the tile-grid size,
    /// deliberately not a [`CanvasTarget`]. Off unless the engine enables it.
    #[cfg(windows)]
    multiview_sheet: Option<TileSheet>,
    /// The same timestamp queries for the sheet's pass: its own set, so the grid's cost is not
    /// folded into the pane's reading (or the other way round).
    multiview_sheet_timing: Option<SideTiming>,
    /// GPU time of the last multiview sheet compose that could be read, in milliseconds.
    last_multiview_sheet_gpu_ms: Option<f32>,
    /// Collect GPU pass timestamps: query writes on the passes, then a resolve, copy, map and read
    /// when the frame is collected. Off by default, so a composition does no timestamp work unless
    /// a stats consumer is watching (see [`Self::set_timestamp_collection`]).
    timestamp_collection: bool,
    last_gpu_ms: Option<f32>,
    /// Pass times for the perf log, handed out once (see `take_perf_ms`): the composite pass, and the
    /// NV12 conversion passes together.
    perf_pass_ms: Option<f32>,
    perf_yuv_ms: Option<f32>,
    /// The four segment spans of the last submission (copy+restore, read-back, preview, feed), in
    /// milliseconds, handed out once like the pass times.
    perf_seg_ms: Option<[f32; SEGMENTS]>,
    /// The preview pass's own time, handed out once (see `take_preview_perf_ms`).
    perf_preview_ms: Option<f32>,
    /// The whole compose submission (passes, copies, encoder feed), handed out once (see
    /// `take_perf_total_ms`).
    /// `None` when the device cannot write timestamps on an encoder.
    perf_total_ms: Option<f32>,
    /// Whether the device supports `TIMESTAMP_QUERY_INSIDE_ENCODERS` (the compose-submit pair).
    encoder_timestamps: bool,
    /// NV12 conversion passes timed so far this frame.
    yuv_timed_now: u32,
    /// How long the last read-back waited for the GPU (the CPU time spent blocked, not GPU work).
    last_wait_ms: f32,
    /// Waits that gave up in a row, and in total (see `GPU_WAIT_LIMIT`).
    stalls: u32,
    stalls_total: u64,
    /// In-process hardware encoder groups fed straight from the canvas texture (Windows, D3D12).
    /// One group per session; every output attached to it reads the group's slot copies.
    #[cfg(windows)]
    encoders: Vec<EncoderGroup>,
    /// D1-B: the group and slot this frame composed into directly, waiting for its fence signal.
    #[cfg(windows)]
    slot_compose: Option<(usize, ferrous_nvenc::fabric::Pending)>,
    /// D1-B: `FERROUS_ENCODER_SLOT_SHARED` read once at construction.
    slot_shared: bool,
    /// Set while the program picture is being composed: its output-frame number.
    encode_pts: Option<u64>,
    /// Copy the finished picture back as BGRA. Off when nothing on the CPU needs the picture itself
    /// this frame (only NV12 for an encoder, or only the GPU encoders): the 4-bytes-a-pixel read-back
    /// is the biggest per-frame cost of the GPU path.
    want_bgra: bool,
    /// Make the NV12 in JPEG's YCbCr (for the JPEG Link) instead of video's.
    nv12_jfif: bool,
    /// Write JPEG chroma at full resolution (4:4:4): one Cb/Cr pair per pixel instead of per 2x2
    /// block. Only valid with `nv12_jfif` (see [`Self::set_nv12_chroma`]).
    nv12_full_chroma: bool,
    /// Size of the NV12 planes when it differs from the canvas (the encoder's output size); `None`
    /// = the canvas (P1-1). The passes scale the canvas into it with [`Self::nv12_filter`].
    nv12_target: Option<(u32, u32)>,
    /// Filter for that scale (see [`Self::set_nv12_scale`]). `Auto`/`Bilinear` keep the old tap.
    nv12_filter: ferrous_core::ScaleFilter,
    /// Also draw a preview-sized RGBA copy of this width and read only that back (see
    /// `set_preview_width`); the UI preview then needs no full-size BGRA and no CPU downscale.
    preview_width: Option<u32>,
    preview_pass: Option<PreviewPass>,
    /// The preview pass's size-independent pipeline (R6): built once, reused for every width.
    preview_pipeline: Option<PreviewPipeline>,
    /// The preview copy of the frame most recently collected.
    last_preview: Option<(u32, u32, Vec<u8>)>,
    /// On the window's own device: the preview is drawn into a texture the window shows directly,
    /// with no read-back (see [`GpuCompositor::window_preview`]).
    on_window: bool,
    /// Device-loss record, fed by wgpu's lost callback and error handler (M2 stage 1).
    health: std::sync::Arc<crate::health::DeviceHealth>,
    /// Counts preview textures made (a new size makes a new one), so the window knows to re-register.
    /// Ids come from [`WINDOW_PREVIEW_GENERATION`], so a rebuilt compositor can never hand the shell
    /// a generation it has already registered (see that static).
    preview_generation: u64,
    /// The last composition drew the preview texture.
    preview_drawn: bool,
    /// The shareable preview rings, one slot per [`CanvasTarget`] (Windows/DX12). Off unless the
    /// engine enables a target; a renderer only allocates the targets it composes (the main one:
    /// program and preview; the vertical one: vertical).
    #[cfg(windows)]
    shared_rings: [Option<TargetRing>; CanvasTarget::SLOTS],
    /// Rings retired by a resize/disable, kept alive while a consumer still holds that generation.
    #[cfg(windows)]
    shared_retired: Vec<SharedCanvasRing>,
    /// Metadata of the most recently submitted shared slot, per target (published to the shell).
    shared_last: [Option<SharedPreview>; CanvasTarget::SLOTS],
    /// B4: the last preview side render's inputs, so an unchanged staging scene is not recomposed
    /// (see [`SideMemo`]). One entry per target; only [`CanvasTarget::Preview`] keeps one.
    #[cfg(windows)]
    side_memo: [Option<SideMemo>; CanvasTarget::SLOTS],
    /// The target the next composition goes to. `None` = the private canvas. The program and
    /// vertical targets are drawn by this compositor's own `record`; the preview target is
    /// composed by [`GpuCompositor::compose_side`], which does not go through `record`.
    shared_live: Option<CanvasTarget>,
    /// NV12 buffers handed out recently, reused once their frames are dropped (a 1440p frame is
    /// 5.5 MB: a fresh one every frame meant hundreds of MB/s of new memory for the OS to zero).
    nv12_pool: Vec<Arc<Vec<u8>>>,
    /// The canvas target's view (made once, not every frame). `None` with [`Self::target`].
    target_view: Option<wgpu::TextureView>,
    /// Pipeline work accumulated since the last [`Self::take_pipeline_counters`] call.
    pipe: PipelineCounters,
    /// The last counters handed out (for the read-only [`Self::pipeline_counters`]).
    pipe_last: PipelineCounters,
    /// Everything since startup, for the opt-in GPU stats log.
    pipe_total: PipelineCounters,
    /// `FERROUS_GPU_STATS` read once at startup: the hot path must not look up environment variables.
    gpu_stats_log: bool,
    /// `FERROUS_NV12_SCALE` read once at startup (Q1's A/B knob): `auto` (the default) keeps the
    /// old output filter selection, `area` forces the area/box mode (`Nv12Filter::resolved`).
    nv12_scale: Nv12Scale,
}

#[cfg(windows)]
impl Drop for GpuCompositor {
    fn drop(&mut self) {
        // The render thread can be restarted (a settings apply). Hand the shared rings to the
        // process-wide keeper so a Qt frame that still holds a generation can finish sampling.
        let mut rings = std::mem::take(&mut self.shared_retired);
        for target in CanvasTarget::ALL
            .into_iter()
            .chain([CanvasTarget::Vertical])
        {
            if let Some(existing) = self.shared_rings[target.index()].take() {
                rings.push(existing.ring);
            }
        }
        if !rings.is_empty() {
            keep_retired_rings(rings);
        }
    }
}

/// Rebuild experiments (`FERROUS_REBUILD_EXPERIMENT`, a comma list; read once). Debug aids for
/// finding what a device rebuild leaves behind; nothing is on by default.
///
/// * `shared-instance`: every compositor of the process is created from one wgpu `Instance` instead
///   of a new one per rebuild (adapters are cheap to keep, the instance loads the DXGI factory, the
///   debug layer and the shader compiler).
pub fn rebuild_experiments() -> &'static str {
    static EXPERIMENTS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    EXPERIMENTS.get_or_init(|| std::env::var("FERROUS_REBUILD_EXPERIMENT").unwrap_or_default())
}

fn rebuild_experiment_instance(desc: wgpu::InstanceDescriptor) -> wgpu::Instance {
    static SHARED: std::sync::Mutex<Vec<(wgpu::Backends, wgpu::Instance)>> =
        std::sync::Mutex::new(Vec::new());
    if !rebuild_experiments()
        .split(',')
        .any(|e| e.trim() == "shared-instance")
    {
        return wgpu::Instance::new(desc);
    }
    let mut shared = SHARED.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((_, instance)) = shared.iter().find(|(b, _)| *b == desc.backends) {
        return instance.clone();
    }
    let backends = desc.backends;
    let instance = wgpu::Instance::new(desc);
    shared.push((backends, instance.clone()));
    instance
}

/// One wgpu instance/device creation at a time in tests.
///
/// Every test builds its own D3D12 device, and in a debug build wgpu turns the D3D12 debug layer on
/// for every `wgpu::Instance` it creates. That layer is process-global and is documented to be
/// enabled *before* any device exists: enabling it on one thread while another thread is inside
/// `D3D12CreateDevice` (or creating a descriptor heap) leaves that device's layer half-registered,
/// and it then rejects valid descriptor handles with
/// `CreateUnorderedAccessView: ... does not refer to a location in a descriptor heap` and raises the
/// layer's fatal `0x87D` break. That break is not a Rust panic: the process dies immediately with
/// exit code `0x87D` (seen only in parallel runs, never with `--test-threads=1`).
///
/// This lock covers instance/device creation only -- a few milliseconds per test -- so composition,
/// read-back and the rest of the suite still run in parallel. It is test-only: the app creates its
/// compositor devices from one thread.
#[cfg(test)]
static DEVICE_CREATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn device_creation_lock() -> std::sync::MutexGuard<'static, ()> {
    DEVICE_CREATION_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl GpuCompositor {
    /// True for CPU rasterisers (llvmpipe, WARP), which are slower than our
    /// own CPU compositor.
    pub fn is_software(&self) -> bool {
        self.software
    }

    pub fn new(width: u32, height: u32) -> anyhow::Result<Self> {
        // Tests create devices on many threads at once; see `DEVICE_CREATION_LOCK`.
        #[cfg(test)]
        let _creating = device_creation_lock();
        // GPU-resident capture and in-process encoding both work through D3D12 (as OBS's own renderer
        // works through Direct3D), so on Windows ask for it first and take whatever else is there if it
        // isn't (the engine then uses CPU frames and FFmpeg's encoders). `WGPU_BACKEND` still overrides.
        let window = WINDOW_DEVICE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some((adapter, device, queue)) = window {
            match Self::from_device(&adapter, device, queue, width, height, true, None) {
                Ok(g) => {
                    log::info!(
                        "GPU compositor shares the window's device: the preview stays on the GPU"
                    );
                    return Ok(g);
                }
                Err(e) => log::warn!(
                    "couldn't composite on the window's device ({e}); using a device of its own"
                ),
            }
        }
        if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
            if let Ok(g) = Self::new_on(width, height, Some(wgpu::Backends::DX12)) {
                return Ok(g);
            }
        }
        Self::new_on(width, height, None)
    }

    fn new_on(width: u32, height: u32, backends: Option<wgpu::Backends>) -> anyhow::Result<Self> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        if let Some(b) = backends {
            desc.backends = b;
        } else if cfg!(windows) && std::env::var_os("WGPU_BACKEND").is_none() {
            // Never OpenGL: finding its adapter makes the driver open a hidden window and GL context,
            // which on some machines crashed the process while the main window was starting.
            desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::DX12;
        }
        let instance = rebuild_experiment_instance(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|e| anyhow::anyhow!("no GPU adapter: {e}"))?;
        let timestamps = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        // The compose-submit pair is written on the encoder (outside a pass), which is its own
        // feature; ask for it when the adapter has it so the perf log can report the whole submit.
        let mut required = wgpu::Features::empty();
        if timestamps {
            required |= wgpu::Features::TIMESTAMP_QUERY;
            if adapter
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
            {
                required |= wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
            }
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ferrous-compositor"),
                required_features: required,
                ..Default::default()
            }))?;
        let serial = NEXT_DEVICE_SERIAL.fetch_add(1, Ordering::Relaxed);
        let mut compositor =
            Self::from_device(&adapter, device, queue, width, height, false, None)?;
        compositor.device_serial = serial;
        Ok(compositor)
    }

    /// Builds the compositor on a device that already exists: its own, or the window's (see
    /// [`share_window_device`]), in which case the preview never leaves the GPU.
    ///
    /// `shared_with` is the compositor whose device this one is borrowing (the vertical canvas on
    /// the program's device). Such a sibling must **not** install a second lost-device callback —
    /// that would silently replace the lender's — and must not re-probe NVENC on a device another
    /// compositor already probed, so it reuses the lender's health record and skips the probe.
    fn from_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        on_window: bool,
        shared_with: Option<&GpuCompositor>,
    ) -> anyhow::Result<Self> {
        #[cfg(windows)]
        prune_retired_rings();
        let software = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let adapter_is_dx12 = adapter.get_info().backend == wgpu::Backend::Dx12;
        let adapter_name = format!(
            "{} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );
        let timestamps = device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let encoder_timestamps = timestamps
            && device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        let timing = Timing::new(&device, queue.get_timestamp_period());

        log::info!("GPU compositor: device ready, building pipeline");
        // A sibling on the same device reuses the lender's record: one lost-device callback per
        // device, shared by both compositors.
        let health = match shared_with {
            Some(lender) => lender.health.clone(),
            None => crate::health::install(&device, on_window),
        };
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipelines: Vec<wgpu::RenderPipeline> = ferrous_core::BlendMode::ALL
            .iter()
            .map(|m| composite_pipeline(&device, &pipeline_layout, &module, *m))
            .collect();
        let invert_pipeline = invert_pipeline(&device, &pipeline_layout, &module);
        log::info!("GPU compositor: pipeline built");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target_view = target.create_view(&Default::default());
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let slots = (0..2)
            .map(|_| Slot {
                // #25: allocated by the first composition that copies the canvas back as BGRA, not
                // by the constructor, so a session with no BGRA consumer holds none of this
                // host-visible memory.
                bgra: None,
                ts: timing
                    .is_some()
                    .then(|| map_buffer(&device, "ts read", PREVIEW_TS_SLOT + 16)),
                yuv_timed: 0,
                planes: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_nv12: false,
                nv12_jfif: false,
                has_bgra: false,
                has_ts: false,
                preview_timed: false,
                preview: None,
                has_preview: false,
                sub: None,
            })
            .collect();
        log::info!("GPU compositor on {adapter_name}");
        #[cfg(windows)]
        if adapter_is_dx12 && shared_with.is_none() {
            probe_nvenc(&device);
        }
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(1);
        let ubo_stride = (std::mem::size_of::<Params>() as u64).div_ceil(align) * align;
        let ubo = params_buffer(&device, ubo_stride, 8);
        let timestamp_period = queue.get_timestamp_period();
        // `FERROUS_GPU_STATS` is read once here, never on the hot path. The same cached flag starts
        // timestamp collection on, so an env-driven stats consumer needs no extra wiring; the
        // engine mirrors its own cached flag into the compositors so a dock can turn it on and off.
        let gpu_stats_log =
            std::env::var_os("FERROUS_GPU_STATS").is_some_and(|v| !v.is_empty() && v != "0");
        Ok(Self {
            device,
            queue,
            pipelines,
            invert_pipeline,
            layout,
            sampler,
            ubo,
            layer_binds: HashMap::new(),
            ubo_slots: 8,
            ubo_stride,
            target: Some(target),
            slots,
            pending: None,
            pending_since: None,
            pending_frame: 0,
            padded_row,
            nv12: None,
            width,
            height,
            cache: HashMap::new(),
            store: shared_with
                .map_or_else(crate::share::PictureStore::new, |g| g.store.for_another()),
            share_sources: std::env::var_os("FERROUS_NO_SOURCE_SHARE").is_none(),
            uploads: 0,
            uploaded_rows: 0,
            side_used: Vec::new(),
            side_held: Vec::new(),
            asides: Default::default(),
            late: VecDeque::new(),
            spare_ts: Vec::new(),
            side_preparing: false,
            sheet_preparing: false,
            sheet_held: Vec::new(),
            sheet_used: Vec::new(),
            shared: HashMap::new(),
            prefix: None,
            prefix_target: None,
            scratch: Scratch::default(),
            prefix_pass: None,
            tile_plan: TilePlan::default(),
            canvas_fresh: false,
            canvas_generation: 0,
            damage_mark: Vec::new(),
            damage_canvas_tiles_gauge: 0,
            solid_pass: None,
            damage_enabled: std::env::var_os("FERROUS_NO_DAMAGE").is_none(),
            damage_debug: std::env::var_os("FERROUS_DAMAGE_DEBUG").is_some(),
            transition_active: false,
            last_layers: Vec::new(),
            last_sprites: Vec::new(),
            prefix_layers_gauge: 0,
            prefix_enabled: std::env::var_os("FERROUS_NO_STATIC_PREFIX").is_none(),
            #[cfg(windows)]
            fences: HashMap::new(),
            held: [Vec::new(), Vec::new()],
            frames: 0,
            shared_ok: cfg!(windows) && adapter_is_dx12,
            spare: Vec::new(),
            yuv: None,
            spare_yuv: Vec::new(),
            fx: None,
            fx_fusion: std::env::var_os("FERROUS_NO_FILTER_FUSION").is_none(),
            transition: None,
            pending_mix: None,
            transition_preparing: false,
            transition_held: Vec::new(),
            adapter_name,
            adapter: adapter.clone(),
            device_serial: 0,
            software,
            timing,
            side_timing: None,
            timestamp_period,
            last_side_gpu_ms: None,
            multiview_sheet_timing: None,
            #[cfg(windows)]
            multiview_sheet: None,
            last_multiview_sheet_gpu_ms: None,
            timestamp_collection: gpu_stats_log,
            last_gpu_ms: None,
            perf_pass_ms: None,
            perf_yuv_ms: None,
            perf_preview_ms: None,
            perf_total_ms: None,
            perf_seg_ms: None,
            encoder_timestamps,
            yuv_timed_now: 0,
            last_wait_ms: 0.0,
            stalls: 0,
            stalls_total: 0,
            #[cfg(windows)]
            encoders: Vec::new(),
            #[cfg(windows)]
            slot_compose: None,
            slot_shared: slot_shared_enabled(),
            encode_pts: None,
            want_bgra: true,
            nv12_jfif: false,
            nv12_full_chroma: false,
            nv12_target: None,
            nv12_filter: ferrous_core::ScaleFilter::Auto,
            preview_width: None,
            preview_pass: None,
            preview_pipeline: None,
            last_preview: None,
            on_window,
            health,
            preview_generation: next_window_preview_generation(),
            preview_drawn: false,
            #[cfg(windows)]
            shared_rings: [None, None, None],
            #[cfg(windows)]
            shared_retired: Vec::new(),
            shared_last: [None, None, None],
            #[cfg(windows)]
            side_memo: [None, None, None],
            shared_live: None,
            nv12_pool: Vec::new(),
            target_view: Some(target_view),
            pipe: PipelineCounters::default(),
            pipe_last: PipelineCounters::default(),
            pipe_total: PipelineCounters::default(),
            gpu_stats_log,
            nv12_scale: Nv12Scale::from_env(),
        })
    }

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
    fn timestamps_on(&self) -> bool {
        self.timestamp_collection && self.timing.is_some()
    }

    /// Write one segment mark on the command encoder, when this submission is being timed.
    ///
    /// The marks are only read when the slot has a timestamp buffer, so a missing buffer makes them
    /// free rather than wrong.
    fn segment_mark(&self, enc: &mut wgpu::CommandEncoder, index: u32) {
        if !(self.encoder_timestamps && self.timestamps_on()) {
            return;
        }
        if let Some(t) = &self.timing {
            enc.write_timestamp(&t.queries, index);
        }
    }

    /// Timestamp writes for a frame's main pass, or `None` when collection is off.
    fn main_pass_timestamps(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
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
    fn host_readback_gauge(&self) -> (u64, u64) {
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

    fn vram_estimate(&mut self) -> (u64, u64, u64, u64, u64, u64) {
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

    /// The device's loss record (M2 stage 1). Read it once per frame with `is_lost()`.
    pub fn device_health(&self) -> &std::sync::Arc<crate::health::DeviceHealth> {
        &self.health
    }

    /// Debug hook (`FERROUS_FORCE_DEVICE_LOSS`): destroys this compositor's device on purpose. wgpu then
    /// fires the lost callback, so the real detection path runs; the loss is marked as forced.
    pub fn force_device_loss(&self) {
        self.health.expect_forced();
        self.device.destroy();
        // wgpu fires the lost callback for `destroy()`, but not necessarily before this returns. The
        // loop must see the loss before it makes another device call, so record it here too (the first
        // record wins, so a callback that already ran is not overwritten).
        self.health.record(
            crate::health::LossKind::DeviceLost,
            "Destroyed: forced by FERROUS_FORCE_DEVICE_LOSS",
        );
    }

    /// Releases the GPU resources of a device that was lost (or destroyed on purpose) before this
    /// compositor is dropped, which is the last thing that can still reach it.
    ///
    /// `Device::destroy()` only marks a wgpu device invalid. Its textures, buffers and the resources
    /// its submissions still hold (the shared-preview ring, the canvases, the read-back and
    /// conversion targets, about 37 MB at 1080p) are destroyed by the next `poll` of that device,
    /// when its queue is empty. A rebuild dropped the old compositor without ever polling it again,
    /// so every rebuild kept one dead device's memory and shared NT handles (M2 stage 2's failing
    /// resource acceptance). This runs that poll once, on the rebuild path only: it waits at most
    /// [`TEARDOWN_POLL_TIMEOUT`] for the dead device's queue and never runs on a frame.
    ///
    /// The shell's own (lent) device is never destroyed or polled here: egui owns it.
    pub fn teardown_after_loss(&self) -> DeviceTeardown {
        #[cfg(windows)]
        {
            if self.on_window {
                return DeviceTeardown {
                    lent: true,
                    ..DeviceTeardown::default()
                };
            }
            let started = std::time::Instant::now();
            // A no-op on a device that is already destroyed or removed; a device that is merely
            // marked lost still needs it so that the poll below is allowed to release everything.
            self.device.destroy();
            let wait = wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(TEARDOWN_POLL_TIMEOUT),
            };
            let poll_result = match self.device.poll(wait) {
                Ok(wgpu::PollStatus::QueueEmpty) => "queue-empty",
                Ok(wgpu::PollStatus::WaitSucceeded) => "wait-succeeded",
                Ok(wgpu::PollStatus::Poll) => "poll",
                Err(wgpu::PollError::Timeout) => "timeout",
                // A removed device can refuse the wait: a plain poll still triages what finished.
                Err(_) => match self.device.poll(wgpu::PollType::Poll) {
                    Ok(_) => "poll-after-error",
                    Err(_) => "error",
                },
            };
            // The first poll releases the device's resources into the queue's destruction list;
            // the second one frees what that list was waiting on.
            let _ = self.device.poll(wgpu::PollType::Poll);
            DeviceTeardown {
                lent: false,
                polled: true,
                poll_result,
                took_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }
        }
        #[cfg(not(windows))]
        {
            DeviceTeardown::default()
        }
    }

    /// True when this compositor draws on the device the shell lent it (`share_window_device`), not on
    /// one of its own. A loss then also kills the shell's device: the engine must stop lending it
    /// before it builds the replacement.
    pub fn uses_window_device(&self) -> bool {
        self.on_window
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Rebuilds every resource whose layout depends on the canvas size and drops the caches derived
    /// from the old picture. The sources themselves stay cached: they are source-sized.
    ///
    /// This is only legal while no in-process encoder is attached: an encoder owns slots and NVENC
    /// surfaces at the size it was created with, and resizing underneath it would corrupt the
    /// stream. Callers see an error and compose at the old size (the engine falls back to base).
    ///
    /// A released canvas ([`Self::set_canvas_usage`]) is allocated again here, even at the same
    /// size: the early return only covers a canvas that is actually there.
    pub fn reconfigure(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        if (width, height) == (self.width, self.height) && self.target.is_some() {
            return Ok(());
        }
        if width < 2 || height < 2 {
            anyhow::bail!("the compose size must be at least 2x2 ({width}x{height})");
        }
        // Attached encoders and rings own surfaces at the *old size*. Allocating the canvas again at
        // the same size (R14) invalidates neither, so only a size change is refused.
        let same_size = (width, height) == (self.width, self.height);
        #[cfg(windows)]
        if !same_size && !self.encoders.is_empty() {
            anyhow::bail!("the compositor has an in-process encoder attached");
        }
        #[cfg(windows)]
        if !same_size && self.shared_rings.iter().any(Option::is_some) {
            anyhow::bail!("a shared preview ring is attached");
        }
        #[cfg(not(windows))]
        let _ = same_size;
        // R14 + the R7 follow-up: a released canvas is not allocated just to record a new size.
        // Everything sized for a canvas was already dropped by `release_canvas`, so only the two
        // numbers move; the next `set_canvas_usage(true, ..)` allocates the canvas from them. That
        // matters when a base-size change lands in a session where this canvas is unused (a
        // vertical-only run): the resize must not cost one canvas allocation for one frame. A
        // same-size call is a *reallocation* (`set_canvas_usage` bringing a released canvas back),
        // which must allocate, so only a genuine size change takes this branch.
        if self.target.is_none() && !same_size {
            self.width = width;
            self.height = height;
            // The next picture is a new picture at a new size: no ring slot may claim a copy of it
            // (R2b), even though no ring can exist while the canvas is released.
            self.canvas_changed();
            log::info!("GPU compositor resized to {width}x{height} (canvas released)");
            return Ok(());
        }
        // Finish what is in flight before the read-back slots and the canvas disappear.
        self.discard_pending();
        for slot in 0..self.slots.len() {
            self.drain(slot);
        }
        self.late.clear();
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("canvas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target_view = target.create_view(&Default::default());
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let slots = (0..2)
            .map(|_| Slot {
                // #25: a rebuilt canvas starts with no read-back buffer; the first BGRA frame
                // allocates one again (see `record`).
                bgra: None,
                ts: self
                    .timing
                    .is_some()
                    .then(|| map_buffer(&self.device, "ts read", PREVIEW_TS_SLOT + 16)),
                yuv_timed: 0,
                planes: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_nv12: false,
                nv12_jfif: false,
                has_bgra: false,
                has_ts: false,
                preview_timed: false,
                preview: None,
                has_preview: false,
                sub: None,
            })
            .collect();
        self.target = Some(target);
        self.target_view = Some(target_view);
        self.padded_row = padded_row;
        self.slots = slots;
        self.pending = None;
        self.pending_since = None;
        self.width = width;
        self.height = height;
        // Everything derived from the old canvas/read-backs is stale. Sources in `cache` and open
        // shared textures stay: they are keyed by source identity and size, not canvas size.
        self.nv12 = None;
        self.nv12_pool.clear();
        self.preview_pass = None;
        self.last_preview = None;
        self.preview_drawn = false;
        self.preview_generation = next_window_preview_generation();
        self.prefix = None;
        // The canvas size changed, so the prefix texture is the wrong size: the next build
        // reallocates it once (R5).
        self.prefix_target = None;
        self.prefix_pass = None;
        self.tile_plan = TilePlan::default();
        self.canvas_fresh = false;
        self.damage_mark.clear();
        self.damage_canvas_tiles_gauge = 0;
        self.last_layers.clear();
        self.prefix_layers_gauge = 0;
        self.layer_binds.clear();
        self.spare.clear();
        self.spare_yuv.clear();
        self.side_used.clear();
        self.side_held.clear();
        self.asides = Default::default();
        self.shared_last = [None, None, None];
        #[cfg(windows)]
        {
            self.side_memo = [None, None, None];
        }
        self.shared_live = None;
        self.perf_pass_ms = None;
        self.perf_yuv_ms = None;
        self.perf_preview_ms = None;
        self.perf_total_ms = None;
        self.perf_seg_ms = None;
        self.yuv_timed_now = 0;
        // R2b: the canvas is a new texture (and the picture is gone), so no slot's copy may be
        // skipped until it has been copied again.
        self.canvas_changed();
        log::info!("GPU compositor reconfigured to {width}x{height}");
        Ok(())
    }

    pub fn cached_textures(&self) -> usize {
        self.cache.len()
    }

    /// The private canvas, or `None` while it is released ([`Self::set_canvas_usage`]).
    fn canvas(&self) -> &wgpu::Texture {
        self.target
            .as_ref()
            .expect("the canvas is released: nothing may compose into it")
    }

    fn canvas_view(&self) -> &wgpu::TextureView {
        self.target_view
            .as_ref()
            .expect("the canvas is released: nothing may compose into it")
    }

    /// Whether the canvas texture is allocated right now.
    pub fn canvas_in_use(&self) -> bool {
        self.target.is_some()
    }

    /// Bytes the canvas texture holds while allocated (BGRA8). Zero once released.
    pub fn canvas_texture_bytes(&self) -> u64 {
        match &self.target {
            Some(texture) => {
                let size = texture.size();
                canvas_texture_size(size.width, size.height)
            }
            None => 0,
        }
    }

    /// Tells the compositor which of the two canvases the engine is using.
    ///
    /// A renderer's own canvas follows the flag that describes **it**: the main compositor is called
    /// with `main`, the vertical renderer with `vertical`; `in_use` is their union, so a caller that
    /// passes the global pair to both is also correct. When the canvas is not in use it is released
    /// rather than kept: its texture, two read-back slots, NV12 targets, prefix and transition
    /// scratch all go, so a vertical-only session pays for no horizontal canvas (and an idle
    /// landscape one pays for neither vertical canvas).
    ///
    /// Returns whether the canvas changed state (allocated or released), so the caller can drop a
    /// cached "last picture" that belonged to the old texture.
    pub fn set_canvas_usage(&mut self, main: bool, vertical: bool) -> bool {
        let in_use = main || vertical;
        match (in_use, self.target.is_some()) {
            (true, false) => {
                if let Err(e) = self.reconfigure(self.width, self.height) {
                    // A ring/encoder still attached keeps the canvas released; the next frame tries
                    // again (their release happens in the same frame that withdrew the demand).
                    log::warn!(
                        "could not allocate the canvas of {}x{}: {e:#}",
                        self.width,
                        self.height
                    );
                    return false;
                }
                true
            }
            (false, true) => {
                self.release_canvas();
                true
            }
            _ => false,
        }
    }

    /// Drops everything sized for the canvas. The size and the device stay: a later
    /// [`Self::set_canvas_usage`] rebuilds the same canvas from them.
    fn release_canvas(&mut self) {
        let bytes = self.canvas_texture_bytes();
        self.discard_pending();
        for slot in 0..self.slots.len() {
            self.drain(slot);
        }
        self.late.clear();
        self.target = None;
        self.target_view = None;
        self.slots.clear();
        self.padded_row = 0;
        self.nv12 = None;
        self.nv12_pool.clear();
        self.preview_pass = None;
        self.last_preview = None;
        self.preview_drawn = false;
        self.preview_generation = next_window_preview_generation();
        self.prefix = None;
        self.prefix_target = None;
        self.tile_plan = TilePlan::default();
        self.canvas_fresh = false;
        self.damage_mark.clear();
        self.damage_canvas_tiles_gauge = 0;
        self.last_layers.clear();
        self.last_sprites.clear();
        self.prefix_layers_gauge = 0;
        self.layer_binds.clear();
        self.scratch = Scratch::default();
        self.spare.clear();
        self.spare_yuv.clear();
        self.yuv = None;
        self.transition = None;
        self.pending_mix = None;
        self.transition_held.clear();
        self.side_used.clear();
        self.side_held.clear();
        self.asides = Default::default();
        self.held = [Vec::new(), Vec::new()];
        self.shared_last = [None, None, None];
        #[cfg(windows)]
        {
            self.side_memo = [None, None, None];
        }
        self.shared_live = None;
        self.canvas_changed();
        log::info!(
            "GPU compositor canvas released: {}x{} not in use ({:.1} MB of canvas texture; read-back \
             slots and canvas-sized scratch freed with it)",
            self.width,
            self.height,
            bytes as f64 / (1_000_000.0),
        );
    }

    /// The device this compositor runs on, for a renderer that replaces it (R7).
    ///
    /// `None` when the device is the window's (the shell owns it and hands it out itself through
    /// [`share_window_device`]) or when it was lost (a dead device must never be reused).
    pub fn device_handoff(&self) -> Option<DeviceHandoff> {
        if self.on_window || self.health.is_lost() {
            return None;
        }
        Some(DeviceHandoff {
            adapter: self.adapter.clone(),
            device: self.device.clone(),
            queue: self.queue.clone(),
            serial: self.device_serial,
        })
    }

    /// Builds a compositor on a handed-over device instead of creating one.
    ///
    /// Everything sized for the old canvas (target, read-back slots, rings, caches) is created
    /// fresh: only the device, its adapter and its queue survive. That is the expensive part of a
    /// settings re-init (device creation and driver negotiation), not the resources.
    pub fn from_handoff(handoff: DeviceHandoff, width: u32, height: u32) -> anyhow::Result<Self> {
        let mut compositor = Self::from_device(
            &handoff.adapter,
            handoff.device,
            handoff.queue,
            width,
            height,
            false,
            None,
        )?;
        compositor.device_serial = handoff.serial;
        Ok(compositor)
    }

    /// A second compositor on **this** compositor's device: the vertical canvas's renderer.
    ///
    /// It shares the `wgpu::Device`, its `Queue`, the adapter and the lost-device record, and owns
    /// everything sized for its own canvas (its pipelines, canvas, read-back slots, its own rings).
    /// What it does *not* do is create a device: a device (and the driver work behind it) is what a
    /// Landscape↔Both↔Vertical toggle used to pay for, taking seconds of GPU time. The serial is the
    /// lender's, so `device_serial` equality is the "same device" proof.
    pub fn new_sharing(&self, width: u32, height: u32) -> anyhow::Result<Self> {
        if self.health.is_lost() {
            anyhow::bail!("the compositor's device was lost");
        }
        let mut shared = Self::from_device(
            &self.adapter,
            self.device.clone(),
            self.queue.clone(),
            width,
            height,
            self.on_window,
            Some(self),
        )?;
        shared.device_serial = self.device_serial;
        Ok(shared)
    }

    /// Process-unique id of this compositor's device (0 when it is not the compositor's own, e.g.
    /// the window's). Equal ids mean the same device, across a re-init.
    pub fn device_serial(&self) -> u64 {
        self.device_serial
    }

    /// Whether shared GPU frames may still be offered to this compositor.
    pub fn shared_ok(&self) -> bool {
        self.shared_ok
    }

    /// The adapter this compositor draws on, as one number (a LUID); `None` off DX12.
    #[cfg(windows)]
    pub fn adapter_luid(&self) -> Option<i64> {
        // SAFETY: a read of the device's adapter id.
        unsafe {
            let hal = self.device.as_hal::<wgpu::hal::api::Dx12>()?;
            let luid = hal.raw_device().GetAdapterLuid();
            Some(i64::from(luid.HighPart) << 32 | i64::from(luid.LowPart))
        }
    }

    #[cfg(not(windows))]
    pub fn adapter_luid(&self) -> Option<i64> {
        None
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Whether `frame`, a shared GPU texture, can be drawn here. Opens it on first sight; a failure
    /// (a different GPU, a backend other than DX12) turns shared frames off for good.
    pub fn accepts_shared(&mut self, frame: &VideoFrame) -> bool {
        let Some(shared) = frame.gpu.as_ref() else {
            return true;
        };
        if !self.shared_ok {
            return false;
        }
        if self.shared.contains_key(&shared.id) {
            return true;
        }
        match self.open_shared(shared, (frame.width, frame.height)) {
            Some(t) => {
                self.shared.insert(shared.id, t);
                true
            }
            None => {
                log::warn!("GPU-resident capture unavailable on this adapter; using CPU frames");
                self.shared_ok = false;
                false
            }
        }
    }

    #[cfg(windows)]
    fn open_shared(
        &self,
        shared: &ferrous_core::SharedFrame,
        dims: (u32, u32),
    ) -> Option<SharedTex> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
        // SAFETY: the handle came from `CreateSharedHandle` on a texture of this size and format, and
        // stays valid while the frame's guard lives; the imported resource is a new reference to it.
        unsafe {
            let hal = self.device.as_hal::<wgpu::hal::api::Dx12>()?;
            let raw = hal.raw_device();
            let luid = raw.GetAdapterLuid();
            if (i64::from(luid.HighPart) << 32 | i64::from(luid.LowPart)) != shared.luid {
                return None;
            }
            let mut resource: Option<ID3D12Resource> = None;
            raw.OpenSharedHandle(HANDLE(shared.handle as *mut _), &mut resource)
                .ok()?;
            let resource = resource?;
            let size = wgpu::Extent3d {
                width: dims.0,
                height: dims.1,
                depth_or_array_layers: 1,
            };
            let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                resource,
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureDimension::D2,
                size,
                1,
                1,
                None,
            );
            drop(hal);
            let desc = wgpu::TextureDescriptor {
                label: Some("shared source"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            };
            let texture = self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_tex,
                &desc,
                wgpu::TextureUses::RESOURCE,
                // The producer already wrote the texture's contents; without this, wgpu's lazy
                // clear fails against `clear_mode: None`.
                true,
            );
            let view = texture.create_view(&Default::default());
            Some(SharedTex {
                _texture: texture,
                view,
                last_used: self.frames,
            })
        }
    }

    /// Makes the next submission wait on the GPU until the capture's copy into the texture is done
    /// (the capture signals the fence after it), so neither side waits on the CPU.
    #[cfg(windows)]
    fn wait_for_capture(&mut self, f: ferrous_core::SharedFence) {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
        let frames = self.frames;
        if !self.fences.contains_key(&f.id) {
            // SAFETY: the handle came from `CreateSharedHandle` on a fence and stays open while the
            // frame's guard lives (the frame is held by the caller).
            let opened = unsafe {
                self.device
                    .as_hal::<wgpu::hal::api::Dx12>()
                    .and_then(|hal| {
                        let mut fence: Option<ID3D12Fence> = None;
                        hal.raw_device()
                            .OpenSharedHandle(HANDLE(f.handle as *mut _), &mut fence)
                            .ok()?;
                        fence
                    })
            };
            match opened {
                Some(fence) => {
                    self.fences.insert(f.id, (fence, frames));
                }
                None => {
                    // Without the wait a frame could be drawn before its copy lands: CPU frames from now on.
                    log::warn!("GPU capture: couldn't open the capture's fence; using CPU frames");
                    self.shared_ok = false;
                    return;
                }
            }
        }
        let Some((fence, used)) = self.fences.get_mut(&f.id) else {
            return;
        };
        *used = frames;
        // SAFETY: staging a wait on wgpu's own D3D12 queue for its next submit, which is the one that
        // draws this frame.
        unsafe {
            if let Some(q) = self.queue.as_hal::<wgpu::hal::api::Dx12>() {
                q.add_wait_fence(fence.clone(), f.value);
            }
        }
    }

    #[cfg(not(windows))]
    fn open_shared(
        &self,
        _shared: &ferrous_core::SharedFrame,
        _dims: (u32, u32),
    ) -> Option<SharedTex> {
        None
    }

    fn view_for(&self, key: usize) -> wgpu::TextureView {
        if key >= SHARED_KEY {
            self.shared[&((key - SHARED_KEY) as u64)].view.clone()
        } else {
            self.cache[&key].view.clone()
        }
    }

    fn texture_for(&mut self, frame: &VideoFrame, slot: Option<usize>) -> usize {
        if let Some(shared) = frame.gpu.as_ref() {
            if !self.accepts_shared(frame) && !self.shared.contains_key(&shared.id) {
                // Can't happen when the engine asked first; draw nothing rather than fail.
                let size = wgpu::Extent3d {
                    width: frame.width,
                    height: frame.height,
                    depth_or_array_layers: 1,
                };
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("missing shared source"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let view = texture.create_view(&Default::default());
                if self.shared.is_empty() {
                    log::info!(
                        "GPU capture active: drawing captured frames straight from the GPU ({}x{})",
                        frame.width,
                        frame.height
                    );
                }
                self.shared.insert(
                    shared.id,
                    SharedTex {
                        _texture: texture,
                        view,
                        last_used: self.frames,
                    },
                );
            }
            if let Some(t) = self.shared.get_mut(&shared.id) {
                t.last_used = self.frames;
            }
            #[cfg(windows)]
            if let Some(f) = shared.fence {
                self.wait_for_capture(f);
            }
            if self.sheet_preparing {
                self.sheet_held.push(shared.clone());
            } else if self.side_preparing {
                self.side_held.push(shared.clone());
            } else if self.transition_preparing {
                self.transition_held.push(shared.clone());
            } else {
                self.held[0].push(shared.clone());
            }
            return SHARED_KEY + shared.id as usize;
        }
        if let Some(nv12) = frame.src_nv12.as_ref() {
            return self.texture_for_nv12(frame, nv12, None);
        }
        let dims = (frame.width, frame.height);
        let arc_key = Arc::as_ptr(&frame.data) as usize;
        if self.cache.get(&arc_key).is_some_and(|c| c.size == dims) {
            return arc_key;
        }
        // A program layer keeps one texture (and view) per plan position: a source that hands over
        // a new Arc every frame is written into the same slot, so its bind group is built once and
        // reused. Only the full-frame BGRA path reaches here; shared GPU frames and NV12 returned
        // above. The slot is the *texture object*, which is what the bind group holds, so the key
        // survives across frames; a size change replaces the texture (and view), a removed layer
        // evicts it with the rest of the cache, and a device rebuild drops the whole compositor.
        let key = match slot {
            Some(index) => SLOT_KEY + index,
            None => arc_key,
        };
        if slot.is_some() {
            if let Some(c) = self.cache.get_mut(&key) {
                if c.size == dims {
                    // The slot still holds this very picture (an image, or a camera slower than the
                    // canvas): nothing to send.
                    if self.share_sources
                        && std::ptr::eq(c.content.as_ptr(), Arc::as_ptr(&frame.data))
                    {
                        return key;
                    }
                    // The slot holds one of the pictures just before this: only what changed since.
                    let rows = frame
                        .changes
                        .as_ref()
                        .and_then(|ch| ch.since(c.content.as_ptr()))
                        .filter(|r| r.start < r.end && r.end <= dims.1)
                        .unwrap_or(0..dims.1);
                    c.content = Arc::downgrade(&frame.data);
                    let tex = c.texture.clone();
                    let whole = [0, 0, dims.0, dims.1];
                    self.store.wrote(&frame.data, whole, &tex, &c.view);
                    self.uploads += 1;
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &tex,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: 0,
                                y: rows.start,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &frame.data[rows.start as usize * dims.0 as usize * 4
                            ..rows.end as usize * dims.0 as usize * 4],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(frame.width * 4),
                            rows_per_image: Some(rows.end - rows.start),
                        },
                        wgpu::Extent3d {
                            width: frame.width,
                            height: rows.end - rows.start,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.uploaded_rows += u64::from(rows.end - rows.start);
                    return key;
                }
            }
        }
        // A slot whose source changed size: its old texture goes now, everywhere it is listed.
        if let Some(old) = self.cache.remove(&key) {
            self.store.forget(&old.texture);
        }
        let size = wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        };
        let (tex, view) = match self.spare.iter().position(|(s, ..)| *s == dims) {
            Some(i) => {
                let (_, t, v) = self.spare.swap_remove(i);
                (t, v)
            }
            None => {
                let t = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("source"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let v = t.create_view(&Default::default());
                (t, v)
            }
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &frame.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(frame.width * 4),
                rows_per_image: Some(frame.height),
            },
            size,
        );
        self.uploads += 1;
        self.store
            .wrote(&frame.data, [0, 0, dims.0, dims.1], &tex, &view);
        self.cache.insert(
            key,
            CachedTexture {
                content: if slot.is_some() {
                    Arc::downgrade(&frame.data)
                } else {
                    std::sync::Weak::new()
                },
                // A slot key is the texture, not the frame: keeping this frame's buffer alive would
                // stop the engine's pool from reusing it, so the guard is empty for a slot.
                _frame: if slot.is_some() {
                    Arc::new(Vec::new())
                } else {
                    frame.data.clone()
                },
                texture: tex,
                view,
                size: dims,
                origin: (0, 0),
                yuv: None,
            },
        );
        key
    }

    /// A picture that arrived as NV12: uploads its two planes (a third of the bytes of BGRA) and draws
    /// them into a BGRA texture on the GPU, which the layer then samples like any other source.
    ///
    /// With `region` (x, y, width, height, all even, inside the picture) only that part is uploaded and
    /// converted: what a layer shows of a large picture, which for a crop or a picture hanging off the
    /// canvas is a fraction of it.
    fn texture_for_nv12(
        &mut self,
        frame: &VideoFrame,
        nv12: &Arc<Vec<u8>>,
        region: Option<[u32; 4]>,
    ) -> usize {
        let key = Arc::as_ptr(nv12) as usize;
        let full = (frame.width & !1, frame.height & !1);
        let [rx, ry, rw, rh] = region.unwrap_or([0, 0, full.0, full.1]);
        let (origin, dims) = ((rx, ry), (rw, rh));
        if self
            .cache
            .get(&key)
            .is_some_and(|c| c.size == dims && c.origin == origin)
        {
            return key;
        }
        let (w, h) = dims;
        let set = match self.spare_yuv.iter().position(|s| s.size == dims) {
            Some(i) => self.spare_yuv.swap_remove(i),
            None => {
                let make = |label: &str, format, (tw, th): (u32, u32), usage| {
                    let t = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: tw,
                            height: th,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    });
                    let v = t.create_view(&Default::default());
                    (t, v)
                };
                let planes = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
                let (y, y_view) = make("nv12 luma", wgpu::TextureFormat::R8Uint, (w, h), planes);
                let (uv, uv_view) = make(
                    "nv12 chroma",
                    wgpu::TextureFormat::Rg8Uint,
                    (w / 2, h / 2),
                    planes,
                );
                let (out, out_view) = make(
                    "nv12 source",
                    wgpu::TextureFormat::Bgra8Unorm,
                    (w, h),
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                );
                YuvSet {
                    size: dims,
                    y,
                    uv,
                    out,
                    y_view,
                    uv_view,
                    out_view,
                }
            }
        };
        // The planes are read straight out of the picture's rows (its stride is the full width).
        let (fw, fh) = (full.0 as usize, full.1 as usize);
        let luma = fw * fh;
        let upload =
            |texture: &wgpu::Texture, offset: usize, (tw, th): (u32, u32), per_texel: u32| {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &nv12[..],
                    wgpu::TexelCopyBufferLayout {
                        offset: offset as u64,
                        bytes_per_row: Some(fw as u32),
                        rows_per_image: Some(th),
                    },
                    wgpu::Extent3d {
                        width: tw,
                        height: th,
                        depth_or_array_layers: 1,
                    },
                );
                let _ = per_texel;
            };
        upload(&set.y, ry as usize * fw + rx as usize, (w, h), 1);
        // Chroma: one Cb/Cr pair per 2x2 block, so the region's top-left is halved (it is even).
        upload(
            &set.uv,
            luma + (ry as usize / 2) * fw + rx as usize,
            (w / 2, h / 2),
            2,
        );
        debug_assert!(luma + luma / 2 <= nv12.len() && fh * fw == luma);
        if self.yuv.is_none() {
            self.yuv = Some(YuvPass::new(&self.device));
        }
        let pass = self.yuv.as_ref().expect("made above");
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nv12 source"),
            layout: &pass.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&set.y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&set.uv_view),
                },
            ],
        });
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nv12 source"),
            });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nv12 source"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &set.out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: match &self.timing {
                    Some(t) if self.timestamps_on() && self.yuv_timed_now < YUV_TIMED => {
                        Some(wgpu::RenderPassTimestampWrites {
                            query_set: &t.queries,
                            beginning_of_pass_write_index: Some(2 + 2 * self.yuv_timed_now),
                            end_of_pass_write_index: Some(3 + 2 * self.yuv_timed_now),
                        })
                    }
                    _ => None,
                },
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&pass.pipe);
            rp.set_bind_group(0, &bind, &[]);
            rp.draw(0..4, 0..1);
        }
        if self.timestamps_on() && self.yuv_timed_now < YUV_TIMED {
            self.yuv_timed_now += 1;
        }
        self.pipe.source_nv12_passes += 1;
        self.uploads += 1;
        self.queue.submit([enc.finish()]);
        self.store
            .wrote(nv12, [rx, ry, rw, rh], &set.out, &set.out_view);
        self.cache.insert(
            key,
            CachedTexture {
                content: std::sync::Weak::new(),
                _frame: nv12.clone(),
                texture: set.out.clone(),
                view: set.out_view.clone(),
                size: dims,
                origin,
                yuv: Some(set),
            },
        );
        key
    }

    pub fn compose(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        self.compose_into(layers, Vec::new(), false)
    }

    /// The empty picture returned when the canvas has been released. The engine never composes in
    /// that state; this keeps a caller that does from panicking on a missing texture or reading a
    /// stale one.
    fn no_canvas_frame(&self) -> VideoFrame {
        VideoFrame {
            width: self.width,
            height: self.height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
            changes: None,
        }
    }

    /// Composes `layers` and waits for the result (one GPU round trip).
    /// Reads back into `buf`'s allocation (its contents are replaced); with
    /// `nv12`, the frame also carries the GPU-converted NV12 picture.
    pub fn compose_into(&mut self, layers: &[Layer<'_>], buf: Vec<u8>, nv12: bool) -> VideoFrame {
        self.compose_into_sprites(layers, &[], buf, nv12)
    }

    /// [`Self::compose_into`] with cursor sprites over their layers.
    pub fn compose_into_sprites(
        &mut self,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
        buf: Vec<u8>,
        nv12: bool,
    ) -> VideoFrame {
        if self.target.is_none() {
            return self.no_canvas_frame();
        }
        // R13: a synchronous composition in the frame after the program's must not throw the
        // program's in-flight frame away. The canvas is free to be overwritten — its read-back copy
        // was enqueued in the same submit as its compose, so one queue running submissions in order
        // has already captured those pixels before this composition's first write — but the
        // read-back *slot* is not, so draw and collect into the slot the pipeline is not holding
        // (`compose_pipelined` alternates between the two).
        //
        // The frame in flight survives exactly one composition: a second synchronous one in a row
        // means the pipeline was left for a while (a transition's two pictures, a pane that stopped
        // pipelining), and handing a picture from before that back afterwards would be wrong, so it
        // is drained as before.
        let slot = match self.pending {
            Some(pending) if self.frames == self.pending_frame => (pending + 1) % self.slots.len(),
            Some(_) => {
                self.discard_pending();
                0
            }
            None => 0,
        };
        let (groups, draw_prefix) = self.prepare_with_sprites(layers, sprites);
        self.record(&groups, slot, nv12, draw_prefix);
        self.scratch.groups = groups;
        self.pace_unread(slot);
        self.collect(slot, buf)
    }

    /// Test-only: compose `layers` with the static prefix disabled, then put the compositor back
    /// exactly as it was (cache, history and counters). This gives the parity tests a full-compose
    /// reference without opening a second GPU device.
    #[cfg(test)]
    fn compose_full_reference(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        let enabled = self.prefix_enabled;
        let damage = self.damage_enabled;
        let cache = self.prefix.take();
        let last = std::mem::take(&mut self.last_layers);
        let gauge = self.prefix_layers_gauge;
        let tile_gauge = self.damage_canvas_tiles_gauge;
        let tile = std::mem::take(&mut self.tile_plan);
        let fresh = self.canvas_fresh;
        let pipe = self.pipe;
        self.prefix_enabled = false;
        self.damage_enabled = false;
        let out = self.compose_into(layers, Vec::new(), false);
        self.prefix_enabled = enabled;
        self.damage_enabled = damage;
        self.prefix = cache;
        self.last_layers = last;
        self.prefix_layers_gauge = gauge;
        self.damage_canvas_tiles_gauge = tile_gauge;
        self.tile_plan = tile;
        self.canvas_fresh = fresh;
        self.pipe = pipe;
        out
    }

    /// Pipelined: submits this frame and returns the one submitted last
    /// time, which the GPU has had a whole frame to finish, so the CPU
    /// doesn't wait on it (OBS does the same with its staging surfaces).
    /// The price is one frame of latency. The flag says the returned frame
    /// is of `layers` itself, which is the case only on the first call.
    pub fn compose_pipelined(
        &mut self,
        layers: &[Layer<'_>],
        buf: Vec<u8>,
        nv12: bool,
    ) -> (VideoFrame, bool) {
        self.compose_pipelined_sprites(layers, &[], buf, nv12)
    }

    /// [`Self::compose_pipelined`] with cursor sprites over their layers.
    pub fn compose_pipelined_sprites(
        &mut self,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
        buf: Vec<u8>,
        nv12: bool,
    ) -> (VideoFrame, bool) {
        if self.target.is_none() {
            return (self.no_canvas_frame(), false);
        }
        let (groups, draw_prefix) = self.prepare_with_sprites(layers, sprites);
        if let Some(prev) = self.pending.take() {
            let stale = self
                .pending_since
                .is_none_or(|at| at.elapsed() > PENDING_STALE_AFTER);
            if !stale {
                let cur = 1 - prev;
                self.record(&groups, cur, nv12, draw_prefix);
                if self.slots[prev].reads_no_pixels() {
                    self.set_aside(prev);
                }
                let frame = self.collect(prev, buf);
                self.pending = Some(cur);
                self.pending_since = Some(std::time::Instant::now());
                self.pending_frame = self.frames;
                self.scratch.groups = groups;
                return (frame, false);
            }
            // The render loop sat idle past `PENDING_STALE_AFTER`: the pending picture (and its
            // timestamp query) has expired. Finish and forget it instead of handing it back, so
            // the first frame after the pause is this one, composed fresh and returned as current.
            // `drain` is the same call `discard_pending` makes; the work finished during the pause,
            // so this does not wait on the GPU (unlike a `collect` of a frame still in flight).
            self.pending_since = None;
            self.drain(prev);
        }
        // Prime the pipeline: this frame now, plus one in flight.
        self.record(&groups, 0, nv12, draw_prefix);
        self.record(&groups, 1, nv12, draw_prefix);
        let frame = self.collect(0, buf);
        self.pending = Some(1);
        self.pending_since = Some(std::time::Instant::now());
        self.pending_frame = self.frames;
        self.scratch.groups = groups;
        (frame, true)
    }

    /// Drops a frame still in flight (the caller stopped pipelining).
    pub fn discard_pending(&mut self) {
        self.pending_since = None;
        if let Some(p) = self.pending.take() {
            self.drain(p);
        }
    }

    /// Uploads sources and builds one bind group per drawn layer.
    ///
    /// Also decides the B4 static-prefix plan: on a hit the bottom, unchanged layers are skipped
    /// entirely (no upload, no filter pass, no quad) and the cached prefix is drawn as one quad;
    /// on a miss those layers are re-precomposed into the cache. The returned flag says whether
    /// [`Self::record`] must draw the cached prefix. `None`/any doubt means full compose.
    /// [`Self::prepare_with_sprites`] plus cursor sprites. A sprite is an extra quad drawn right
    /// after its layer (or, for a cached prefix layer, right above the prefix, before the dynamic
    /// layers). Sprites never enter the static prefix: the prefix stays valid while the layers
    /// under it are unchanged, so a moving pointer costs one small quad and one damaged tile, not a
    /// compose of the whole source.
    fn prepare_with_sprites(
        &mut self,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
    ) -> (Vec<DrawnLayer>, bool) {
        let canvas = self.size();
        let (groups, draw_prefix, inputs) =
            self.prepare_mode(layers, sprites, false, false, canvas);
        self.scratch.inputs = inputs;
        (groups, draw_prefix)
    }

    /// [`Self::prepare`] for the preview target's side render.
    ///
    /// Uploads and filters `layers` exactly as the program path does, but leaves everything the
    /// program decides from *its* layers alone: the static-prefix cache and its counters, the B3
    /// damage plan, the last-layer history, and the cache eviction that would drop the program's
    /// source textures. The only counters that move are the ones for work actually done
    /// (`compose_passes`, `layer_draws`, `filter_passes`).
    fn prepare_side(&mut self, layers: &[Layer<'_>]) -> (Vec<DrawnLayer>, bool) {
        let canvas = self.size();
        // The side render holds only its own frames; the program's stay pinned until their next
        // program frame, as before.
        self.side_held.clear();
        self.side_preparing = true;
        let (groups, draw_prefix, inputs) = self.prepare_mode(layers, &[], true, false, canvas);
        self.side_preparing = false;
        self.scratch.inputs = inputs;
        (groups, draw_prefix)
    }

    /// [`Self::prepare_side`] for the multiview sheet: the layers are authored in the sheet's own
    /// pixels, so the layer table is built against `canvas` (the sheet) instead of this
    /// compositor's canvas. Returns the input layer index of every group it produced, so a caller
    /// that draws several regions of one sheet can map groups back to their cells.
    fn prepare_sheet(
        &mut self,
        layers: &[Layer<'_>],
        canvas: (u32, u32),
    ) -> (Vec<DrawnLayer>, Vec<usize>) {
        self.sheet_held.clear();
        self.sheet_preparing = true;
        let (groups, _draw_prefix, index_of) = self.prepare_mode(layers, &[], true, false, canvas);
        self.sheet_preparing = false;
        (groups, index_of)
    }

    /// [`Self::prepare`] for one of a transition's two scene pictures.
    ///
    /// Like a side render it leaves the program's prefix/tiles/history alone, but it keeps the
    /// source-texture cache for both scenes: evicting the outgoing scene while preparing the
    /// incoming one would re-upload both every frame of the transition.
    fn prepare_transition(&mut self, layers: &[Layer<'_>]) -> Vec<DrawnLayer> {
        self.transition_preparing = true;
        let canvas = self.size();
        let (groups, _, inputs) = self.prepare_mode(layers, &[], true, true, canvas);
        self.transition_preparing = false;
        self.scratch.inputs = inputs;
        groups
    }

    fn prepare_mode(
        &mut self,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
        side: bool,
        transition: bool,
        canvas: (u32, u32),
    ) -> (Vec<DrawnLayer>, bool, Vec<usize>) {
        if !side {
            self.frames += 1;
            self.yuv_timed_now = 0;
            // Hand the previous composition's shared frames back to the capture once the next
            // program frame starts. A side render must not release them early: the program's submit
            // may still be reading them.
            self.held.swap(0, 1);
            self.held[0].clear();
        }
        let frames = self.frames;
        self.shared.retain(|_, t| frames - t.last_used < 240);
        #[cfg(windows)]
        self.fences.retain(|_, (_, used)| frames - *used < 240);

        // Static prefix (B4). Decide before touching textures, so a hit costs nothing for the
        // cached layers. Any doubt drops the cache before anything is drawn. A side render is
        // always a full draw and never reads or rebuilds the program's cache.
        let plan = if side {
            PrefixPlan::None
        } else {
            self.prefix_plan(layers)
        };
        let (prefix_len, build) = match plan {
            PrefixPlan::Hit(n) => (n, false),
            PrefixPlan::Build(n) => (n, true),
            PrefixPlan::None => (0, false),
        };
        if !side {
            if !matches!(plan, PrefixPlan::Hit(_)) {
                self.prefix = None;
            }
            match plan {
                PrefixPlan::Hit(_) => self.pipe.prefix_hits += 1,
                PrefixPlan::Build(_) | PrefixPlan::None => self.pipe.prefix_misses += 1,
            }
            self.prefix_layers_gauge = if matches!(plan, PrefixPlan::None) {
                0
            } else {
                prefix_len as u64
            };
        }
        // B3: decide the tile plan from the *previous* frame's layers before replacing them. This
        // also counts the frame as a full fallback when tiling isn't safe. A side render neither
        // reads nor consumes the program's plan.
        let mut tile = if side {
            TilePlan::default()
        } else {
            self.damage_plan(layers, sprites, plan)
        };
        // D1-B: a frame that will be composed into a rotating encoder slot cannot reuse tiles (the
        // slot does not hold last frame's picture), so it is a full compose. Decided here, where the
        // damage counters are, even if the slot turns out to be busy and the copy path is used.
        #[cfg(windows)]
        if !side
            && self.slot_shared
            // Mirror begin_slot_compose: a frame with a live shared ring takes the copy path, so it
            // must keep B3 tiling or the copy lands on an untracked canvas.
            && self.shared_live.is_none()
            && self.encode_pts.is_some()
            && !self.want_bgra
            && self.preview_size().is_none()
            && self.encoders.len() == 1
            && self.encoders[0].has_consumers()
        {
            tile.tile = false;
            tile.wanted = false;
        }
        if !side {
            self.pipe.damage_canvas_tiles_sum += u64::from(tile.total);
            if tile.tile {
                self.pipe.damage_tile_frames += 1;
                self.pipe.damage_tiles_drawn += tile.tiles.len() as u64;
            } else {
                self.pipe.damage_full_fallbacks += 1;
                self.pipe.damage_tiles_drawn += u64::from(tile.total);
                self.pipe.damage_fallback_tiles += u64::from(tile.total);
            }
            // R2b: does the canvas still hold the picture this frame draws? The same predicate the
            // prefix and damage decisions use — every drawn layer the same picture, placement and
            // filter plan, every sprite in place — plus a canvas known to hold last frame's picture.
            // A plugin filter (uncacheable) never matches, so it copies every frame: conservative.
            let same_picture = self.canvas_fresh
                && self.last_layers.len() == layers.len()
                && self
                    .last_layers
                    .iter()
                    .zip(layers)
                    .all(|(k, l)| k.matches(l))
                && self.last_sprites.len() == sprites.len()
                && self
                    .last_sprites
                    .iter()
                    .zip(sprites)
                    .all(|(k, s)| k.matches(s));
            if !same_picture {
                self.canvas_changed();
            }
            // Remember this frame for the next prefix decision (it holds the frames, so a freed
            // buffer's address can't be mistaken for the same picture).
            self.last_layers.clear();
            self.last_layers
                .extend(layers.iter().map(PrefixLayerKey::of));
            self.last_sprites.clear();
            self.last_sprites.extend(sprites.iter().map(SpriteKey::of));
            self.tile_plan = tile;
        }

        // On a hit the prefix layers are not drawn or filtered, but their source textures are kept
        // alive (so a later transform change does not have to upload them again). On a build they
        // are drawn into the cache, ordered after the dynamic layers so the main pass keeps UBO
        // slots 0.. and the offscreen pass uses the tail.
        // R8: every temporary below is taken from `self.scratch` (its capacity survives the frame)
        // and put back before returning; a steady frame grows none of them.
        let mut order = take_scratch(
            &mut self.scratch.order,
            layers.len(),
            &mut self.scratch.growths,
        );
        if build {
            order.extend(prefix_len..layers.len());
            order.extend(0..prefix_len);
        } else if matches!(plan, PrefixPlan::Hit(_)) {
            order.extend(prefix_len..layers.len());
        } else {
            order.extend(0..layers.len());
        }

        // Pictures this device has already made. A side render (a pane, a transition's two scenes)
        // may use them, but does not keep its own results: it runs beside the program, whose
        // textures it must not push out.
        if !side {
            self.store.begin_frame();
        }
        let mut ready = take_scratch(
            &mut self.scratch.ready,
            layers.len(),
            &mut self.scratch.growths,
        );
        ready.resize_with(layers.len(), || None);

        // Layers that would draw nothing (invisible, or entirely outside the canvas) are left out
        // altogether: no upload, no NV12 conversion, no filter passes, no bind group.
        let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
        // Where a layer shows only part of a large NV12 picture, only that part is uploaded and converted
        // (unless the same picture is drawn twice, which would need two different parts of one texture).
        let mut regions = take_scratch(
            &mut self.scratch.regions,
            layers.len(),
            &mut self.scratch.growths,
        );
        regions.extend(layers.iter().map(|l| {
            let id = l.frame.src_nv12.as_ref()?;
            let shared = layers
                .iter()
                .filter(|o| {
                    o.frame
                        .src_nv12
                        .as_ref()
                        .is_some_and(|x| Arc::ptr_eq(x, id))
                })
                .count()
                > 1;
            (!shared && l.filters.is_empty())
                .then(|| nv12_region(l, cw, ch))
                .flatten()
        }));
        if self.share_sources {
            for &i in &order {
                let l = &layers[i];
                if !layer_draws(l, canvas.0 as f32, canvas.1 as f32) {
                    continue;
                }
                let picture = l.frame.identity();
                let size = (l.frame.width, l.frame.height);
                if !l.filters.is_empty() {
                    // The filtered picture is all the layer needs: not even its source is uploaded.
                    ready[i] = self.store.filtered(picture, size, l.filters);
                } else if l.frame.gpu.is_none() {
                    let nv12 = l.frame.src_nv12.is_some();
                    let whole = if nv12 {
                        [0, 0, size.0 & !1, size.1 & !1]
                    } else {
                        [0, 0, size.0, size.1]
                    };
                    let part = regions[i].unwrap_or(whole);
                    if let Some((view, held)) = self.store.uploaded(picture, part) {
                        ready[i] = Some(view);
                        regions[i] = (held != whole).then_some(held);
                    }
                }
            }
        }
        let mut keys = take_scratch(
            &mut self.scratch.keys,
            layers.len(),
            &mut self.scratch.growths,
        );
        keys.extend(
            layers
                .iter()
                .zip(&regions)
                .enumerate()
                .map(|(index, (l, region))| {
                    let draws = ready[index].is_none() && layer_draws(l, cw, ch);
                    draws.then(|| match (l.frame.src_nv12.as_ref(), region) {
                        (Some(nv12), Some(r)) if l.frame.gpu.is_none() => {
                            self.texture_for_nv12(l.frame, nv12, Some(*r))
                        }
                        _ => self.texture_for(l.frame, (!side).then_some(index)),
                    })
                }),
        );
        // Cursor sprites, grouped by the layer they follow. Their pictures are a few kilobytes and
        // change only when the cursor shape does, so `texture_for` caches them by frame identity: a
        // moving pointer uploads nothing. A sprite scrolled off the canvas costs no texture.
        let mut sprite_view_groups = take_scratch(
            &mut self.scratch.sprite_groups,
            layers.len(),
            &mut self.scratch.growths,
        );
        sprite_view_groups.resize_with(layers.len(), Vec::new);
        for group in &mut sprite_view_groups {
            group.clear();
        }
        let mut sprite_keys = take_scratch(
            &mut self.scratch.sprite_keys,
            sprites.len(),
            &mut self.scratch.growths,
        );
        for (index, sprite) in sprites.iter().enumerate() {
            if sprite.after >= layers.len() || !sprite_draws(sprite, cw, ch) {
                continue;
            }
            let key = self.texture_for(&sprite.frame, None);
            sprite_keys.push(key);
            sprite_view_groups[sprite.after].push((index, self.view_for(key)));
        }
        // Frames no longer in the scene: their textures go to the spare list. Prefix layers count as
        // present even on a hit, so their textures stay for the next invalidation. A side render
        // draws a different scene, so it evicts only the textures *it* used last time (never the
        // program's) and puts them in the spare pool for its own reuse.
        let store = &self.store;
        let evict = |cache: &mut HashMap<usize, CachedTexture>,
                     spare: &mut Vec<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
                     spare_yuv: &mut Vec<YuvSet>,
                     stale: &[usize]| {
            for k in stale {
                if let Some(c) = cache.remove(k) {
                    // Out of the scene, the texture may be handed to another picture at any time.
                    store.forget(&c.texture);
                    match c.yuv {
                        Some(set) => spare_yuv_push(spare_yuv, set),
                        None => spare_push(spare, c.size, c.texture, c.view),
                    }
                }
            }
        };
        if transition {
            // Both scene pictures are prepared every frame of the mix; evicting either one would
            // re-upload both on the next frame. The first program frame after the transition
            // evicts everything the program no longer uses, as usual.
        } else if side {
            let mut used = take_scratch(
                &mut self.scratch.reused,
                keys.len() + sprite_keys.len(),
                &mut self.scratch.growths,
            );
            used.extend(
                keys.iter()
                    .flatten()
                    .copied()
                    .chain(sprite_keys.iter().copied())
                    .filter(|k| *k < SHARED_KEY),
            );
            // The sheet has its own set: the pane and the grid draw in the same frame, and sharing
            // one set would evict each other's textures (and re-upload both every frame).
            let previous = if self.sheet_preparing {
                &mut self.sheet_used
            } else {
                &mut self.side_used
            };
            let mut stale = take_scratch(
                &mut self.scratch.gone,
                previous.len(),
                &mut self.scratch.growths,
            );
            stale.extend(previous.iter().copied().filter(|k| !used.contains(k)));
            evict(
                &mut self.cache,
                &mut self.spare,
                &mut self.spare_yuv,
                &stale,
            );
            // Hand the previous frame's list back to the scratch instead of dropping it (no clone).
            self.scratch.reused = std::mem::replace(previous, used);
            self.scratch.gone = stale;
        } else {
            let mut gone = take_scratch(
                &mut self.scratch.gone,
                self.cache.len(),
                &mut self.scratch.growths,
            );
            gone.extend(
                self.cache
                    .keys()
                    .filter(|k| !keys.contains(&Some(**k)) && !sprite_keys.iter().any(|s| s == *k))
                    .filter(|k| !self.asides.uses(**k))
                    .copied(),
            );
            evict(&mut self.cache, &mut self.spare, &mut self.spare_yuv, &gone);
            self.scratch.gone = gone;
        }

        // Video filters run as passes over each filtered layer's texture, before the composite pass
        // (submitted first, so the queue keeps them in order). Cached prefix layers are not included:
        // their filters were baked into the prefix when it was built.
        let mut live_luts = take_scratch(
            &mut self.scratch.live_luts,
            layers.len(),
            &mut self.scratch.growths,
        );
        live_luts.extend(
            order
                .iter()
                .flat_map(|&i| layers[i].filters.iter())
                .filter_map(|f| match f {
                    crate::filters::GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                    _ => None,
                }),
        );
        if self.fx.is_none() && order.iter().any(|&i| !layers[i].filters.is_empty()) {
            log::info!("GPU filters: compiling shaders");
            self.fx = Some(Fx::new(&self.device, &self.queue, self.fx_fusion));
            log::info!("GPU filters: ready");
        }
        if let Some(fx) = self.fx.as_mut() {
            fx.begin_frame(&live_luts);
        }
        let mut fx_encoder = None;
        let mut filter_passes = 0u64;
        let mut views = take_scratch(
            &mut self.scratch.views,
            order.len(),
            &mut self.scratch.growths,
        );
        views.extend(order.iter().map(|&i| {
            let l = &layers[i];
            if let Some(view) = &ready[i] {
                return Some(view.clone());
            }
            let src = self.view_for(keys[i]?);
            if l.filters.is_empty() {
                return Some(src);
            }
            let enc = fx_encoder.get_or_insert_with(|| {
                self.device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("fx") })
            });
            Some(match self.fx.as_mut() {
                Some(fx) => {
                    // Identity steps are skipped and pointwise chains fuse, so the counter
                    // follows the passes actually drawn, not the number of filters configured.
                    fx.set_fusion(self.fx_fusion);
                    let size = (l.frame.width, l.frame.height);
                    // Kept for the next frame and the other canvas, unless this is a side render or
                    // the chain does nothing (its result is then the source itself).
                    let keep = !side
                        && self.share_sources
                        && filters_cacheable(l.filters)
                        && fx.draws(l.filters, size);
                    let into = keep.then(|| {
                        self.store
                            .make_filtered(l.frame.identity(), size, l.filters, || {
                                Fx::kept_target(&self.device, size)
                            })
                    });
                    let (view, passes) = fx.run(
                        &self.device,
                        &self.queue,
                        enc,
                        &src,
                        size,
                        l.filters,
                        into.as_ref(),
                    );
                    filter_passes += passes;
                    view
                }
                None => src,
            })
        }));
        self.pipe.filter_passes += filter_passes;
        // R4: send the frame's filter parameters once (and only if they changed), then take the
        // resource counts for the stats. Before the submit: the write must be ordered ahead of the
        // passes that read it.
        if let Some(fx) = self.fx.as_mut() {
            fx.finish_frame(&self.queue);
            let (buffers, binds, writes) = fx.take_counts();
            self.pipe.filter_buffers_created += buffers;
            self.pipe.filter_bind_groups_created += binds;
            self.pipe.filter_param_writes += writes;
        }
        if let Some(enc) = fx_encoder {
            self.queue.submit([enc.finish()]);
        }

        let sprite_groups: usize = sprite_view_groups.iter().map(Vec::len).sum();
        let group_capacity = order.len() + sprite_groups;
        if group_capacity > self.ubo_slots {
            self.ubo_slots = group_capacity.next_power_of_two();
            self.ubo = params_buffer(&self.device, self.ubo_stride, self.ubo_slots);
            self.layer_binds.clear();
        }
        let mut staged = take_scratch(
            &mut self.scratch.staged,
            group_capacity * self.ubo_stride as usize,
            &mut self.scratch.growths,
        );
        let mut bind_groups = take_scratch(
            &mut self.scratch.groups,
            group_capacity,
            &mut self.scratch.growths,
        );
        // The input layer each group was built from, in group order: `bind_groups` skips a layer
        // that would draw nothing, so a caller drawing several regions of one target (the multiview
        // sheet) needs the mapping back.
        let mut group_inputs = take_scratch(
            &mut self.scratch.inputs,
            group_capacity,
            &mut self.scratch.growths,
        );
        // Sprites of cached prefix layers are drawn first: the prefix quad is drawn before every
        // group, so they land above it and under the dynamic layers, their real place in the order.
        for (i, views) in sprite_view_groups.iter().enumerate().take(prefix_len) {
            for (index, view) in views {
                if let Some(group) = self.stage_sprite(view.clone(), &sprites[*index], &mut staged)
                {
                    bind_groups.push(group);
                    group_inputs.push(i);
                }
            }
        }
        let mut dynamic_groups: Option<usize> = None;
        for (&i, view) in order.iter().zip(&views) {
            let in_prefix_tail = build && i < prefix_len;
            if in_prefix_tail && dynamic_groups.is_none() {
                // Everything staged so far is drawn in the main pass; the prefix tail goes to the
                // offscreen precompose.
                dynamic_groups = Some(bind_groups.len());
            }
            if let Some(view) = view {
                if let Some(group) = self.stage_group(
                    view.clone(),
                    &layers[i].transform,
                    layers[i].frame,
                    regions[i],
                    (cw, ch),
                    false,
                    &mut staged,
                ) {
                    bind_groups.push(group);
                    group_inputs.push(i);
                }
            }
            if in_prefix_tail {
                continue;
            }
            for (index, view) in &sprite_view_groups[i] {
                if let Some(group) = self.stage_sprite(view.clone(), &sprites[*index], &mut staged)
                {
                    bind_groups.push(group);
                    group_inputs.push(i);
                }
            }
        }
        let dynamic_groups = dynamic_groups.unwrap_or(bind_groups.len());
        if !staged.is_empty() {
            self.queue.write_buffer(&self.ubo, 0, &staged);
        }
        // Keep a layer's bind group while its texture is still alive. A moving source's texture
        // comes back out of the spare pool with the same view, so dropping a group whenever its
        // view was not drawn last frame recreated it every frame (three per composition). A view
        // that has left the cache, the spare pool and the shared set frees its group here, so a
        // bind group can never outlive its texture. No allocation: the scans are pointer compares
        // over at most one entry per live source plus the bounded spare pool.
        let (cache, spare, shared, store) = (&self.cache, &self.spare, &self.shared, &self.store);
        self.layer_binds.retain(|view, _| {
            cache.values().any(|c| &c.view == view)
                || spare.iter().any(|(_, _, v)| v == view)
                || shared.values().any(|t| &t.view == view)
                || store.holds(view)
        });
        if !side {
            store.end_frame(|view| cache.values().any(|c| &c.view == view));
        }

        let draw_prefix = match plan {
            PrefixPlan::Hit(_) => true,
            PrefixPlan::Build(_) if prefix_len > 0 => {
                // The dynamic layers were staged first; the prefix's bind groups are the tail.
                let prefix_groups = bind_groups.split_off(dynamic_groups);
                self.build_prefix(
                    &prefix_groups,
                    &layers[..prefix_len],
                    dynamic_groups,
                    layers.len(),
                );
                let built = self.prefix.is_some();
                if !built {
                    // Every prefix layer was invisible/offscreen: nothing to draw, and nothing
                    // cached to report.
                    self.prefix_layers_gauge = 0;
                }
                built
            }
            _ => false,
        };

        // Opt-in diagnostics for tracking GPU-resident resources across a long session. The env
        // flag was cached at startup, so this costs one bool test per frame.
        if self.gpu_stats_log && frames.is_multiple_of(300) {
            let (encoder, nv12, spare, canvas_vram, cache_vram, sources_vram) =
                self.vram_estimate();
            let vram = encoder + nv12 + spare + canvas_vram + cache_vram + sources_vram;
            let p = &self.pipe_total;
            #[cfg(windows)]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, fences {}, binds {}, spare {}/{}, encoders {}, preview gen {} | pipe: compose {} ({} draws), filters {} ({} buffers / {} binds / {} writes), prefix builds {} ({} reallocations), publication copies {}, skipped {}, preview pipelines {}, encoder polls {}, scratch growths {}, nv12 filter {}, nv12 {}, source nv12 {}, canvas copies {}, repeat copies {}, readbacks {}, vp blits {}, encodes {}, repeats {}, idle {}, skipped {} | vram {} MB (encoder {} / nv12 {} / spare {} + canvas {} + cache {} + sources {})",
                self.cache.len(),
                self.shared.len(),
                self.fences.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.encoders.len(),
                self.preview_generation,
                p.compose_passes,
                p.compose_draws,
                p.filter_passes,
                p.filter_buffers_created,
                p.filter_bind_groups_created,
                p.filter_param_writes,
                p.prefix_builds,
                p.prefix_reallocations,
                p.publication_copies,
                p.publication_skips,
                p.preview_pipelines_created,
                p.encoder_polls,
                p.scratch_growths,
                nv12_filter_name(p.nv12_filter),
                p.nv12_passes,
                p.source_nv12_passes,
                p.canvas_copies,
                p.repeat_copies,
                p.readbacks,
                p.video_processor_blits,
                p.encode_submits,
                p.frame_repeats,
                p.idle_holds,
                p.skipped_frames,
                vram / (1024 * 1024),
                encoder / (1024 * 1024),
                nv12 / (1024 * 1024),
                spare / (1024 * 1024),
                canvas_vram / (1024 * 1024),
                cache_vram / (1024 * 1024),
                sources_vram / (1024 * 1024),
            );
            #[cfg(not(windows))]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, binds {}, spare {}/{}, preview gen {} | pipe: compose {} ({} draws), filters {} ({} buffers / {} binds / {} writes), prefix builds {} ({} reallocations), publication copies {}, skipped {}, preview pipelines {}, encoder polls {}, scratch growths {}, nv12 filter {}, nv12 {}, source nv12 {}, readbacks {} | vram {} MB (encoder {} / nv12 {} / spare {} + canvas {} + cache {} + sources {})",
                self.cache.len(),
                self.shared.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.preview_generation,
                p.compose_passes,
                p.compose_draws,
                p.filter_passes,
                p.filter_buffers_created,
                p.filter_bind_groups_created,
                p.filter_param_writes,
                p.prefix_builds,
                p.prefix_reallocations,
                p.publication_copies,
                p.publication_skips,
                p.preview_pipelines_created,
                p.encoder_polls,
                p.scratch_growths,
                nv12_filter_name(p.nv12_filter),
                p.nv12_passes,
                p.source_nv12_passes,
                p.readbacks,
                vram / (1024 * 1024),
                encoder / (1024 * 1024),
                nv12 / (1024 * 1024),
                spare / (1024 * 1024),
                canvas_vram / (1024 * 1024),
                cache_vram / (1024 * 1024),
                sources_vram / (1024 * 1024),
            );
        }

        // The plain temporaries go back for the next frame; the draw list and its input map are
        // returned and put back by the caller after `record` (R8).
        self.scratch.order = order;
        self.scratch.regions = regions;
        ready.clear();
        self.scratch.ready = ready;
        self.scratch.keys = keys;
        self.scratch.live_luts = live_luts;
        self.scratch.views = views;
        self.scratch.staged = staged;
        self.scratch.sprite_keys = sprite_keys;
        self.scratch.sprite_groups = sprite_view_groups;
        (bind_groups, draw_prefix, group_inputs)
    }

    /// Stages one textured quad at the next UBO slot and returns its draw.
    ///
    /// Shared by layers and sprites: a sprite is the same quad with a source-pixel transform and an
    /// optional destination-inverting blend. `region` is the visible part of an NV12 picture (see
    /// [`nv12_region`]); `None` for a whole picture.
    #[allow(clippy::too_many_arguments)]
    fn stage_group(
        &mut self,
        view: wgpu::TextureView,
        t: &Transform,
        f: &VideoFrame,
        region: Option<[u32; 4]>,
        canvas: (f32, f32),
        invert: bool,
        staged: &mut Vec<u8>,
    ) -> Option<DrawnLayer> {
        let [cl, ct, cr, cb] = t.crop;
        let src_w = f.width.saturating_sub(cl + cr);
        let src_h = f.height.saturating_sub(ct + cb);
        // The texture holds a part of the picture: texture coordinates are relative to that part.
        let (ox, oy, tw, th) = match region {
            Some([x, y, w, h]) => (x as f32, y as f32, w as f32, h as f32),
            None => (0.0, 0.0, f.width as f32, f.height as f32),
        };
        if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0 {
            return None;
        }
        let (hw, hh) = (
            src_w as f32 * t.scale_x / 2.0,
            src_h as f32 * t.scale_y / 2.0,
        );
        let rotated = t.is_rotated();
        let (c, s) = if rotated { t.rotation_cs() } else { (1.0, 0.0) };
        let mut uv = [
            (cl as f32 - ox) / tw,
            (ct as f32 - oy) / th,
            ((cl + src_w) as f32 - ox) / tw,
            ((ct + src_h) as f32 - oy) / th,
        ];
        if t.flip_x {
            uv.swap(0, 2);
        }
        if t.flip_y {
            uv.swap(1, 3);
        }
        let params = Params {
            center: [t.x + hw, t.y + hh, hw, hh],
            uv,
            opacity: [
                t.opacity.clamp(0.0, 1.0),
                c,
                s,
                if rotated { 1.0 } else { 0.0 },
            ],
            canvas: [canvas.0, canvas.1, 0.0, 0.0],
            mode: [t.scale_filter as u8 as f32, t.blend as u8 as f32, 0.0, 0.0],
        };
        let stride = self.ubo_stride as usize;
        let at = staged.len();
        staged.resize(at + stride, 0);
        staged[at..at + std::mem::size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&params));
        // The bind group depends only on the texture view (the parameters sit at a dynamic
        // offset), so a texture that is drawn again next frame keeps its bind group.
        let (device, layout, ubo, sampler) = (&self.device, &self.layout, &self.ubo, &self.sampler);
        let new_group = !self.layer_binds.contains_key(&view);
        let bg = self.layer_binds.entry(view.clone()).or_insert_with(|| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("layer"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: ubo,
                            offset: 0,
                            size: std::num::NonZeroU64::new(std::mem::size_of::<Params>() as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        });
        if new_group {
            self.pipe.layer_bind_groups_created += 1;
        }
        let bg = bg.clone();
        let bounds = layer_bounds(t, f.width, f.height).unwrap_or([
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::INFINITY,
        ]);
        Some(DrawnLayer {
            bind: bg,
            blend: t.blend as usize,
            invert,
            bounds,
        })
    }

    /// Stages a cursor sprite: a quad over its layer, with the monochrome inverting blend when the
    /// shape is one.
    fn stage_sprite(
        &mut self,
        view: wgpu::TextureView,
        sprite: &crate::Sprite,
        staged: &mut Vec<u8>,
    ) -> Option<DrawnLayer> {
        self.stage_group(
            view,
            &sprite.transform,
            &sprite.frame,
            None,
            (self.width as f32, self.height as f32),
            sprite.invert,
            staged,
        )
    }

    /// B3: decides whether this frame can redraw only damaged tiles, and which ones.
    ///
    /// Called before `last_layers` is replaced. A tile compose is allowed only when the previous
    /// canvas is known to match `last_layers`, the frame is not a prefix (re)build, no scene
    /// transition is blending, the layer list is unchanged and every dynamic layer is in the
    /// conservative whitelist. Damage is the union of each changed layer's old and new boxes (plus
    /// the static-prefix blit as the bottom layer), and anything broad falls back to a full compose.
    fn damage_plan(
        &mut self,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
        prefix: PrefixPlan,
    ) -> TilePlan {
        let (w, h) = (self.width, self.height);
        let tw = w.div_ceil(DAMAGE_TILE);
        let th = h.div_ceil(DAMAGE_TILE);
        let total = tw.saturating_mul(th);
        self.damage_canvas_tiles_gauge = u64::from(total);
        let mut out = std::mem::take(&mut self.tile_plan);
        out.tiles.clear();
        out.runs.clear();
        out.total = total;
        out.tile = false;
        out.wanted = false;
        let first_dynamic = match prefix {
            PrefixPlan::Hit(n) => n,
            PrefixPlan::None => 0,
            PrefixPlan::Build(n) => n,
        };
        // Safety does not depend on history: a prefix build bakes its bottom layers, so only the
        // dynamic suffix needs the whitelist. A frame that is safe but cannot tile (no canvas yet,
        // a layer add/remove, broad damage) still asks for the persistent canvas to be refreshed.
        out.wanted = self.damage_enabled
            && !self.transition_active
            && layers[first_dynamic..].iter().all(layer_tile_safe);
        if !out.wanted || total == 0 {
            return out;
        }
        let fallback = !self.canvas_fresh
            || layers.len() != self.last_layers.len()
            || sprites.len() != self.last_sprites.len()
            || matches!(prefix, PrefixPlan::Build(_));
        if fallback {
            return out;
        }
        // Compare index-wise against the previous frame. Layers under a prefix hit are guaranteed
        // identical by `prefix_matches`, so only the dynamic suffix can damage anything.
        self.damage_mark.clear();
        self.damage_mark.resize(total as usize, 0);
        let mut any = false;
        for i in first_dynamic..layers.len() {
            let old = &self.last_layers[i];
            let new = &layers[i];
            if old.width == new.frame.width
                && old.height == new.frame.height
                && Arc::ptr_eq(&old.frame, new.frame.identity())
                && old.transform == new.transform
                && old.filters.as_slice() == new.filters
            {
                continue;
            }
            any = true;
            let damage = layer_damage(&old.transform, old.width, old.height, (w, h)).union(
                layer_damage(&new.transform, new.frame.width, new.frame.height, (w, h)),
            );
            if damage.is_empty() {
                continue;
            }
            let x0 = (damage.x0.max(0) as u32 / DAMAGE_TILE).min(tw - 1);
            let y0 = (damage.y0.max(0) as u32 / DAMAGE_TILE).min(th - 1);
            let x1 = (((damage.x1.max(1) - 1) as u32) / DAMAGE_TILE).min(tw - 1);
            let y1 = (((damage.y1.max(1) - 1) as u32) / DAMAGE_TILE).min(th - 1);
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    self.damage_mark[(ty * tw + tx) as usize] = 1;
                }
            }
        }
        // Sprites (the cursor) move on their own clock. A sprite's own box, old and new, is its
        // damage: a pointer crossing the canvas redraws the tiles it crossed, never the source.
        for (i, sprite) in sprites.iter().enumerate() {
            let old = self.last_sprites.get(i);
            if old.is_some_and(|o| o.matches(sprite)) {
                continue;
            }
            any = true;
            let mut damage = layer_damage(
                &sprite.transform,
                sprite.frame.width,
                sprite.frame.height,
                (w, h),
            );
            if let Some(old) = old {
                damage = damage.union(layer_damage(&old.transform, old.width, old.height, (w, h)));
            }
            if damage.is_empty() {
                continue;
            }
            let x0 = (damage.x0.max(0) as u32 / DAMAGE_TILE).min(tw - 1);
            let y0 = (damage.y0.max(0) as u32 / DAMAGE_TILE).min(th - 1);
            let x1 = (((damage.x1.max(1) - 1) as u32) / DAMAGE_TILE).min(tw - 1);
            let y1 = (((damage.y1.max(1) - 1) as u32) / DAMAGE_TILE).min(th - 1);
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    self.damage_mark[(ty * tw + tx) as usize] = 1;
                }
            }
        }
        let marked = self.damage_mark.iter().filter(|m| **m != 0).count() as u32;
        // Broad damage (a cut, a source filling the canvas) is cheaper as one full pass, and this is
        // the rule that turns scene transitions and other wholesale changes into a full redraw.
        if marked * 2 >= total {
            return out;
        }
        if any {
            for i in 0..total {
                if self.damage_mark[i as usize] != 0 {
                    out.tiles.push(i);
                }
            }
            // Merge each horizontal run of damaged tiles into one scissor rectangle.
            let mut i = 0;
            while i < out.tiles.len() {
                let start = out.tiles[i];
                let row = start / tw;
                let mut end = start;
                while i + 1 < out.tiles.len()
                    && out.tiles[i + 1] == end + 1
                    && out.tiles[i + 1] / tw == row
                {
                    end += 1;
                    i += 1;
                }
                let x = (start % tw) * DAMAGE_TILE;
                let y = row * DAMAGE_TILE;
                out.runs.push([
                    x,
                    y,
                    ((end - start + 1) * DAMAGE_TILE).min(w - x),
                    DAMAGE_TILE.min(h - y),
                ]);
                i += 1;
            }
        }
        out.tile = true;
        out
    }

    /// Decides the static-prefix plan from the cached prefix and the previous frame.
    fn prefix_plan(&self, layers: &[Layer<'_>]) -> PrefixPlan {
        if !self.prefix_enabled {
            return PrefixPlan::None;
        }
        // A transition alternates two scenes through this compositor, so a cache built from one
        // scene is never a hit for the other: building it would be a wasted offscreen pass every
        // frame (`DESIGN-TRANSITIONS.md` §4, rule 3). The mix has its own two pictures instead.
        if self.transition_active {
            return PrefixPlan::None;
        }
        // The cached prefix is valid only while every layer it holds still matches, in order, and
        // the canvas is the same size. Anything else (a change, a reorder, a new/removed layer below
        // it, a resize) is a miss and the cache is dropped.
        if let Some(cache) = &self.prefix {
            if prefix_matches(
                &cache.layers,
                cache.size,
                (self.width, self.height),
                cache.total_layers,
                layers,
            ) {
                return PrefixPlan::Hit(cache.layers.len());
            }
        }
        // No usable cache. Build one from the bottom layers that were also identical last frame
        // (a new frame is exactly what has changed). If the lowest layer is dynamic, or nothing
        // above a stable bottom moved, there is nothing worth caching and the frame full-composes.
        let mut n = 0;
        while n < layers.len()
            && n < self.last_layers.len()
            && self.last_layers[n].matches(&layers[n])
        {
            n += 1;
        }
        if n > 0 && n < layers.len() {
            PrefixPlan::Build(n)
        } else {
            PrefixPlan::None
        }
    }

    /// Precomposes the first `layers.len()` groups into the prefix texture. Their parameters are
    /// staged at UBO slots `base..` (the dynamic layers come first), so that is where the draw reads.
    fn build_prefix(
        &mut self,
        groups: &[DrawnLayer],
        layers: &[Layer<'_>],
        base: usize,
        total_layers: usize,
    ) {
        if groups.is_empty() {
            return;
        }
        let size = (self.width, self.height);
        if self.prefix_pass.is_none() {
            self.prefix_pass = Some(PrefixPass::new(&self.device));
        }
        let pass = self.prefix_pass.as_ref().expect("made above");
        // R5: re-render into the texture a previous build used. Only the first build, and the first
        // one after a resize (`reconfigure` drops the target), allocate one.
        let target = match self
            .prefix_target
            .as_ref()
            .filter(|target| target.size == size)
        {
            Some(_) => self.prefix_target.take().expect("checked"),
            None => {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("static prefix"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("static prefix"),
                    layout: &pass.layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                self.pipe.prefix_reallocations += 1;
                PrefixTarget {
                    size,
                    _texture: texture,
                    view,
                    bind,
                }
            }
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("static prefix precompose"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut current = usize::MAX;
            for (i, layer) in groups.iter().enumerate() {
                if layer.blend != current {
                    rp.set_pipeline(&self.pipelines[layer.blend]);
                    current = layer.blend;
                }
                rp.set_bind_group(
                    0,
                    &layer.bind,
                    &[((base + i) as u64 * self.ubo_stride) as u32],
                );
                rp.draw(0..4, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
        // Reuse the previous cache's key vector (a rebuild happens on every layer change, so this
        // is the per-frame case for a scene with a toggling bottom layer).
        let mut keys = self
            .prefix
            .take()
            .map(|cache| cache.layers)
            .unwrap_or_default();
        keys.clear();
        keys.extend(layers.iter().map(PrefixLayerKey::of));
        self.prefix = Some(PrefixCache {
            size,
            total_layers,
            layers: keys,
        });
        self.prefix_target = Some(target);
        self.pipe.prefix_builds += 1;
    }

    /// Whether the NV12 passes are ready (the canvas needs even sides).
    fn ensure_nv12(&mut self) -> bool {
        let src = (self.width, self.height);
        let (dw, dh) = self.nv12_size();
        if !dw.is_multiple_of(2) || !dh.is_multiple_of(2) || dw < 2 || dh < 2 {
            return false;
        }
        let dst = (dw, dh);
        let filter = self.nv12_kind();
        // A 4:4:4 chroma target is only a JPEG format; assert the pair rather than write a
        // full-resolution video-range plane nobody can consume. (Debug: the engine sets the two
        // together; a release build normalises instead of crashing the render thread.)
        debug_assert!(
            !self.nv12_full_chroma || self.nv12_jfif,
            "full-chroma NV12 is a JPEG format: set_nv12_jfif must be on"
        );
        let full = nv12_chroma_is_jfif(self.nv12_full_chroma, self.nv12_jfif);
        // Reuse the pass when the sizes and format still match. Q1: the *mode* can change at the
        // same sizes (a new setting, or the A/B knob), so the reused pass is retargeted rather than
        // rebuilt. A format change (JFIF ↔ video, 4:2:0 ↔ 4:4:4) rebuilds: the chroma target and
        // the read-back buffers differ, and format changes happen when a link is configured, not
        // per frame.
        if let Some(p) = &self.nv12 {
            if p.src == src && p.dst == dst && p.jfif == self.nv12_jfif && p.full_chroma == full {
                if p.filter != filter {
                    let queue = self.queue.clone();
                    if let Some(p) = self.nv12.as_mut() {
                        p.set_filter(&queue, filter);
                    }
                }
                return true;
            }
        }
        let pass = Nv12Pass::new(
            &self.device,
            &self.queue,
            self.canvas(),
            src,
            dst,
            self.nv12_jfif,
            full,
            filter,
        );
        let (y_bytes, uv_bytes) = (
            pass.y_row as u64 * u64::from(dh),
            pass.uv_row as u64 * u64::from(if full { dh } else { dh / 2 }),
        );
        for s in &mut self.slots {
            // A target/format change needs the slot buffers to match; the old read-backs are
            // dropped.
            let fits = s
                .planes
                .as_ref()
                .is_some_and(|(y, uv)| y.size() >= y_bytes && uv.size() >= uv_bytes);
            if !fits {
                s.planes = Some((
                    map_buffer(&self.device, "nv12 y", y_bytes),
                    map_buffer(&self.device, "nv12 uv", uv_bytes),
                ));
            }
            s.has_nv12 = false;
        }
        self.nv12 = Some(pass);
        true
    }

    /// D1-B: pick a group slot to compose this frame into, when one exists and nothing else needs
    /// the private canvas.
    ///
    /// The slot is only chosen when the frame is encoder-only (no BGRA read-back, no NV12, no
    /// preview, no shared-preview ring) and exactly one live group would be fed: otherwise the
    /// other consumers would read a canvas this frame did not update. The whole slot is redrawn, so
    /// B3 damage tiles are dropped for this frame (a slot rotates and cannot carry the last
    /// picture). Returns `None` for the ordinary compose-then-copy path.
    #[cfg(windows)]
    fn begin_slot_compose(
        &mut self,
        want_nv12: bool,
    ) -> Option<(usize, ferrous_nvenc::fabric::Pending)> {
        if !self.slot_shared
            || self.shared_live.is_some()
            || self.encode_pts.is_none()
            || self.want_bgra
            || want_nv12
            || self.preview_size().is_some()
            || self.encoders.len() != 1
        {
            return None;
        }
        let g = self.encoders.first()?;
        if !g.has_consumers() || g.slot_views.is_empty() {
            return None;
        }
        let pending = g.ring.begin()?;
        // A rotating slot has no persistent history: the next `record` must draw every layer.
        self.tile_plan.tile = false;
        self.tile_plan.wanted = false;
        Some((0, pending))
    }

    /// Draws the layers into the canvas and queues the copies into `slot`.
    ///
    /// Two modes: a full compose clears the whole canvas and draws every group (B4's prefix as one
    /// quad on a hit), or B3's tile mode keeps the previous canvas (`LoadOp::Load`), scissors each
    /// damaged tile and redraws the prefix (or the background) plus every overlapping layer for it.
    fn record(&mut self, groups: &[DrawnLayer], slot: usize, want_nv12: bool, draw_prefix: bool) {
        let nv12 = want_nv12 && self.ensure_nv12();
        self.pipe.compose_passes += 1;
        #[cfg(windows)]
        self.shared_retired.retain(|ring| ring.in_use());
        #[cfg(windows)]
        if self.frames % 120 == 1 {
            prune_retired_rings();
        }
        let preview = self.preview_size();
        // D1-B: the picture may be drawn straight into an encoder group's slot (P0-2's prototype).
        #[cfg(windows)]
        let slot_target = self.begin_slot_compose(nv12);
        #[cfg(not(windows))]
        let slot_target = None::<()>;
        // The private canvas is only needed when something downstream reads it. With the shared
        // preview on, a full compose draws straight into a ring slot, and this is the copy-out; a
        // tile compose always draws into the persistent canvas and copies it out instead.
        let target_needed =
            self.want_bgra || nv12 || preview.is_some() || self.encode_pts.is_some();
        // The live target's ring: the program ring on the main renderer, the vertical ring on the
        // vertical one. A full compose draws straight into its next slot.
        let shared_target = self.shared_live;
        let shared_slot = shared_target.and_then(|target| self.begin_shared_frame(target));
        // Consume this frame's damage (a pipelined prime calls `record` twice: the first call draws
        // the tiles, the second sees an empty plan and only copies the finished canvas out).
        let mut tile = std::mem::take(&mut self.tile_plan);
        let tile_mode = tile.tile;
        // With the shared preview, keep composing into the persistent canvas when this frame is
        // tile-safe (so the next frame can tile). Otherwise a full compose draws straight into the
        // rotating ring slot, as it always has.
        let compose_to_canvas = tile_mode || (tile.wanted && self.shared_live.is_some());
        let composed_to_slot = slot_target.is_some();
        let (view, shared_texture) = match slot_target {
            // D1-B: the composite pass writes the group's slot; feed_encoders only signals its fence.
            #[cfg(windows)]
            Some((group, pending)) => {
                let view = self.encoders[group].slot_views[pending.slot].clone();
                self.slot_compose = slot_target;
                (view, None)
            }
            #[cfg(not(windows))]
            Some(()) => (self.canvas_view().clone(), None),
            None if compose_to_canvas => (self.canvas_view().clone(), None),
            None => match (shared_target, shared_slot) {
                (Some(target), Some(slot)) => self.shared_frame_targets(target, slot),
                _ => (self.canvas_view().clone(), None),
            },
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        if self.encoder_timestamps && self.timestamps_on() {
            if let Some(t) = &self.timing {
                enc.write_timestamp(&t.queries, TOTAL_TS_INDEX);
            }
        }
        let mix = self.pending_mix.take();
        // R2b: the transition mix draws a picture that is **not** the layer set `last_layers`
        // describes (its two scene pictures were prepared with `prepare_transition`, which leaves the
        // history alone), so the canvas content changes even though no layer key did. Without this
        // bump a slot copied before the mix would still look fresh.
        if mix.is_some() {
            self.canvas_changed();
        }
        let tint = tile_mode && self.damage_debug && !tile.runs.is_empty();
        if tile_mode {
            self.draw_damage_tiles(&mut enc, &tile, groups, draw_prefix, true, true);
            // R11: an empty tile plan begins no pass at all — this frame is a submission, not a
            // composition. Counting it as a pass is what made `compose passes 1.00` look like work.
            if !tile.runs.is_empty() {
                self.pipe.compose_draws += 1;
            }
        } else if let Some(mix) = &mix {
            // The transition mix: one full-canvas quad samples both scratch pictures, then the
            // overlay layers (a stinger's video, a matte's picture half) draw over the mixed base
            // in the same pass. `groups` is empty: both scene pictures were drawn by
            // `compose_transition` before this call.
            let mut drawn = 0u64;
            {
                let pass = self.transition.as_ref().expect("a queued mix has its pass");
                self.queue
                    .write_buffer(&pass.uniform, 0, bytemuck::bytes_of(&mix.uniform));
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("transition mix"),
                    layout: &pass.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &pass.uniform,
                                offset: 0,
                                size: std::num::NonZeroU64::new(
                                    std::mem::size_of::<TransitionUniform>() as u64,
                                ),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&mix.from_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&mix.to_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(&mix.mask_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: wgpu::BindingResource::Sampler(&pass.pictures),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: wgpu::BindingResource::Sampler(&pass.masks),
                        },
                    ],
                });
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("transition mix"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    timestamp_writes: self.main_pass_timestamps(),
                    ..Default::default()
                });
                rp.set_pipeline(&pass.pipe);
                rp.set_bind_group(0, &bind, &[]);
                rp.draw(0..4, 0..1);
                drawn += 1;
                let mut current = (usize::MAX, false);
                for (i, layer) in mix.overlay.iter().enumerate() {
                    if (layer.blend, layer.invert) != current {
                        rp.set_pipeline(if layer.invert {
                            &self.invert_pipeline
                        } else {
                            &self.pipelines[layer.blend]
                        });
                        current = (layer.blend, layer.invert);
                    }
                    rp.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                    rp.draw(0..4, 0..1);
                    drawn += 1;
                }
            }
            self.pipe.layer_draws += drawn;
            self.pipe.compose_draws += 1;
        } else {
            let mut drawn = 0u64;
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: self.main_pass_timestamps(),
                ..Default::default()
            });
            if draw_prefix {
                if let (Some(target), Some(prefix_pass)) = (&self.prefix_target, &self.prefix_pass)
                {
                    pass.set_pipeline(&prefix_pass.pipe);
                    pass.set_bind_group(0, &target.bind, &[]);
                    pass.draw(0..4, 0..1);
                    drawn += 1;
                }
            }
            let mut current = (usize::MAX, false);
            for (i, layer) in groups.iter().enumerate() {
                if (layer.blend, layer.invert) != current {
                    pass.set_pipeline(if layer.invert {
                        &self.invert_pipeline
                    } else {
                        &self.pipelines[layer.blend]
                    });
                    current = (layer.blend, layer.invert);
                }
                pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
            }
            drawn += groups.len() as u64;
            self.pipe.layer_draws += drawn;
            self.pipe.compose_draws += 1;
        }
        let (w, h) = (self.width, self.height);
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        if tint {
            // Tint only the output: the restore pass below puts the canvas back exactly.
            self.tint_damage_tiles(&mut enc, &tile);
        }
        // The first segment mark goes here, not inside the branch below: a branch that is not taken
        // would leave the previous frame's timestamp in the query and the span would read as one
        // whole frame (16.7 ms at 60 fps) of work that never happened.
        self.segment_mark(&mut enc, SEG_TS_INDEX);
        if tile_mode || compose_to_canvas {
            // The persistent canvas is the source of the picture. A ring slot rotates, so each slot
            // needs the whole picture: one texel copy per published slot (R2 of
            // `AUDIT-RENDER-PIPELINE.md`; the slot is `COPY_DST`, so this is exact and needs no
            // clear, and the old full-screen draw is gone).
            //
            // R2b: a slot that already holds this canvas picture skips the copy. The only evidence
            // is the content generation written into the slot's entry when the slot was last
            // filled; `may_skip_publication` compares it (plus size and format) against the canvas
            // as it is now. No entry, a different picture, a resize or a format change all copy.
            if let Some(shared) = shared_slot {
                #[cfg(windows)]
                let now = self.canvas_content();
                #[cfg(windows)]
                let held = shared_target.and_then(|target| {
                    self.shared_rings[target.index()]
                        .as_ref()
                        .and_then(|ring| ring.content[shared])
                });
                #[cfg(windows)]
                if may_skip_publication(held, now) {
                    self.pipe.publication_skips += 1;
                } else if let Some((slot_texture, slot_view)) = shared_target
                    .and_then(|target| self.shared_rings[target.index()].as_ref())
                    .map(|target| {
                        (
                            target.ring.slot_texture(shared).clone(),
                            target.ring.slot_view(shared).clone(),
                        )
                    })
                {
                    self.blit_canvas_to(&mut enc, &slot_texture, &slot_view);
                    self.pipe.canvas_copies += 1;
                    self.pipe.publication_copies += 1;
                    #[cfg(windows)]
                    if let Some(ring) =
                        shared_target.and_then(|target| self.shared_rings[target.index()].as_mut())
                    {
                        ring.content[shared] = Some(now);
                    }
                }
            }
            self.canvas_fresh = true;
        } else if composed_to_slot {
            // D1-B drew into an encoder slot: the persistent canvas still holds an older picture, so
            // the next tile-mode frame must fall back to a full compose.
            self.canvas_fresh = false;
        } else {
            // R2b: the picture was drawn straight into a ring slot, so that slot holds this
            // generation's picture even though no copy happened. Record it, or the next publication
            // into that slot would copy a picture it already has.
            #[cfg(windows)]
            let now = self.canvas_content();
            #[cfg(windows)]
            if let (Some(target), Some(slot)) = (shared_target, shared_slot) {
                if let Some(ring) = self.shared_rings[target.index()].as_mut() {
                    ring.content[slot] = Some(now);
                }
            }
            self.canvas_fresh = shared_texture.is_none() || target_needed;
            if let (Some(shared), true) = (&shared_texture, target_needed) {
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: shared,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: self.canvas(),
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    extent,
                );
                // The copy leaves wgpu's tracker at COPY_SOURCE, but a simultaneous-access resource
                // decays to COMMON when the GPU finishes. Put the tracker back to RENDER_TARGET with
                // an empty load pass so the next frame uses the proven implicit-promotion path and
                // never declares a stale `COPY_SOURCE` as the barrier's state-before.
                let _restore = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shared canvas restore"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
        }
        self.segment_mark(&mut enc, SEG_TS_INDEX + 1);
        let bgra = self.want_bgra;
        // #25: the read-back buffer appears with the first frame that actually copies. It is
        // `COPY_DST | MAP_READ` host memory (see `map_buffer`), deliberately not in the VRAM gauge;
        // its live bytes are reported separately ([`PipelineCounters::host_readback_bytes`]).
        // Allocating here, before the copy is recorded, is what keeps the first frame after a
        // consumer appears complete: the copy has a buffer to land in and is read back normally.
        if bgra && self.slots[slot].bgra.is_none() {
            let bytes = u64::from(self.padded_row) * u64::from(h);
            self.slots[slot].bgra = Some(map_buffer(&self.device, "readback", bytes));
        }
        if bgra {
            let s = &self.slots[slot];
            let readback = s.bgra.as_ref().expect("allocated just above");
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: self.canvas(),
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(self.padded_row),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        self.segment_mark(&mut enc, SEG_TS_INDEX + 2);
        if nv12 {
            if let (Some(n), Some((yb, uvb))) = (&self.nv12, &self.slots[slot].planes) {
                let (nw, nh) = n.dst;
                n.encode(&mut enc, yb, uvb, nw, nh);
                // Luma and chroma are two full-screen passes.
                self.pipe.nv12_passes += 2;
            }
        }
        self.segment_mark(&mut enc, SEG_TS_INDEX + 3);
        self.preview_drawn = false;
        self.slots[slot].preview_timed = false;
        if let (true, Some((pw, ph))) = (self.on_window, preview) {
            // Drawn where the window reads it: the queue orders this against the window's own drawing.
            self.ensure_preview_pass(pw, ph);
            // The preview pass gets its own timestamp pair: `compose total` contains it together
            // with the copies and the read-back, so the total alone cannot price the pass.
            let timed = self.timestamps_on() && self.encoder_timestamps && self.timing.is_some();
            self.slots[slot].preview_timed = timed;
            let qs = if timed {
                self.timing.as_ref().map(|t| &t.queries)
            } else {
                None
            };
            let pass = self.preview_pass.as_ref().expect("made above");
            draw_preview(&mut self.pipe, pass, &mut enc, qs);
            leave_readable(&mut enc, &pass.tex);
            self.preview_drawn = true;
        }
        let preview = preview.filter(|_| !self.on_window);
        if let Some((pw, ph)) = preview {
            self.ensure_preview_pass(pw, ph);
            let timed = self.timestamps_on() && self.encoder_timestamps && self.timing.is_some();
            self.slots[slot].preview_timed = timed;
            let qs = if timed {
                self.timing.as_ref().map(|t| &t.queries)
            } else {
                None
            };
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let row = (pw * 4).div_ceil(align) * align;
            let s = &mut self.slots[slot];
            if s.preview
                .as_ref()
                .is_none_or(|(_, bw, bh, _)| (*bw, *bh) != (pw, ph))
            {
                s.preview = Some((
                    map_buffer(&self.device, "preview", u64::from(row) * u64::from(ph)),
                    pw,
                    ph,
                    row,
                ));
            }
            let (buf, ..) = s.preview.as_ref().expect("made above");
            let pass = self.preview_pass.as_ref().expect("made above");
            draw_preview(&mut self.pipe, pass, &mut enc, qs);
            pass.copy_out(&mut enc, buf, row);
        }
        if tint {
            // The output has the tint; put the persistent canvas back to the correct picture.
            self.draw_damage_tiles(&mut enc, &tile, groups, draw_prefix, false, false);
        }
        // Timestamp work happens only while a consumer is watching: one resolve + copy per timed
        // pass, then a map in `collect`. With collection off nothing below is recorded.
        let collect_timestamps = self.timestamps_on();
        self.slots[slot].yuv_timed = if collect_timestamps {
            self.yuv_timed_now
        } else {
            0
        };
        self.segment_mark(&mut enc, SEG_TS_INDEX + 4);
        #[cfg(windows)]
        let fed = self.feed_encoders(&mut enc);
        if collect_timestamps {
            // Close the submission pair after every command of the frame but before any timestamp
            // command of our own: `compose total` covers the passes, the copies/restores between
            // them and the encoder feed, and `other` does not include the measurement itself.
            if self.encoder_timestamps {
                if let (Some(t), Some(_)) = (&self.timing, &self.slots[slot].ts) {
                    enc.write_timestamp(&t.queries, TOTAL_TS_INDEX + 1);
                }
            }
            if let (Some(t), Some(ts)) = (&self.timing, &self.slots[slot].ts) {
                if self.encoder_timestamps {
                    enc.resolve_query_set(
                        &t.queries,
                        TOTAL_TS_INDEX..TOTAL_TS_INDEX + 2,
                        &t.resolve,
                        TOTAL_TS_OFFSET,
                    );
                    enc.copy_buffer_to_buffer(&t.resolve, TOTAL_TS_OFFSET, ts, TOTAL_TS_SLOT, 16);
                    self.pipe.timestamp_resolves += 1;
                    // The segment marks: the same submission, split where a reader can name the work.
                    enc.resolve_query_set(
                        &t.queries,
                        SEG_TS_INDEX..SEG_TS_INDEX + SEGMENTS as u32,
                        &t.resolve,
                        SEG_TS_OFFSET,
                    );
                    enc.copy_buffer_to_buffer(
                        &t.resolve,
                        SEG_TS_OFFSET,
                        ts,
                        SEG_TS_SLOT,
                        8 * SEGMENTS as u64,
                    );
                    self.pipe.timestamp_resolves += 1;
                }
                if self.slots[slot].preview_timed {
                    enc.resolve_query_set(
                        &t.queries,
                        PREVIEW_TS_INDEX..PREVIEW_TS_INDEX + 2,
                        &t.resolve,
                        PREVIEW_TS_OFFSET,
                    );
                    enc.copy_buffer_to_buffer(
                        &t.resolve,
                        PREVIEW_TS_OFFSET,
                        ts,
                        PREVIEW_TS_SLOT,
                        16,
                    );
                    self.pipe.timestamp_resolves += 1;
                }
                // A zero-damage tile frame records no pass to timestamp; the query set then still
                // holds the previous composition's sample, which is the closest available reading.
                enc.resolve_query_set(&t.queries, 0..2, &t.resolve, 0);
                enc.copy_buffer_to_buffer(&t.resolve, 0, ts, 0, 16);
                self.pipe.timestamp_resolves += 1;
                let n = self.yuv_timed_now;
                if n > 0 {
                    enc.resolve_query_set(&t.queries, 2..2 + 2 * n, &t.resolve, YUV_TS_OFFSET);
                    enc.copy_buffer_to_buffer(&t.resolve, YUV_TS_OFFSET, ts, 16, u64::from(16 * n));
                    self.pipe.timestamp_resolves += 1;
                }
            }
        }
        let sub = self.queue.submit([enc.finish()]);
        settle(&self.queue);
        #[cfg(windows)]
        for (k, p, pts) in fed {
            if let Some(g) = self.encoders.get(k) {
                // F1: deliver the frame **before** converting it. A session that refuses it (its
                // 8-deep job queue is full) will never acquire that value, and a value no live
                // session acquires must not be published: it sits *ahead* of every cursor, so
                // `claim` (which needs `value < min_cursor`) could never reuse its NV12 slot and
                // the ring would stop converting for the life of the group. Discarding instead
                // resolves the value without a picture and releases the BGRA slot; `tick` then
                // repeats the last picture, so the timeline stays one frame per tick.
                let mut live = 0usize;
                let mut accepted = 0usize;
                for s in &g.sessions {
                    if s.session.is_alive() && s.session.consumer_count() > 0 {
                        live += 1;
                        if s.session.feed(p.value, pts) {
                            accepted += 1;
                        }
                    }
                }
                if live > 0 && accepted == live {
                    // One conversion for the group; every session already has the same value
                    // queued and encodes it from the shared NV12 slot.
                    g.ring.convert(p, pts);
                } else {
                    // No session took it (all refused, or none is live): never publish it.
                    g.ring.discard(p);
                }
            }
        }
        #[cfg(windows)]
        if let (Some(index), Some(slot)) = (shared_target.map(CanvasTarget::index), shared_slot) {
            if let Some(ring) = self.shared_rings[index].as_mut() {
                self.shared_last[index] = Some(ring.ring.publish(slot));
                // B4: this slot now holds a picture drawn here, not the one the side render's memo
                // describes, so nothing about it may be reused.
                self.side_memo[index] = None;
            }
        }

        let s = &mut self.slots[slot];
        s.done.store(0, Ordering::SeqCst);
        let mut expect = 0;
        let mut map = |b: &wgpu::Buffer| {
            let done = s.done.clone();
            b.slice(..).map_async(wgpu::MapMode::Read, move |_| {
                done.fetch_add(1, Ordering::SeqCst);
            });
            expect += 1;
        };
        if bgra {
            map(s.bgra.as_ref().expect("allocated in `record`"));
            self.pipe.readbacks += 1;
            self.pipe.bgra_readbacks += 1;
        }
        if preview.is_some() {
            if let Some((b, ..)) = &s.preview {
                map(b);
                self.pipe.readbacks += 1;
            }
        }
        let mut has_ts = false;
        if collect_timestamps {
            if let Some(ts) = &s.ts {
                map(ts);
                has_ts = true;
            }
        }
        if nv12 {
            if let Some((yb, uvb)) = &s.planes {
                map(yb);
                map(uvb);
                // The pair is one picture read-back.
                self.pipe.readbacks += 1;
            }
        }
        s.expect = expect;
        s.has_nv12 = nv12;
        s.nv12_jfif = nv12 && self.nv12.as_ref().is_some_and(|p| p.jfif);
        s.has_bgra = bgra;
        s.has_preview = preview.is_some();
        s.has_ts = has_ts;
        s.sub = sub;
        // Keep the (now empty, allocated) tile plan for the next frame. A pipelined prime calls
        // `record` twice for the same picture: leaving `tile` set makes the second call copy the
        // finished canvas out instead of composing it again.
        tile.tiles.clear();
        tile.runs.clear();
        tile.tile = tile_mode;
        self.tile_plan = tile;
    }

    /// Draws `layers` into the next slot of `target`'s ring and publishes it, as a **side render**:
    /// a full compose into the ring slot with its own submit. It does not read back, does not touch
    /// the program's persistent canvas, memo, pipeline slots, damage plan, prefix cache, timestamps
    /// or encoder groups, and changes none of the program's counters (only the passes it really
    /// draws are counted).
    ///
    /// B4 step 1: [`CanvasTarget::Preview`] keeps a memo of the layers it last drew, so a staging
    /// scene whose inputs are unchanged costs no compose at all — the slot it published is the
    /// picture those layers produce, and it is returned as-is. Any change to a source, a transform
    /// or a filter plan (see `same_inputs`), a new ring generation (re-enable, resize/rebuild, device
    /// loss), a new serial ([`Self::compose_side_serial`]) or a missing publication forces a full
    /// compose. The program and vertical targets are never memoised here.
    ///
    /// Returns `None` when `target` has no ring, or when the ring can no longer stage its fences
    /// (the target is then disabled and the caller falls back to whatever it did before).
    pub fn compose_side(
        &mut self,
        target: CanvasTarget,
        layers: &[Layer<'_>],
    ) -> Option<SharedPreview> {
        self.compose_side_serial(target, layers, 0)
    }

    /// [`Self::compose_side`] with the caller's chain serial.
    ///
    /// The serial is part of the preview target's memo key. The plan only compares what the steps
    /// are, so an accepted filter edit can produce an *equal* plan and a different picture (a LUT
    /// file rewritten in place at the same path; FILTERS-AB's finding 4). The filters pane passes
    /// its staged-chain serial, which moves on every accepted edit, so that edit redraws. Studio
    /// mode has no such notion: it composes with `0` and is unchanged.
    pub fn compose_side_serial(
        &mut self,
        target: CanvasTarget,
        layers: &[Layer<'_>],
        serial: u64,
    ) -> Option<SharedPreview> {
        #[cfg(windows)]
        {
            // No ring: nothing to compose into (the caller keeps its CPU path).
            let generation = self.shared_rings[target.index()]
                .as_ref()?
                .ring
                .generation();
            // B4: still the same picture in the ring. Nothing to upload, draw, submit or publish:
            // the publication is returned so the caller's bookkeeping is unchanged.
            if self.side_memo_reusable(target, generation, serial, layers) {
                // Hand the frames of the picture already drawn back to their source, exactly as the
                // start of `prepare_side` would (that draw completed: its ring fence was signalled
                // before this tick). The slot, the ring's fences and every counter stay as they are.
                self.side_held.clear();
                return self.shared_last[target.index()].clone();
            }
            // Upload and filter first: `prepare_side` may submit the filter encoder, and the ring's
            // signal must stay attached to the submit that writes the slot.
            let (groups, _draw_prefix) = self.prepare_side(layers);
            let slot = self.begin_shared_frame(target)?;
            let view = self.shared_rings[target.index()]
                .as_ref()?
                .ring
                .slot_view(slot)
                .clone();
            self.record_side_cells(&groups, &[], &view);
            self.scratch.groups = groups;
            let published = self.shared_rings[target.index()]
                .as_mut()?
                .ring
                .publish(slot);
            // R2b: that slot now holds a **side** picture, not the program canvas, so a later
            // publication must not skip into it.
            if let Some(ring) = self.shared_rings[target.index()].as_mut() {
                ring.content[slot] = None;
            }
            self.shared_last[target.index()] = Some(published.clone());
            // Remember what this picture was drawn from, for the next tick's memo decision.
            self.side_memo[target.index()] = Some(SideMemo {
                generation,
                serial,
                inputs: crate::inputs_of(layers),
            });
            Some(published)
        }
        #[cfg(not(windows))]
        {
            let _ = (target, layers, serial);
            None
        }
    }

    /// Whether the next side render of `target` would draw exactly the picture the ring already
    /// holds (B4's preview memo). `generation` is that ring's current generation, `serial` the
    /// caller's chain serial.
    #[cfg(windows)]
    fn side_memo_reusable(
        &self,
        target: CanvasTarget,
        generation: u64,
        serial: u64,
        layers: &[Layer<'_>],
    ) -> bool {
        // Only the studio preview is memoised: it is the one side-rendered target that runs every
        // tick of a live pane, and the one whose scene is usually still. The program and vertical
        // targets publish through `record`, and any other side render keeps drawing when asked.
        target == CanvasTarget::Preview
            // Nothing published means nothing to reuse (a fresh generation, or the last compose's
            // fence could not be staged and the target was disabled).
            && self.shared_last[target.index()].is_some()
            && self.side_memo[target.index()].as_ref().is_some_and(|memo| {
                memo.generation == generation
                    && memo.serial == serial
                    && crate::same_inputs(&memo.inputs, layers)
            })
    }

    /// Composes a scene transition on the GPU and returns the mixed program picture.
    ///
    /// Two full-canvas composes (the outgoing scene into one scratch texture, the incoming one into
    /// the other) and one full-canvas mix into the program target; a stinger/matte picture is drawn
    /// over the mix in the same pass set. It reads back only the program picture the caller asked
    /// for (BGRA/NV12), exactly like a normal compose — never either scene.
    ///
    /// `mask` is a luma map or a matte's brightness (R8, at its own size, scaled with bilinear
    /// sampling) as `(width, height, id, bytes)`: `id` is the map's process-unique content version,
    /// or 0 for a mask rebuilt every frame (a matte video), which is uploaded every frame as
    /// before (R3); `overlay` is the stinger video or a matte's picture half.
    ///
    /// Returns `None` for a cut or when the CPU compositor is in use, so the caller keeps its old
    /// path. Pipeline creation is lazy and happens here, never at startup; a driver that refuses it
    /// leaves the CPU blend in place (`DESIGN-TRANSITIONS.md` §9).
    #[allow(clippy::too_many_arguments)]
    pub fn compose_transition(
        &mut self,
        from: &[Layer<'_>],
        to: &[Layer<'_>],
        kind: &TransitionKind,
        progress: f32,
        mask: Option<(u32, u32, u64, &[u8])>,
        overlay: &[Layer<'_>],
        buf: Vec<u8>,
        nv12: bool,
    ) -> Option<VideoFrame> {
        // Nothing to blend into: the engine only runs a transition with the main canvas needed.
        self.target.as_ref()?;
        let size = (self.width, self.height);
        let uniform = transition_uniform(kind, progress, size)?;
        self.discard_pending();
        // The mix redraws the whole target; a tile plan left over from the program's previous
        // frame must not turn this into a scissored partial draw.
        self.tile_plan.tiles.clear();
        self.tile_plan.runs.clear();
        self.tile_plan.tile = false;
        self.tile_plan.wanted = false;
        // One frame, one rotation of the held capture frames; both scene pictures belong to it.
        self.frames += 1;
        self.yuv_timed_now = 0;
        self.held.swap(0, 1);
        self.held[0].clear();
        self.transition_held.clear();
        if self
            .transition
            .as_ref()
            .is_none_or(|pass| pass.size != size)
        {
            self.transition = Some(TransitionPass::new(&self.device, size));
        }
        let (from_view, to_view) = {
            let pass = self.transition.as_ref()?;
            (pass.from_view.clone(), pass.to_view.clone())
        };
        // Each picture is prepared and drawn before the next is prepared: the compositor's UBO
        // holds one layer set at a time, so a set must be drawn while its parameters are current.
        let from_groups = self.prepare_transition(from);
        self.draw_scratch(&from_groups, &from_view);
        self.scratch.groups = from_groups;
        let to_groups = self.prepare_transition(to);
        self.draw_scratch(&to_groups, &to_view);
        self.scratch.groups = to_groups;
        let (mask_view, mask_uploaded) = {
            let pass = self.transition.as_mut()?;
            pass.set_mask(&self.device, &self.queue, mask)
        };
        if mask_uploaded {
            self.pipe.mask_uploads += 1;
        }
        let overlay_groups = if overlay.is_empty() {
            Vec::new()
        } else {
            self.prepare_transition(overlay)
        };
        self.pending_mix = Some(PendingMix {
            uniform,
            from_view,
            to_view,
            mask_view,
            overlay: overlay_groups,
        });
        self.record(&[], 0, nv12, false);
        self.pending_mix = None;
        // The canvas now holds the mix, not the layer set `last_layers` describes: the next
        // program frame must full-compose, so neither the B3 tile plan nor the B4 prefix may be
        // trusted after a transition.
        self.canvas_fresh = false;
        self.last_layers.clear();
        self.pace_unread(0);
        Some(self.collect(0, buf))
    }

    /// A picture nobody reads back needs no waiting for.
    fn pace_unread(&mut self, slot: usize) {
        if self.slots[slot].expect == 0 {
            self.set_aside(slot);
        }
    }

    /// Lets the card finish `slot`'s picture in its own time; [`Self::settle_late`] keeps count.
    ///
    /// The card can be late with a picture that is little work: busy with a game, or with its queue
    /// held up by a window. Waiting for each one then costs whole frames. Seen on a PC at 50 a
    /// second instead of 60, with the card at 11 % and our own work at 0.3 %.
    fn set_aside(&mut self, slot: usize) {
        let s = &mut self.slots[slot];
        let Some(sub) = s.sub.take() else { return };
        let ts = if s.has_ts { s.ts.take() } else { None };
        if ts.is_some() {
            s.ts = Some(
                self.spare_ts
                    .pop()
                    .unwrap_or_else(|| map_buffer(&self.device, "ts read", PREVIEW_TS_SLOT + 16)),
            );
        }
        self.late.push_back(Late {
            sub,
            ts,
            done: std::mem::take(&mut s.done),
            expect: std::mem::take(&mut s.expect),
            yuv_timed: s.yuv_timed,
            preview_timed: s.preview_timed,
        });
        s.has_ts = false;
    }

    /// Lets go of the late pictures that are finished, and waits only while the card is more than
    /// [`MAX_LATE`] behind. False if it did not finish one within `GPU_WAIT_LIMIT`.
    fn settle_late(&mut self) -> bool {
        while let Some(l) = self.late.front() {
            let limit = if self.late.len() > MAX_LATE {
                GPU_WAIT_LIMIT
            } else {
                std::time::Duration::ZERO
            };
            let finished = wait_done(&self.device, Some(l.sub.clone()), &l.done, l.expect, limit);
            if !finished && limit.is_zero() {
                break;
            }
            let Some(l) = self.late.pop_front() else {
                break;
            };
            if let Some(ts) = l.ts {
                if finished {
                    self.read_times(&ts, l.yuv_timed, l.preview_timed);
                }
                ts.unmap();
                self.spare_ts.push(ts);
            }
            if !finished {
                self.note_stall();
                return false;
            }
            self.stalls = 0;
        }
        true
    }

    /// Draws `groups` into a transition scratch texture (clear, every group, own submit). One
    /// `compose_passes` and the layer draws are counted, like a normal composite.
    fn draw_scratch(&mut self, groups: &[DrawnLayer], view: &wgpu::TextureView) {
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.record_scratch(&mut enc, groups, view);
        self.queue.submit([enc.finish()]);
    }

    fn record_scratch(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        groups: &[DrawnLayer],
        view: &wgpu::TextureView,
    ) {
        self.pipe.compose_passes += 1;
        let mut drawn = 0u64;
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("transition scratch"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut current = (usize::MAX, false);
            for (i, layer) in groups.iter().enumerate() {
                if (layer.blend, layer.invert) != current {
                    pass.set_pipeline(if layer.invert {
                        &self.invert_pipeline
                    } else {
                        &self.pipelines[layer.blend]
                    });
                    current = (layer.blend, layer.invert);
                }
                pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
                drawn += 1;
            }
        }
        self.pipe.layer_draws += drawn;
        self.pipe.compose_draws += 1;
    }

    /// The composite pass of a side render: clear the slot, draw every layer, submit. No prefix
    /// quad (a side render is always a full draw), no tiles, no read-backs. Its GPU time is measured
    /// only while a stats consumer is watching (`timestamps_on`), the same rule the program pass
    /// follows: with collection off the pass records no query, resolve, copy, map or poll.
    ///
    /// With `cells` non-empty the pass is the multiview sheet's instead: the target is loaded (not
    /// cleared), and each cell is drawn inside its own scissor after its own background quad. The
    /// cells the caller did not list keep the pixels they had, which is how a still tile costs
    /// nothing. Its timing goes to [`Self::last_multiview_sheet_gpu_ms`], not the preview's.
    fn record_side_cells(
        &mut self,
        groups: &[DrawnLayer],
        cells: &[([u32; 4], std::ops::Range<usize>)],
        view: &wgpu::TextureView,
    ) {
        let sheet = !cells.is_empty();
        let measure = self.timestamps_on();
        if measure {
            let timing = if sheet {
                &mut self.multiview_sheet_timing
            } else {
                &mut self.side_timing
            };
            if timing.is_none() {
                *timing = Some(SideTiming::new(&self.device, self.timestamp_period));
            }
            if let Some(ms) = timing.as_mut().and_then(SideTiming::take_ms) {
                if sheet {
                    #[cfg(windows)]
                    if let Some(s) = self.multiview_sheet.as_mut() {
                        s.last_ms = Some(ms);
                    }
                } else {
                    self.last_side_gpu_ms = Some(ms);
                }
            }
        }
        if sheet && self.solid_pass.is_none() {
            self.solid_pass = Some(SolidPass::new(&self.device));
        }
        self.pipe.compose_passes += 1;
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mut drawn = 0u64;
        {
            let timing = if sheet {
                self.multiview_sheet_timing.as_ref()
            } else {
                self.side_timing.as_ref()
            };
            let timestamp_writes = timing.map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.queries,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: Some(1),
            });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(if sheet {
                    "multiview sheet"
                } else {
                    "preview composite"
                }),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // A sheet keeps the cells it was not asked to redraw.
                        load: if sheet {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes,
                ..Default::default()
            });
            if sheet {
                for (rect, range) in cells {
                    let [x, y, w, h] = *rect;
                    pass.set_scissor_rect(x, y, w, h);
                    // A cell is repainted from its background: the layers above it are composited
                    // over black exactly as a full side render's clear gives them. A cell whose
                    // layers all draw nothing becomes black rather than keeping an old picture.
                    pass.set_pipeline(&self.solid_pass.as_ref().expect("made above").clear);
                    pass.draw(0..4, 0..1);
                    let mut current = (usize::MAX, false);
                    for i in range.clone() {
                        let Some(layer) = groups.get(i) else { continue };
                        if (layer.blend, layer.invert) != current {
                            pass.set_pipeline(if layer.invert {
                                &self.invert_pipeline
                            } else {
                                &self.pipelines[layer.blend]
                            });
                            current = (layer.blend, layer.invert);
                        }
                        pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                        pass.draw(0..4, 0..1);
                        drawn += 1;
                    }
                    // The pass ends here, so the cell's scissor need not be undone: scissor state
                    // is per render pass and dies with it.
                }
            } else {
                let mut current = (usize::MAX, false);
                for (i, layer) in groups.iter().enumerate() {
                    if (layer.blend, layer.invert) != current {
                        pass.set_pipeline(if layer.invert {
                            &self.invert_pipeline
                        } else {
                            &self.pipelines[layer.blend]
                        });
                        current = (layer.blend, layer.invert);
                    }
                    pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                    pass.draw(0..4, 0..1);
                }
                drawn += groups.len() as u64;
            }
        }
        let timing = if sheet {
            self.multiview_sheet_timing.as_ref()
        } else {
            self.side_timing.as_ref()
        };
        let measured = timing
            .filter(|_| measure)
            .map(|t| (&t.queries, &t.resolve, &t.read));
        if let Some((queries, resolve, read)) = measured {
            enc.resolve_query_set(queries, 0..2, resolve, 0);
            enc.copy_buffer_to_buffer(resolve, 0, read, 0, 16);
        }
        self.pipe.layer_draws += drawn;
        if sheet && self.on_window {
            leave_readable(&mut enc, view.texture());
        }
        let _ = self.queue.submit([enc.finish()]);
        settle(&self.queue);
        let timing = if sheet {
            self.multiview_sheet_timing.as_mut()
        } else {
            self.side_timing.as_mut()
        };
        if let Some(timing) = timing.filter(|_| measure) {
            if !timing.mapped {
                let flag = timing.done.clone();
                timing
                    .read
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |_| {
                        flag.fetch_add(1, Ordering::SeqCst);
                    });
                timing.mapped = true;
            }
            // A poll, not a wait: the timestamp read lands on a later side render.
            let _ = self.device.poll(wgpu::PollType::Poll);
        }
    }

    /// GPU time of the most recent preview side render that could be read (milliseconds).
    pub fn last_side_gpu_ms(&self) -> Option<f32> {
        self.last_side_gpu_ms
    }

    /// Copies the persistent canvas into `dst` (a shared-preview ring slot): one texel copy on the
    /// copy engine, then an empty load pass that leaves the slot's wgpu tracker at `RENDER_TARGET`
    /// — the state the old render-pass blit left it in — so the ring's fence hand-off and the next
    /// compose into that slot take exactly the path they did before.
    ///
    /// The slot is created with `COPY_DST` for this (`shared.rs` says a direct texel copy into a
    /// slot is permitted), and a copy is exact. The render-pass blit it replaces had to *clear* the
    /// slot first and then rewrite every pixel, so this removes one canvas-sized clear plus one
    /// canvas-sized fragment pass per published frame (`AUDIT-RENDER-PIPELINE.md` R2).
    fn blit_canvas_to(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        dst: &wgpu::Texture,
        dst_view: &wgpu::TextureView,
    ) {
        enc.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.canvas(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: dst,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        // The copy leaves wgpu's tracker at `COPY_DEST`, and a simultaneous-access resource decays to
        // COMMON when the GPU finishes. Put the tracker back to RENDER_TARGET with an empty load pass
        // (it touches no pixels), the same idiom `record` uses after copying *out of* a slot, so the
        // next compose into this slot never declares a stale `COPY_DEST` as the barrier's before-state.
        let _restore = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shared slot restore"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }

    /// Redraws every damaged tile of the persistent canvas, bottom-up. Each tile gets the background
    /// (the cached static prefix when B4 has one, else black) and then every layer whose bounds
    /// overlap it, in draw order; the scissor keeps untouched pixels exactly as they were.
    ///
    /// `timestamp` is set only for the frame's main pass (the debug restore pass comes later);
    /// `count` is false for that restore pass so debug work does not inflate `layer_draws`.
    fn draw_damage_tiles(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        tile: &TilePlan,
        groups: &[DrawnLayer],
        draw_prefix: bool,
        timestamp: bool,
        count: bool,
    ) -> u64 {
        if tile.runs.is_empty() {
            return 0;
        }
        if self.solid_pass.is_none() {
            self.solid_pass = Some(SolidPass::new(&self.device));
        }
        let mut drawn = 0u64;
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("damage tiles"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: self.canvas_view(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes: if timestamp {
                    self.main_pass_timestamps()
                } else {
                    None
                },
                ..Default::default()
            });
            for &[x, y, w, h] in &tile.runs {
                pass.set_scissor_rect(x, y, w, h);
                if draw_prefix {
                    if let (Some(target), Some(prefix_pass)) =
                        (&self.prefix_target, &self.prefix_pass)
                    {
                        pass.set_pipeline(&prefix_pass.pipe);
                        pass.set_bind_group(0, &target.bind, &[]);
                        pass.draw(0..4, 0..1);
                        drawn += 1;
                    }
                } else {
                    // The canvas is cleared black before layers are drawn, so a tile without a
                    // cached prefix has to reproduce that background too.
                    pass.set_pipeline(&self.solid_pass.as_ref().expect("made above").clear);
                    pass.draw(0..4, 0..1);
                    drawn += 1;
                }
                let (tx0, ty0) = (x as f32, y as f32);
                let (tx1, ty1) = ((x + w) as f32, (y + h) as f32);
                let mut current = (usize::MAX, false);
                for (i, layer) in groups.iter().enumerate() {
                    let b = &layer.bounds;
                    if b[2] <= tx0 || b[0] >= tx1 || b[3] <= ty0 || b[1] >= ty1 {
                        continue;
                    }
                    if (layer.blend, layer.invert) != current {
                        pass.set_pipeline(if layer.invert {
                            &self.invert_pipeline
                        } else {
                            &self.pipelines[layer.blend]
                        });
                        current = (layer.blend, layer.invert);
                    }
                    pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                    pass.draw(0..4, 0..1);
                    drawn += 1;
                }
            }
        }
        if count {
            self.pipe.layer_draws += drawn;
        }
        drawn
    }

    /// Debug only: wash the damaged tiles in magenta after the canvas has been copied out. The
    /// caller redraws the tiles afterwards, so the tint never persists in the canvas.
    fn tint_damage_tiles(&mut self, enc: &mut wgpu::CommandEncoder, tile: &TilePlan) {
        if tile.runs.is_empty() {
            return;
        }
        if self.solid_pass.is_none() {
            self.solid_pass = Some(SolidPass::new(&self.device));
        }
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("damage tint"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: self.canvas_view(),
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.solid_pass.as_ref().expect("made above").tint);
        for &[x, y, w, h] in &tile.runs {
            pass.set_scissor_rect(x, y, w, h);
            pass.draw(0..4, 0..1);
        }
    }

    /// Waits until `slot`'s submission and its mappings have finished.
    fn drain(&mut self, slot: usize) {
        let s = &mut self.slots[slot];
        if s.sub.is_some() {
            if wait_slot(&self.device, s) {
                self.unmap_slot(slot);
            } else {
                self.abandon(slot);
            }
        }
    }

    /// Gives up on `slot`'s work: the GPU didn't finish in time. Cancels the pending mappings and
    /// forgets their completion count, so a late callback can't be mistaken for the next frame's.
    fn abandon(&mut self, slot: usize) {
        self.note_stall();
        self.unmap_slot(slot);
        let s = &mut self.slots[slot];
        s.sub = None;
        s.expect = 0;
        s.done = Arc::new(AtomicUsize::new(0));
    }

    fn note_stall(&mut self) {
        self.stalls += 1;
        self.stalls_total += 1;
        if self.stalls == 1 || self.stalls.is_multiple_of(20) {
            log::error!(
                "the GPU didn't finish a frame within {} s ({} in a row); the frame is dropped",
                GPU_WAIT_LIMIT.as_secs(),
                self.stalls
            );
        }
    }

    fn unmap_slot(&self, slot: usize) {
        let s = &self.slots[slot];
        if let (true, Some(b)) = (s.has_bgra, &s.bgra) {
            b.unmap();
        }
        if let (true, Some((b, ..))) = (s.has_preview, &s.preview) {
            b.unmap();
        }
        if s.has_ts {
            if let Some(t) = &s.ts {
                t.unmap();
            }
        }
        if let Some((y, uv)) = &s.planes {
            if s.has_nv12 {
                y.unmap();
                uv.unmap();
            }
        }
    }

    /// Reads a finished slot back into frames.
    /// An NV12 buffer of `len` bytes' capacity: one from a frame no longer held, else a new one.
    fn nv12_buffer(&mut self, len: usize) -> Vec<u8> {
        if let Some(i) = self
            .nv12_pool
            .iter()
            .position(|a| Arc::strong_count(a) == 1 && a.capacity() >= len)
        {
            if let Ok(mut v) = Arc::try_unwrap(self.nv12_pool.swap_remove(i)) {
                v.clear();
                return v;
            }
        }
        Vec::with_capacity(len)
    }

    /// What a picture nobody reads back is handed over as.
    fn no_pixels_frame(&self) -> VideoFrame {
        VideoFrame {
            width: self.width,
            height: self.height,
            data: Arc::new(Vec::new()),
            nv12: None,
            nv12_jfif: false,
            gpu: None,
            src_nv12: None,
            changes: None,
        }
    }

    fn collect(&mut self, slot: usize, buf: Vec<u8>) -> VideoFrame {
        let waited = std::time::Instant::now();
        // The late ones came first, so a wait for this one covers them too.
        if self.slots[slot].sub.is_none() && !self.settle_late() {
            self.last_wait_ms = waited.elapsed().as_secs_f32() * 1000.0;
            return self.no_pixels_frame();
        }
        // Wait (a no-op when the GPU is already done) but keep the mappings.
        if self.slots[slot].sub.is_some() && !wait_slot(&self.device, &mut self.slots[slot]) {
            self.last_wait_ms = waited.elapsed().as_secs_f32() * 1000.0;
            self.abandon(slot);
            // A black picture keeps the outputs fed while the GPU is stuck.
            let mut out = buf;
            out.clear();
            out.resize(self.width as usize * self.height as usize * 4, 0);
            return VideoFrame::new(self.width, self.height, out);
        }
        self.last_wait_ms = waited.elapsed().as_secs_f32() * 1000.0;
        if self.slots[slot].expect > 0 {
            self.stalls = 0;
        }
        let (nw, nh) = self.nv12_size();
        let nv12_buf = self.slots[slot].has_nv12.then(|| {
            let full = self.nv12.as_ref().is_some_and(|p| p.full_chroma);
            let (nw, nh) = (nw as usize, nh as usize);
            self.nv12_buffer(if full { nw * nh * 3 } else { nw * nh * 3 / 2 })
        });
        if nv12_buf.is_none() {
            // Nothing wants NV12 any more (the Link stopped, its receiver left): let the spare buffers go.
            self.nv12_pool.clear();
        }
        let s = &self.slots[slot];
        let row = (self.width * 4) as usize;
        let mut out = buf;
        out.clear();
        if s.has_bgra {
            out.reserve(row * self.height as usize);
        }
        if s.has_bgra {
            let Some(readback) = &s.bgra else {
                self.unmap_slot(slot);
                return VideoFrame::new(
                    self.width,
                    self.height,
                    vec![0u8; row * self.height as usize],
                );
            };
            let Ok(data) = readback.slice(..).get_mapped_range() else {
                self.unmap_slot(slot);
                return VideoFrame::new(
                    self.width,
                    self.height,
                    vec![0u8; row * self.height as usize],
                );
            };
            // Appending rows avoids zero-filling the whole frame first; unpadded rows go in one copy.
            if self.padded_row as usize == row {
                out.extend_from_slice(&data[..row * self.height as usize]);
            } else {
                for y in 0..self.height as usize {
                    out.extend_from_slice(&data[y * self.padded_row as usize..][..row]);
                }
            }
        }
        if let (true, Some((b, pw, ph, prow))) = (s.has_preview, &s.preview) {
            if let Ok(m) = b.slice(..).get_mapped_range() {
                let line = *pw as usize * 4;
                let mut rgba = Vec::with_capacity(line * *ph as usize);
                for y in 0..*ph as usize {
                    rgba.extend_from_slice(&m[y * *prow as usize..][..line]);
                }
                self.last_preview = Some((*pw, *ph, rgba));
            }
        }
        // Without the BGRA read-back the frame has no CPU pixels (only NV12, if that was asked for).
        let mut frame = if s.has_bgra {
            VideoFrame::new(self.width, self.height, out)
        } else {
            self.no_pixels_frame()
        };
        let mut handed = None;
        if let (true, Some(n), Some((yb, uvb)), Some(mut v)) =
            (s.has_nv12, &self.nv12, &s.planes, nv12_buf)
        {
            let (w, h) = (n.dst.0 as usize, n.dst.1 as usize);
            if let (Ok(y), Ok(uv)) = (
                yb.slice(..).get_mapped_range(),
                uvb.slice(..).get_mapped_range(),
            ) {
                let copy =
                    |v: &mut Vec<u8>, src: &[u8], stride: usize, bytes: usize, rows: usize| {
                        if stride == bytes {
                            v.extend_from_slice(&src[..bytes * rows]);
                        } else {
                            for r in 0..rows {
                                v.extend_from_slice(&src[r * stride..][..bytes]);
                            }
                        }
                    };
                copy(&mut v, &y, n.y_row as usize, w, h);
                if n.full_chroma {
                    // One Cb/Cr pair per pixel: the full row's worth of interleaved bytes.
                    copy(&mut v, &uv, n.uv_row as usize, w * 2, h);
                } else {
                    copy(&mut v, &uv, n.uv_row as usize, w, h / 2);
                }
                let arc = Arc::new(v);
                handed = Some(arc.clone());
                frame.nv12 = Some(arc);
                frame.nv12_jfif = s.nv12_jfif;
            }
        }
        if let Some(a) = handed {
            if self.nv12_pool.len() >= 6 {
                self.nv12_pool.remove(0);
            }
            self.nv12_pool.push(a);
        }
        let times = if s.has_ts { s.ts.clone() } else { None };
        if let Some(ts) = times {
            let (yuv, preview) = (s.yuv_timed, s.preview_timed);
            self.read_times(&ts, yuv, preview);
        }
        self.unmap_slot(slot);
        frame
    }

    /// Takes the measured times out of a finished picture's mapped buffer.
    fn read_times(&mut self, ts: &wgpu::Buffer, yuv_timed: u32, preview_timed: bool) {
        if !self.timestamp_collection {
            return;
        }
        if let (Some(t), Ok(data)) = (&self.timing, ts.slice(..).get_mapped_range()) {
            self.pipe.timestamp_reads += 1;
            let times = t.read(&data, yuv_timed, self.encoder_timestamps, preview_timed);
            drop(data);
            self.last_gpu_ms = times.pass;
            self.perf_pass_ms = self.last_gpu_ms;
            self.perf_yuv_ms = times.yuv;
            self.perf_total_ms = times.total;
            self.perf_seg_ms = times.segs;
            self.perf_preview_ms = times.preview;
        }
    }
}

/// A readback target: the canvas as BGRA, optionally as NV12 planes, and
/// the pass's timestamps.
struct Slot {
    /// The canvas copied back as BGRA. `None` until the first frame that actually copies one
    /// ([`GpuCompositor::want_bgra`]), so a session with no BGRA consumer allocates no host-visible
    /// read-back memory at all (#25). Dropped with the canvas in `release_canvas`/`reconfigure`.
    bgra: Option<wgpu::Buffer>,
    ts: Option<wgpu::Buffer>,
    /// How many NV12 conversion passes were timed for the frame in this slot (their results follow
    /// the composite pass's in `ts`).
    yuv_timed: u32,
    planes: Option<(wgpu::Buffer, wgpu::Buffer)>,
    /// Mappings finished since the last submit, against how many were asked.
    done: Arc<AtomicUsize>,
    expect: usize,
    has_nv12: bool,
    /// The NV12 in this slot is JPEG's YCbCr.
    nv12_jfif: bool,
    /// The BGRA picture was copied back for this slot (see `GpuCompositor::want_bgra`).
    has_bgra: bool,
    /// This submission's timestamps were resolved and mapped; only then may `collect` read them.
    has_ts: bool,
    /// The preview pass ran in this slot's submission and wrote the preview timestamp pair.
    preview_timed: bool,
    /// Read-back buffer for the preview-sized copy (width, height, padded row), and whether this
    /// slot's submission filled it.
    preview: Option<(wgpu::Buffer, u32, u32, u32)>,
    has_preview: bool,
    sub: Option<wgpu::SubmissionIndex>,
}

/// How long a read-back may wait for the GPU before the frame is given up. A healthy GPU finishes a
/// frame in milliseconds; only a hung driver or a reset device takes this long.
const GPU_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How old a pipelined submission may be before the next composition drops it instead of handing it
/// back.
///
/// At 60 fps a frame is 16.7 ms, so anything older than this spent the gap idle (a paused render
/// loop, a settings change, a stalled capture). Returning that picture would put a stale frame on
/// screen after the pause and its timestamp query would be expired, so the pending frame is
/// discarded and the new one is composed and returned immediately. A quarter second is ~15 frame
/// periods: far above normal jitter, below a perceptible pause.
const PENDING_STALE_AFTER: std::time::Duration = std::time::Duration::from_millis(250);

/// How many pictures that nobody reads back the card may still have to finish, besides the newest,
/// before we wait for it: three in all, 50 ms at 60 a second. No limit would let a card that is
/// really too slow pile up work.
const MAX_LATE: usize = 2;

/// A picture nobody reads back, on its way through the card: what [`Slot`] had of it.
struct Late {
    sub: wgpu::SubmissionIndex,
    ts: Option<wgpu::Buffer>,
    done: Arc<AtomicUsize>,
    expect: usize,
    yuv_timed: u32,
    preview_timed: bool,
}

impl Slot {
    /// Nothing but the measured times comes back from this slot's picture.
    fn reads_no_pixels(&self) -> bool {
        !(self.has_bgra || self.has_preview || self.has_nv12)
    }
}

/// Waits until `s`'s submission and its mappings have finished, keeping the mappings.
/// False if that didn't happen within `GPU_WAIT_LIMIT`.
fn wait_slot(device: &wgpu::Device, s: &mut Slot) -> bool {
    let sub = s.sub.take();
    wait_done(device, sub, &s.done, s.expect, GPU_WAIT_LIMIT)
}

/// Waits at most `limit` (zero: only looks) for a submission and its `expect` mappings.
fn wait_done(
    device: &wgpu::Device,
    sub: Option<wgpu::SubmissionIndex>,
    done: &AtomicUsize,
    expect: usize,
    limit: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + limit;
    if let Some(sub) = sub {
        if let Err(wgpu::PollError::Timeout) = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub),
            timeout: Some(limit),
        }) {
            return false;
        }
    }
    while done.load(Ordering::SeqCst) < expect {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero()
            || device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(left),
                })
                .is_err()
        {
            return done.load(Ordering::SeqCst) >= expect;
        }
    }
    true
}

/// Draws a downscaled RGBA copy of the canvas for the UI preview: each output pixel averages up to
/// 4x4 bilinear samples across its footprint (no shimmer from a big reduction), and the bytes come
/// out in the RGBA order the UI texture wants, so the CPU does nothing but copy rows.
struct PreviewPass {
    w: u32,
    h: u32,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
}

const PREVIEW_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    var o: V;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
@fragment
fn fs(v: V) -> @location(0) vec4<f32> {
    let src_size = vec2<f32>(textureDimensions(src));
    // Output pixel size in source texels, from the screen-space derivative of uv.
    let step = vec2<f32>(dpdx(v.uv.x), dpdy(v.uv.y)) * src_size;
    let n = vec2<i32>(clamp(ceil(abs(step)), vec2<f32>(1.0), vec2<f32>(4.0)));
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            let off = (vec2<f32>(f32(i), f32(j)) + 0.5) / vec2<f32>(n) - 0.5;
            acc += textureSampleLevel(src, samp, v.uv + off * abs(step) / src_size, 0.0);
        }
    }
    let c = acc / f32(n.x * n.y);
    return vec4<f32>(c.rgb, 1.0);
}
"#;

/// The preview pass's pipeline: it depends on the shader, the bindings and the target format — never
/// on the pass's size — so it is built **once** and reused for every preview width (R6 of
/// `AUDIT-RENDER-PIPELINE.md`). The cache is keyed by target format (there is no blend variant).
struct PreviewPipeline {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipe: wgpu::RenderPipeline,
}

impl PreviewPipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("preview"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("preview"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            format,
            layout,
            sampler,
            pipe,
        }
    }
}

/// Whether the preview pass still clears its render target before drawing.
///
/// It does not, and the clear was dead fill: the pass is one 4-vertex triangle strip whose corners
/// are the clip-space corners (`PREVIEW_SHADER`), drawn with no scissor and no viewport override, so
/// every pixel centre of the target is inside one of its two triangles at any target size. At the
/// dock's preview sizes that fill is 0.23 MB (320x180), 0.52 MB (480x270) and 0.92 MB (640x360) per
/// preview frame, all of it overwritten by the quad. This is the same finding as R10's NV12 clear
/// (`the_nv12_encode_overwrites_every_texel_of_both_planes`).
///
/// The default is *off* — no clear — because the coverage is proved unconditionally, not per machine:
/// `the_preview_quad_covers_every_pixel_centre_at_every_size` is pure geometry (no device, always
/// runs) and `the_preview_pass_overwrites_every_texel_at_every_dock_size` proves it on a real adapter
/// with a sentinel fill at the three dock sizes. A named flag rather than a deleted line keeps the
/// old behaviour one edit away, and the `preview_clears` counter makes a re-added clear visible: the
/// only way to read it non-zero is to turn this on or to add a second clear to the pass.
const PREVIEW_CLEAR: bool = false;

/// The preview pass's load op: `Load` unless [`PREVIEW_CLEAR`] asks for the old clear. The **one**
/// place the decision exists, so the counter and the pass cannot disagree.
fn preview_load_op(clear: bool) -> wgpu::LoadOp<wgpu::Color> {
    if clear {
        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
    } else {
        wgpu::LoadOp::Load
    }
}

/// Leaves a picture the window samples in the state for being read.
///
/// The window's wgpu and this one are different versions on the same D3D12 device, and each tracks
/// a texture's state only through its own commands. The window reads the picture and nothing else,
/// so if every frame here ends in the read state, both always believe what is true. Without this
/// the window moved it to "read" while this side still took it for a render target, and drew into
/// it without the barrier back.
fn leave_readable(enc: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
    enc.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::RESOURCE,
        }),
    );
}

/// Draws the frame's preview pass and counts the target's clear when [`preview_load_op`] chose one.
fn draw_preview(
    pipe: &mut PipelineCounters,
    pass: &PreviewPass,
    enc: &mut wgpu::CommandEncoder,
    qs: Option<&wgpu::QuerySet>,
) {
    let load = preview_load_op(PREVIEW_CLEAR);
    if matches!(load, wgpu::LoadOp::Clear(_)) {
        pipe.preview_clears += 1;
    }
    pass.draw(enc, load, qs);
}

impl PreviewPass {
    /// A pass at `w x h` on the shared pipeline: only the texture, its view and the bind group that
    /// samples the canvas are per size.
    fn new(
        device: &wgpu::Device,
        pipeline: &PreviewPipeline,
        target: &wgpu::Texture,
        w: u32,
        h: u32,
    ) -> Self {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: pipeline.format,
            // Sampled by the window when the compositor shares its device, as plain RGBA8 like egui's
            // own textures. `COPY_DST` lets a fill (the coverage tests' sentinel, a debug dump) put a
            // known picture in the target; it costs no memory or GPU time.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview"),
            layout: &pipeline.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &target.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&pipeline.sampler),
                },
            ],
        });
        let view = tex.create_view(&Default::default());
        Self {
            w,
            h,
            tex,
            view,
            pipe: pipeline.pipe.clone(),
            bind,
        }
    }

    /// Copies the drawn preview out to `buf` (the CPU read-back path's half of [`Self::draw`]).
    fn copy_out(&self, enc: &mut wgpu::CommandEncoder, buf: &wgpu::Buffer, row: u32) {
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(self.h),
                },
            },
            wgpu::Extent3d {
                width: self.w,
                height: self.h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Draws the downscaled picture. `load` is [`preview_load_op`]`(PREVIEW_CLEAR)` in production;
    /// the coverage tests drive both load ops through this one function so the old and new paths are
    /// the same code.
    fn draw(
        &self,
        enc: &mut wgpu::CommandEncoder,
        load: wgpu::LoadOp<wgpu::Color>,
        qs: Option<&wgpu::QuerySet>,
    ) {
        let timestamp_writes = qs.map(|qs| wgpu::RenderPassTimestampWrites {
            query_set: qs,
            beginning_of_pass_write_index: Some(PREVIEW_TS_INDEX),
            end_of_pass_write_index: Some(PREVIEW_TS_INDEX + 1),
        });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // The quad is the whole target, so `Load` is exact and the clear was dead
                        // fill; `load` is `Load` unless the flag or a test asks for the old one.
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                timestamp_writes,
                ..Default::default()
            });
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..4, 0..1);
        }
    }
}

/// The window's device, lent to the compositor (see [`share_window_device`]).
#[allow(clippy::type_complexity)]
static WINDOW_DEVICE: std::sync::Mutex<Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)>> =
    std::sync::Mutex::new(None);

/// Lets compositors created from now on draw on the window's own GPU device, as OBS does: the preview
/// is then drawn into a texture the window shows directly, never copied to the CPU. Call before the
/// engine starts. `None` goes back to a device of the compositor's own.
pub fn share_window_device(device: Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)>) {
    *WINDOW_DEVICE.lock().unwrap_or_else(|e| e.into_inner()) = device;
}

fn map_buffer(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    })
}

/// RGB -> NV12 (BT.709, limited range) on the GPU: a full-size luma pass
/// and a half-size chroma pass, whose sample at each 2x2 block's centre
/// averages the block. Reads back 1.5 bytes per pixel and spares the CPU the
/// conversion.
///
/// The passes also scale: they sample the canvas into targets of their own
/// size (`dst`), with the filter in the uniform (P1-1). `Bilinear` is one
/// tap and is what the pass always did at 1:1, so a compositor that asks for
/// nothing new gets exactly the old pixels; `Bicubic`/`Lanczos` run the same
/// kernels the layer scaler uses, still in one pass per plane.
struct Nv12Pass {
    y_tex: wgpu::Texture,
    uv_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    y_pipe: wgpu::RenderPipeline,
    uv_pipe: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    /// Source/target dimensions and the filter, written once per pass (never per frame).
    params: wgpu::Buffer,
    /// Canvas size the pass samples (the source texture's size).
    src: (u32, u32),
    /// NV12 size it writes (the encoder's input size; equals `src` when not scaling).
    dst: (u32, u32),
    filter: Nv12Filter,
    y_row: u32,
    uv_row: u32,
    /// JPEG's YCbCr instead of video's.
    jfif: bool,
    /// JPEG chroma at full resolution (4:4:4) instead of one pair per 2x2 block.
    full_chroma: bool,
}

/// How [`Nv12Pass`] resamples when it scales. The numbers are the shader's mode constants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Nv12Filter {
    /// One bilinear tap: what the pass always did, and what a same-size conversion reduces to.
    #[default]
    Bilinear,
    /// Catmull-Rom, 4 x 4 taps (the layer scaler's `Bicubic`).
    Bicubic,
    /// Lanczos-3, 6 x 6 taps (the layer scaler's `Lanczos`).
    Lanczos,
    /// Nearest texel (the layer scaler's `Point`).
    Point,
    /// Q1's area/box filter: `AREA_TAPS x AREA_TAPS` stratified samples over the source footprint,
    /// so a ratio beyond 2:1 stops under-sampling. Only ever selected beyond 2:1 (`resolved`).
    Area,
}

impl Nv12Filter {
    /// The output-scale filter to use for a setting.
    ///
    /// `Auto` and `Bilinear` keep the single bilinear tap the pass has always used, so an untouched
    /// setting cannot move a pixel. `Area` selects the area/box filter, which `resolved` narrows
    /// back to that tap at 2:1 and below (where the tap already *is* the 2x2 box average).
    const fn of(filter: ferrous_core::ScaleFilter) -> Self {
        match filter {
            ferrous_core::ScaleFilter::Bicubic => Self::Bicubic,
            ferrous_core::ScaleFilter::Lanczos => Self::Lanczos,
            ferrous_core::ScaleFilter::Point => Self::Point,
            ferrous_core::ScaleFilter::Area => Self::Area,
            ferrous_core::ScaleFilter::Auto | ferrous_core::ScaleFilter::Bilinear => Self::Bilinear,
        }
    }

    const fn mode(self) -> f32 {
        match self {
            Self::Bilinear => 0.0,
            Self::Bicubic => 1.0,
            Self::Lanczos => 2.0,
            Self::Point => 3.0,
            Self::Area => 4.0,
        }
    }

    /// A short name for the counters and the one-time log line.
    const fn label(self) -> &'static str {
        match self {
            Self::Bilinear => "bilinear",
            Self::Bicubic => "bicubic",
            Self::Lanczos => "lanczos",
            Self::Point => "point",
            Self::Area => "area",
        }
    }

    /// How many source texels one output texel covers along the wider axis (`src / dst`).
    ///
    /// The axes are compared independently because the `dst` may only be scaled on one of them; the
    /// filter is one choice for both axes, so the larger ratio is what decides.
    fn footprint(src: (u32, u32), dst: (u32, u32)) -> f32 {
        (src.0.max(1) as f32 / dst.0.max(1) as f32).max(src.1.max(1) as f32 / dst.1.max(1) as f32)
    }

    /// Q1's threshold rule, as a pure function: **the area filter is only selected beyond 2:1**
    /// (`footprint > 2`). At exactly 2:1 the single bilinear tap sits at the centre of a 2x2 group
    /// and its four equal bilinear weights *are* that 2x2 box average, so the tap is already the
    /// exact area filter there; at 1:1 it is an exact texel. Beyond 2:1 the tap reads 2x2 of a 3x3
    /// or larger footprint and under-samples, which is what the area mode fixes. Resolving `Area`
    /// to the tap at or below 2:1 is also what makes the two modes bit-identical there.
    fn resolved(self, src: (u32, u32), dst: (u32, u32)) -> Self {
        match self {
            Self::Area if Self::footprint(src, dst) > 2.0 => Self::Area,
            Self::Area => Self::Bilinear,
            other => other,
        }
    }
}

/// The `FERROUS_NV12_SCALE` A/B knob for the output scaler (Q1), read once at construction like
/// `FERROUS_GPU_STATS`: the hot path never looks up the environment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Nv12Scale {
    /// The default (Q1 decision, 2026-12-08): an `Auto`/`Bilinear` setting widens to the area/box
    /// filter beyond 2:1 and resolves back to the single tap at 2:1 and below (where the tap is the
    /// exact 2x2 box average). Bicubic/Lanczos/Point settings are honoured as chosen.
    #[default]
    Area,
    /// `FERROUS_NV12_SCALE=auto` (or `bilinear`/`tap`): the escape hatch — the pre-Q1 mapping, i.e.
    /// the single tap everywhere, byte-identical to the pixels the build produced before Q1.
    Tap,
}

impl Nv12Scale {
    /// `area` selects the new default; `auto`/`bilinear`/`tap` are the escape hatch; unset and
    /// anything unknown are the default. Pure, so the test does not touch the process environment.
    fn from_value(value: Option<&str>) -> Self {
        match value {
            Some(v) if v.eq_ignore_ascii_case("area") => Self::Area,
            Some(v)
                if v.eq_ignore_ascii_case("auto")
                    || v.eq_ignore_ascii_case("bilinear")
                    || v.eq_ignore_ascii_case("tap") =>
            {
                Self::Tap
            }
            _ => Self::default(),
        }
    }

    fn from_env() -> Self {
        Self::from_value(std::env::var("FERROUS_NV12_SCALE").ok().as_deref())
    }
}

/// The output-scale mode one frame resolves to. Pure, so the threshold rule, the default and the
/// escape hatch are all testable without a device.
fn resolve_nv12(
    scale: Nv12Scale,
    setting: ferrous_core::ScaleFilter,
    src: (u32, u32),
    dst: (u32, u32),
) -> Nv12Filter {
    let requested = match scale {
        Nv12Scale::Area => match Nv12Filter::of(setting) {
            // Q1's default: `Auto` (the engine's setting) and an explicit `Bilinear` widen to the
            // area filter; `resolved` narrows it back to the tap at 2:1 and below.
            Nv12Filter::Bilinear => Nv12Filter::Area,
            other => other,
        },
        Nv12Scale::Tap => match Nv12Filter::of(setting) {
            // The pre-Q1 mapping, unchanged: the `Area` setting meant the tap, the rest as chosen.
            Nv12Filter::Area => Nv12Filter::Bilinear,
            other => other,
        },
    };
    requested.resolved(src, dst)
}

/// `src`: source width, height, 1/width, 1/height. `dst`: the same for the target. `mode.x`: the
/// [`Nv12Filter`] constant.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Nv12Params {
    src: [f32; 4],
    dst: [f32; 4],
    mode: [f32; 4],
}

const NV12_SHADER: &str = r#"
struct Scale {
    src: vec4<f32>,   // source width, height, 1/width, 1/height
    dst: vec4<f32>,   // target width, height, 1/width, 1/height
    mode: vec4<f32>,  // x = filter: 0 bilinear, 1 bicubic, 2 lanczos, 3 point
};
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> scale: Scale;

struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    var o: V;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
fn luma(c: vec3<f32>) -> f32 { return KR * c.r + KG * c.g + KB * c.b; }

// Catmull-Rom, the layer scaler's kernel.
fn cubic_w(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1.0) {
        return 1.5 * a * a * a - 2.5 * a * a + 1.0;
    }
    if (a < 2.0) {
        return -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0;
    }
    return 0.0;
}

fn lanczos_w(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1e-5) {
        return 1.0;
    }
    if (a >= 3.0) {
        return 0.0;
    }
    let px = 3.14159265 * x;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

fn source_texel(ip: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(scale.src.xy) - vec2<i32>(1, 1);
    return textureLoad(source, clamp(ip, vec2<i32>(0, 0), last), 0).rgb;
}

// Bicubic (4 x 4) or Lanczos-3 (6 x 6) in source texel space: the target's pixel centre is mapped
// back, so the kernel is centred on the picture, not on the texel grid. The horizontal weights are
// hoisted out of the row loop like the layer scaler's (`kernel_sample`): same weights, same order.
fn kernel_rgb(uv: vec2<f32>, radius: i32, lanczos: bool) -> vec3<f32> {
    let pos = uv * scale.src.xy - vec2<f32>(0.5);
    let base = floor(pos);
    let ib = vec2<i32>(base);
    let f = pos - base;
    var wx: array<f32, 6>;
    for (var k = -radius; k <= radius + 1; k = k + 1) {
        wx[k + 2] = select(cubic_w(f32(k) - f.x), lanczos_w(f32(k) - f.x), lanczos);
    }
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var j = -radius; j <= radius + 1; j = j + 1) {
        let wy = select(cubic_w(f32(j) - f.y), lanczos_w(f32(j) - f.y), lanczos);
        for (var k = -radius; k <= radius + 1; k = k + 1) {
            let w = wy * wx[k + 2];
            let c = source_texel(ib + vec2<i32>(k, j));
            acc = acc + c * w;
            wsum = wsum + w;
        }
    }
    return acc / max(wsum, 1e-5);
}

// Q1's area/box filter. The exact form integrates each output pixel's source footprint with the
// coverage each texel really has, so fractional ratios get symmetric weights and no energy leaks in
// from the neighbouring footprint:
//   - `cover` is the length of texel `k` (of the window that starts `frac` into texel 0) inside the
//     footprint, in texel units;
//   - `area_exact` sums `textureLoad`s with those weights. AREA_MAX_TAPS = 5 covers a footprint of up
//     to 5 source texels per axis (4:1 needs 4 taps, a fractional 4.5:1 needs 5), which is the
//     range the output scaler actually produces (4K -> 720p/540p, 2560 -> 1080p).
//   - beyond 5:1 the taps would not cover the footprint, so `area_grid` takes a 4x4 stratified
//     bilinear sample of it instead (an approximation, still far from the tap's 2x2 of everything).
// The mode is only ever selected beyond 2:1 (`Nv12Filter::resolved`): at 2:1 and below the single tap
// already *is* the exact 2x2 box average, which is what keeps the modes bit-identical there.
const AREA_MAX_TAPS: i32 = 5;
const AREA_TAPS: i32 = 4;
const AREA_TAPSF: f32 = 4.0;

fn cover(frac: f32, step: f32, k: i32) -> f32 {
    let a = max(f32(k) - frac, 0.0);
    let b = min(f32(k) + 1.0 - frac, step);
    return max(b - a, 0.0);
}

fn area_exact(uv: vec2<f32>) -> vec3<f32> {
    let step = scale.src.xy / scale.dst.xy;
    let first = uv * scale.src.xy - 0.5 * step;
    let base = floor(first);
    let frac = first - base;
    let tx0 = i32(base.x);
    let ty0 = i32(base.y);
    let max_x = i32(scale.src.x) - 1;
    let max_y = i32(scale.src.y) - 1;
    var acc = vec3<f32>(0.0);
    for (var j: i32 = 0; j < AREA_MAX_TAPS; j = j + 1) {
        let wy = cover(frac.y, step.y, j);
        if (wy <= 0.0) {
            continue;
        }
        let ty = clamp(ty0 + j, 0, max_y);
        for (var i: i32 = 0; i < AREA_MAX_TAPS; i = i + 1) {
            let wx = cover(frac.x, step.x, i);
            if (wx <= 0.0) {
                continue;
            }
            let tx = clamp(tx0 + i, 0, max_x);
            acc = acc + textureLoad(source, vec2<i32>(tx, ty), 0).rgb * (wx * wy);
        }
    }
    return acc / (step.x * step.y);
}

fn area_grid(uv: vec2<f32>) -> vec3<f32> {
    let step = scale.src.xy / scale.dst.xy;
    let first = uv * scale.src.xy - 0.5 * step;
    let dx = step.x / AREA_TAPSF;
    let dy = step.y / AREA_TAPSF;
    var acc = vec3<f32>(0.0);
    for (var j: i32 = 0; j < AREA_TAPS; j = j + 1) {
        let y = (first.y + (f32(j) + 0.5) * dy) / scale.src.y;
        for (var i: i32 = 0; i < AREA_TAPS; i = i + 1) {
            let x = (first.x + (f32(i) + 0.5) * dx) / scale.src.x;
            acc = acc + textureSample(source, samp, vec2<f32>(x, y)).rgb;
        }
    }
    return acc / (AREA_TAPSF * AREA_TAPSF);
}

fn area_rgb(uv: vec2<f32>) -> vec3<f32> {
    let step = scale.src.xy / scale.dst.xy;
    if (step.x > f32(AREA_MAX_TAPS) || step.y > f32(AREA_MAX_TAPS)) {
        return area_grid(uv);
    }
    return area_exact(uv);
}

// The scene colour under this output pixel, with the selected scale filter. Mode 0 is the single
// bilinear tap the pass always used (exact texels at 1:1), so the default cannot change pixels.
fn sample_rgb(uv: vec2<f32>) -> vec3<f32> {
    switch u32(scale.mode.x + 0.5) {
        case 3u: {
            return source_texel(vec2<i32>(floor(uv * scale.src.xy)));
        }
        case 4u: {
            return area_rgb(uv);
        }
        case 1u: {
            return kernel_rgb(uv, 1, false);
        }
        case 2u: {
            return kernel_rgb(uv, 2, true);
        }
        default: {
            return textureSample(source, samp, uv).rgb;
        }
    }
}

@fragment
fn fs_y(v: V) -> @location(0) vec4<f32> {
    let c = sample_rgb(v.uv);
    return vec4<f32>((YOFF + YSCALE * luma(c)) / 255.0, 0.0, 0.0, 1.0);
}
@fragment
fn fs_uv(v: V) -> @location(0) vec4<f32> {
    let c = sample_rgb(v.uv);
    let y = luma(c);
    let cb = (c.b - y) / CBDIV;
    let cr = (c.r - y) / CRDIV;
    return vec4<f32>((128.0 + CSCALE * cb) / 255.0, (128.0 + CSCALE * cr) / 255.0, 0.0, 1.0);
}
"#;

/// The NV12/JFIF format invariant, in one place: **full-resolution chroma is a JPEG format**. The
/// engine sets `set_nv12_jfif` and `set_nv12_chroma` together (a link's format); a caller that asks
/// for 4:4:4 without JFIF is a bug, and a debug build says so instead of writing a plane nobody can
/// read. Release builds normalise to 4:2:0 (still a valid frame).
fn nv12_chroma_is_jfif(full_chroma: bool, jfif: bool) -> bool {
    debug_assert!(
        !full_chroma || jfif,
        "full-chroma NV12 is a JPEG format: set_nv12_jfif must be on"
    );
    full_chroma && jfif
}

/// The NV12 shader for video (BT.709, limited range) or for JPEG (BT.601, full range: JFIF).
fn nv12_shader(jfif: bool) -> String {
    let (kr, kg, kb, yoff, yscale, cscale, cbdiv, crdiv) = if jfif {
        (0.299, 0.587, 0.114, 0.0, 255.0, 255.0, 1.772, 1.402)
    } else {
        (0.2126, 0.7152, 0.0722, 16.0, 219.0, 224.0, 1.8556, 1.5748)
    };
    let consts = format!(
        "const KR: f32 = {kr:?};\nconst KG: f32 = {kg:?};\nconst KB: f32 = {kb:?};\nconst YOFF: f32 = {yoff:?};\nconst YSCALE: f32 = {yscale:?};\nconst CSCALE: f32 = {cscale:?};\nconst CBDIV: f32 = {cbdiv:?};\nconst CRDIV: f32 = {crdiv:?};\n"
    );
    consts + NV12_SHADER
}

impl Nv12Pass {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        src: (u32, u32),
        dst: (u32, u32),
        jfif: bool,
        full_chroma: bool,
        filter: Nv12Filter,
    ) -> Self {
        // A full-resolution chroma target is only a JPEG format (the video NV12 contract is 4:2:0).
        // Normalise rather than build a plane no consumer can read; `ensure_nv12` asserts the pair
        // for the engine's own calls.
        let full_chroma = nv12_chroma_is_jfif(full_chroma, jfif);
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let (w, h) = dst;
        let tex = |label: &str, w: u32, h: u32, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let y_tex = tex("nv12 y", w, h, wgpu::TextureFormat::R8Unorm);
        let (cw, ch) = if full_chroma { (w, h) } else { (w / 2, h / 2) };
        let uv_tex = tex("nv12 uv", cw, ch, wgpu::TextureFormat::Rg8Unorm);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12"),
            source: wgpu::ShaderSource::Wgsl(nv12_shader(jfif).into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipe = |entry: &str, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("nv12"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nv12 scale"),
            size: std::mem::size_of::<Nv12Params>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        write_nv12_params(queue, &params, src, dst, filter);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nv12"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &target.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        // Q1: one line per (re)built pass, so the log always says which output-scale mode the
        // encoders are being fed. `area` only appears beyond 2:1 (`Nv12Filter::resolved`).
        log::info!(
            "NV12 scale: {}x{} -> {}x{}, {} ({})",
            src.0,
            src.1,
            dst.0,
            dst.1,
            filter.label(),
            if filter == Nv12Filter::Area {
                "Q1 area/box, opt-in"
            } else {
                "auto"
            }
        );
        Self {
            y_view: y_tex.create_view(&Default::default()),
            uv_view: uv_tex.create_view(&Default::default()),
            y_pipe: pipe("fs_y", wgpu::TextureFormat::R8Unorm),
            uv_pipe: pipe("fs_uv", wgpu::TextureFormat::Rg8Unorm),
            y_tex,
            uv_tex,
            bind,
            params,
            src,
            dst,
            filter,
            y_row: w.div_ceil(align) * align,
            // 4:2:0 stores one Cb/Cr pair per 2x2 block (w bytes a row); 4:4:4 stores a pair per
            // pixel (2w bytes a row).
            uv_row: (if full_chroma { w * 2 } else { w }).div_ceil(align) * align,
            jfif,
            full_chroma,
        }
    }

    /// Switches the scale filter without rebuilding the pass (same sizes): one 48-byte write.
    fn set_filter(&mut self, queue: &wgpu::Queue, filter: Nv12Filter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        write_nv12_params(queue, &self.params, self.src, self.dst, filter);
    }

    fn encode(
        &self,
        enc: &mut wgpu::CommandEncoder,
        y_buf: &wgpu::Buffer,
        uv_buf: &wgpu::Buffer,
        w: u32,
        h: u32,
    ) {
        for (pipe, view) in [(&self.y_pipe, &self.y_view), (&self.uv_pipe, &self.uv_view)] {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nv12"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // R10: the 4-vertex quad writes every texel of both planes (no discard, no
                        // scissor, full coverage), so the clear was 3.11 MB of dead fill per
                        // converted frame at 1080p. `Load` is the same idiom the filter pass uses
                        // (`gpufx.rs`, whose comment is the reference); the fill-and-check test
                        // `the_nv12_encode_overwrites_every_texel_of_both_planes` proves no texel is
                        // missed.
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..4, 0..1);
        }
        let copy = |enc: &mut wgpu::CommandEncoder,
                    tex: &wgpu::Texture,
                    buf: &wgpu::Buffer,
                    row: u32,
                    w: u32,
                    h: u32| {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        };
        copy(enc, &self.y_tex, y_buf, self.y_row, w, h);
        // `w` here is the *luma* width: an Rg8 texel is one Cb/Cr pair, so a 4:2:0 chroma plane is
        // half as wide and high as the luma one (a 4:4:4 JPEG plane is full size). `uv_row` already
        // carries the doubled bytes of a 4:4:4 row.
        copy(
            enc,
            &self.uv_tex,
            uv_buf,
            self.uv_row,
            if self.full_chroma { w } else { w / 2 },
            if self.full_chroma { h } else { h / 2 },
        );
    }
}

fn write_nv12_params(
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    src: (u32, u32),
    dst: (u32, u32),
    filter: Nv12Filter,
) {
    let (sw, sh) = (src.0.max(1) as f32, src.1.max(1) as f32);
    let (dw, dh) = (dst.0.max(1) as f32, dst.1.max(1) as f32);
    let params = Nv12Params {
        src: [sw, sh, 1.0 / sw, 1.0 / sh],
        dst: [dw, dh, 1.0 / dw, 1.0 / dh],
        mode: [filter.mode(), 0.0, 0.0, 0.0],
    };
    queue.write_buffer(buffer, 0, bytemuck::bytes_of(&params));
}

impl Renderer {
    /// Composes a scene transition on the GPU: the two scene pictures and one full-canvas mix
    /// into the program target. Returns `None` for the CPU compositor (or a cut), so the engine
    /// keeps its CPU blend.
    ///
    /// This bypasses the memo on purpose: a transition frame is new by definition, and the memo
    /// must not replay the previous blend. The mixed frame is what every consumer of the program
    /// picture sees: outputs, the virtual camera, the shared ring and studio mode's program side.
    #[allow(clippy::too_many_arguments)]
    pub fn compose_transition(
        &mut self,
        from: &[Layer<'_>],
        to: &[Layer<'_>],
        kind: &TransitionKind,
        progress: f32,
        mask: Option<(u32, u32, u64, &[u8])>,
        overlay: &[Layer<'_>],
    ) -> Option<VideoFrame> {
        self.memoized = false;
        self.in_flight = None;
        let g = match &mut self.backend {
            Backend::Gpu(g) => g,
            Backend::Cpu(_) => return None,
        };
        // The same per-frame GPU state `compose_timed` sets; this path calls the compositor
        // directly, so it must not rely on a prior call.
        let (w, h) = g.size();
        g.set_want_bgra(self.bgra);
        g.set_nv12_jfif(self.nv12_jfif);
        g.set_nv12_size(self.nv12_size);
        g.set_nv12_filter(self.nv12_filter);
        g.set_preview_width(self.preview);
        let (buf, _) = if self.bgra {
            self.pool.take((w * h * 4) as usize)
        } else {
            (Vec::new(), false)
        };
        let frame = g.compose_transition(from, to, kind, progress, mask, overlay, buf, self.nv12);
        if let Some(frame) = &frame {
            if !frame.data.is_empty() || frame.nv12.is_some() {
                self.pool.track(frame);
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests;

#[cfg(all(test, windows))]
mod shared_preview_tests;

#[cfg(test)]
mod jfif_full_chroma_tests;
