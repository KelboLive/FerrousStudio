//! GPU compositor (wgpu: Direct3D 12 / Vulkan on Windows).
//!
//! Produces the same image as the CPU [`crate::Compositor`] (bilinear
//! sampling, with area averaging when a layer is shrunk, straight-alpha "over" blending in gamma space) so either can be
//! used interchangeably. Source textures are cached by frame identity, so
//! static sources (images, colors) are uploaded once, not every frame.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use ferrous_core::scene::{TransitionDirection, TransitionKind};
use ferrous_core::{Transform, VideoFrame};

use crate::gpufx::Fx;
#[cfg(windows)]
use crate::shared::SharedCanvasRing;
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
/// Tier (b) of `docs/wip/perf/MULTIVIEW-DESIGN.md` 4.3. The sheet is a single ring at the tile-grid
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineCounters {
    /// Render passes over the canvas (one per `record`, so a pipelined prime counts two submits).
    pub compose_passes: u64,
    /// Full-screen filter passes (`GpuFilter`s run over a layer), one per filter.
    pub filter_passes: u64,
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
    /// Total of the three pools above (encoder slots + NVENC NV12 pool + spare pools); the canvas
    /// and preview targets are not counted (gauge).
    pub vram_bytes: u64,
    /// Canvas size the compositor is composing at this instant (gauge).
    pub compose_width: u32,
    pub compose_height: u32,
}

impl PipelineCounters {
    /// Adds another sample's work into this one and leaves the gauges alone.
    pub fn add_work(&mut self, other: &Self) {
        self.compose_passes += other.compose_passes;
        self.filter_passes += other.filter_passes;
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
        self.vram_bytes = other.vram_bytes;
        self.compose_width = other.compose_width;
        self.compose_height = other.compose_height;
    }

    /// The work done since `before`, with `self`'s gauges. Saturates, so a counter reset (a new
    /// compositor) can't make the difference wrap.
    pub fn since(&self, before: &Self) -> Self {
        Self {
            compose_passes: self.compose_passes.saturating_sub(before.compose_passes),
            filter_passes: self.filter_passes.saturating_sub(before.filter_passes),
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
            "compose {}x{}, compose passes {:.2}, layer draws {:.2}, filter passes {:.2}, nv12 passes {:.2}, source nv12 {:.2}, canvas copies {:.2}, \
             slot copies {:.2} ({} groups, {} consumers, {} conversions, {} dropped, {} direct), repeat copies {:.2}, \
             readbacks {:.2} (bgra {:.2}), ts resolves {:.2}, ts reads {:.2}, vp blits {:.2}, encode submits {:.2}, repeats {:.2}, idle {:.2}, skipped {:.2}, \
             prefix hits {:.2} ({} layers), misses {:.2}, builds {:.2}, \
             damage {:.2} tiles/frame over {} frames ({:.2}% of {} tiles), fallbacks {:.2}, \
             sessions {}, vram {:.0} MB (encoder {:.0} / nv12 {:.0} / spare {:.0})",
            self.compose_width,
            self.compose_height,
            per(self.compose_passes),
            per(self.layer_draws),
            per(self.filter_passes),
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
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("composite"),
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
                blend: Some(wgpu::BlendState {
                    color,
                    alpha: c(F::Zero, F::One, O::Add),
                }),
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
    /// choice, applied to the output). `Auto`, `Bilinear` and `Area` all keep the single bilinear
    /// tap this pass has always used, so the default output is unchanged.
    pub fn set_nv12_filter(&mut self, filter: ferrous_core::ScaleFilter) {
        if self.nv12_filter == filter {
            return;
        }
        self.nv12_filter = filter;
        let kind = Nv12Filter::of(filter);
        if let Some(p) = &mut self.nv12 {
            p.set_filter(&self.queue, kind);
        }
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
            self.shared_rings[target.index()] = Some(TargetRing { ring });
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

    /// Picks and stages the next shared slot of `target` before a submit. Disables that target if
    /// the ring cannot stage its fence operations (for example a non-DX12 queue), so the private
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
                    "shared {} preview: {error:#}; falling back to the private canvas",
                    target.as_str()
                );
                if self.shared_live == Some(target) {
                    self.shared_live = None;
                }
                self.shared_last[target.index()] = None;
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
            return (self.target_view.clone(), None);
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
        (self.target_view.clone(), None)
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
                    config.clone(),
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
                        );
                        self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                            hal_tex, &desc, hal_usage,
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
                config.clone(),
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
            self.poll_encoder_stats();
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
                        texture: &self.target,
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

/// The part of an NV12 picture a layer can show on a canvas of `cw` x `ch`, as (x, y, width, height) in
/// picture pixels, all even, with room for the filter to look past the edge of what is visible. `None`
/// when the layer is rotated, or when most of the picture shows anyway (the whole picture is simpler).
fn nv12_region(l: &Layer<'_>, cw: f32, ch: f32) -> Option<[u32; 4]> {
    let t = &l.transform;
    if t.is_rotated() || !(t.scale_x > 0.0 && t.scale_y > 0.0) {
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
const SPARE_TEXTURES: usize = 8;

/// NV12 conversion passes timed per frame (the rest still run, just unmeasured).
const YUV_TIMED: u32 = 4;
/// Timestamp results for the conversion passes are resolved here (a multiple of the resolve alignment).
const YUV_TS_OFFSET: u64 = 256;

/// Cache keys at or above this are shared GPU textures (the rest are frame buffer addresses).
const SHARED_KEY: usize = 1 << (usize::BITS - 1);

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

/// The precomposed static prefix: the canvas-sized BGRA texture, its sampling bind group and the
/// layer keys it was built from. The texture is opaque (cleared black and composed exactly like the
/// canvas) so drawing it full-screen with a replace blend is bit-identical to drawing its layers.
struct PrefixCache {
    _texture: wgpu::Texture,
    bind: wgpu::BindGroup,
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
            size,
        }
    }

    /// Binds a mask (a luma map or a matte's brightness), or a 1x1 black texture when the kind has
    /// none. Returns the view the mix's bind group samples.
    fn set_mask(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mask: Option<(u32, u32, &[u8])>,
    ) -> wgpu::TextureView {
        match mask {
            Some((w, h, data)) if w > 0 && h > 0 && data.len() >= (w as usize * h as usize) => {
                if self.mask_size != (w, h) {
                    let (texture, view) = mask_texture(device, (w, h));
                    self._mask = texture;
                    self.mask_view = view;
                    self.mask_size = (w, h);
                }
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
                self.mask_view.clone()
            }
            _ => {
                if self.mask_size != (1, 1) {
                    let (texture, view) = mask_texture(device, (1, 1));
                    self._mask = texture;
                    self.mask_view = view;
                    self.mask_size = (1, 1);
                }
                self.mask_view.clone()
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

/// Timestamp queries for a preview target's side render: two queries, one resolve, one read buffer
/// mapped one frame late.
struct SideTiming {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    done: Arc<AtomicUsize>,
    mapped: bool,
    period: f32,
}

impl SideTiming {
    fn new(device: &wgpu::Device, period: f32) -> Self {
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("preview pass time"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview ts resolve"),
            size: 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview ts read"),
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let done = Arc::new(AtomicUsize::new(0));
        Self {
            queries,
            resolve,
            read,
            done,
            mapped: false,
            period,
        }
    }

    /// Reads the previous side frame's timestamps if the GPU finished them. Never waits.
    fn take_ms(&mut self) -> Option<f32> {
        if !self.mapped || self.done.load(Ordering::SeqCst) == 0 {
            return None;
        }
        let mut out = None;
        if let Ok(data) = self.read.slice(..).get_mapped_range() {
            let t0 = u64::from_le_bytes(data[0..8].try_into().unwrap_or_default());
            let t1 = u64::from_le_bytes(data[8..16].try_into().unwrap_or_default());
            out = (t1 > t0).then(|| (t1 - t0) as f32 * self.period / 1_000_000.0);
        }
        self.read.unmap();
        self.mapped = false;
        self.done.store(0, Ordering::SeqCst);
        out
    }
}

pub struct GpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One per blend mode, indexed by `BlendMode as usize`.
    pipelines: Vec<wgpu::RenderPipeline>,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Per-layer parameters, one aligned slot each, rewritten every frame (grows on demand).
    ubo: wgpu::Buffer,
    /// Bind groups of the layers drawn last frame, by texture view, with the frame that used them.
    layer_binds: HashMap<wgpu::TextureView, (wgpu::BindGroup, u64)>,
    ubo_slots: usize,
    ubo_stride: u64,
    target: wgpu::Texture,
    /// Two readback slots: while the CPU reads one, the GPU fills the other.
    slots: Vec<Slot>,
    /// Slot holding a submitted frame that hasn't been read yet.
    pending: Option<usize>,
    /// When that submission was made. A pipeline frame older than `PENDING_STALE_AFTER` is
    /// discarded instead of handed back after an idle gap (see `compose_pipelined`).
    pending_since: Option<std::time::Instant>,
    padded_row: u32,
    nv12: Option<Nv12Pass>,
    width: u32,
    height: u32,
    cache: HashMap<usize, CachedTexture>,
    /// Cache keys the last preview side render used. The side render evicts only its own stale
    /// source textures, never the program's, and returns them to the spare pool for reuse.
    side_used: Vec<usize>,
    /// Shared GPU frames drawn by the last preview side render. Kept apart from the program's
    /// `held` slots so a pane that composes while the program is idle cannot pin frames or release
    /// the program's early.
    side_held: Vec<Arc<ferrous_core::SharedFrame>>,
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
    prefix_pass: Option<PrefixPass>,
    /// Bind group sampling the persistent canvas, for the shared-preview blit.
    target_blit_bind: Option<wgpu::BindGroup>,
    /// B3: what the next `record` should redraw. Filled by `prepare`; consumed by `record`.
    tile_plan: TilePlan,
    /// B3: the canvas texture holds the picture described by `last_layers` (so untouched tiles can
    /// be kept). Cleared whenever a composition draws into the shared ring instead of the canvas.
    canvas_fresh: bool,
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
    software: bool,
    /// Timestamp queries around the compositing pass, when supported.
    timing: Option<(wgpu::QuerySet, wgpu::Buffer, f32)>,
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
    /// Size of the NV12 planes when it differs from the canvas (the encoder's output size); `None`
    /// = the canvas (P1-1). The passes scale the canvas into it with [`Self::nv12_filter`].
    nv12_target: Option<(u32, u32)>,
    /// Filter for that scale (see [`Self::set_nv12_scale`]). `Auto`/`Bilinear` keep the old tap.
    nv12_filter: ferrous_core::ScaleFilter,
    /// Also draw a preview-sized RGBA copy of this width and read only that back (see
    /// `set_preview_width`); the UI preview then needs no full-size BGRA and no CPU downscale.
    preview_width: Option<u32>,
    preview_pass: Option<PreviewPass>,
    /// The preview copy of the frame most recently collected.
    last_preview: Option<(u32, u32, Vec<u8>)>,
    /// On the window's own device: the preview is drawn into a texture the window shows directly,
    /// with no read-back (see [`GpuCompositor::window_preview`]).
    on_window: bool,
    /// Device-loss record, fed by wgpu's lost callback and error handler (M2 stage 1).
    health: std::sync::Arc<crate::health::DeviceHealth>,
    /// Counts preview textures made (a new size makes a new one), so the window knows to re-register.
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
    /// The canvas target's view (made once, not every frame).
    target_view: wgpu::TextureView,
    /// Pipeline work accumulated since the last [`Self::take_pipeline_counters`] call.
    pipe: PipelineCounters,
    /// The last counters handed out (for the read-only [`Self::pipeline_counters`]).
    pipe_last: PipelineCounters,
    /// Everything since startup, for the opt-in GPU stats log.
    pipe_total: PipelineCounters,
    /// `FERROUS_GPU_STATS` read once at startup: the hot path must not look up environment variables.
    gpu_stats_log: bool,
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
            match Self::from_device(&adapter, device, queue, width, height, true) {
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
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("ferrous-compositor"),
                required_features: if timestamps {
                    wgpu::Features::TIMESTAMP_QUERY
                } else {
                    wgpu::Features::empty()
                },
                ..Default::default()
            }))?;
        Self::from_device(&adapter, device, queue, width, height, false)
    }

    /// Builds the compositor on a device that already exists: its own, or the window's (see
    /// [`share_window_device`]), in which case the preview never leaves the GPU.
    fn from_device(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        on_window: bool,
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
        let timing = timestamps.then(|| {
            let qs = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("pass time"),
                ty: wgpu::QueryType::Timestamp,
                count: 2 + 2 * YUV_TIMED,
            });
            let resolve = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ts resolve"),
                size: YUV_TS_OFFSET + 16 * u64::from(YUV_TIMED),
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            (qs, resolve, queue.get_timestamp_period())
        });

        log::info!("GPU compositor: device ready, building pipeline");
        let health = crate::health::install(&device, on_window);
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
        });
        let target_view = target.create_view(&Default::default());
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let slots = (0..2)
            .map(|_| Slot {
                bgra: map_buffer(&device, "readback", (padded_row * height) as u64),
                ts: timing
                    .is_some()
                    .then(|| map_buffer(&device, "ts read", 16 + 16 * u64::from(YUV_TIMED))),
                yuv_timed: 0,
                planes: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_nv12: false,
                nv12_jfif: false,
                has_bgra: false,
                has_ts: false,
                preview: None,
                has_preview: false,
                sub: None,
            })
            .collect();
        log::info!("GPU compositor on {adapter_name}");
        #[cfg(windows)]
        if adapter_is_dx12 {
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
            layout,
            sampler,
            ubo,
            layer_binds: HashMap::new(),
            ubo_slots: 8,
            ubo_stride,
            target,
            slots,
            pending: None,
            pending_since: None,
            padded_row,
            nv12: None,
            width,
            height,
            cache: HashMap::new(),
            side_used: Vec::new(),
            side_held: Vec::new(),
            side_preparing: false,
            sheet_preparing: false,
            sheet_held: Vec::new(),
            sheet_used: Vec::new(),
            shared: HashMap::new(),
            prefix: None,
            prefix_pass: None,
            target_blit_bind: None,
            tile_plan: TilePlan::default(),
            canvas_fresh: false,
            damage_mark: Vec::new(),
            damage_canvas_tiles_gauge: 0,
            solid_pass: None,
            damage_enabled: std::env::var_os("FERROUS_NO_DAMAGE").is_none(),
            damage_debug: std::env::var_os("FERROUS_DAMAGE_DEBUG").is_some(),
            transition_active: false,
            last_layers: Vec::new(),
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
            nv12_target: None,
            nv12_filter: ferrous_core::ScaleFilter::Auto,
            preview_width: None,
            preview_pass: None,
            last_preview: None,
            on_window,
            health,
            preview_generation: 0,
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
            target_view,
            pipe: PipelineCounters::default(),
            pipe_last: PipelineCounters::default(),
            pipe_total: PipelineCounters::default(),
            gpu_stats_log,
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

    /// Timestamp writes for a frame's main pass, or `None` when collection is off.
    fn main_pass_timestamps(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        if !self.timestamps_on() {
            return None;
        }
        self.timing
            .as_ref()
            .map(|(qs, ..)| wgpu::RenderPassTimestampWrites {
                query_set: qs,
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
        let mut out = std::mem::take(&mut self.pipe);
        out.prefix_layers = self.prefix_layers_gauge;
        out.damage_canvas_tiles = self.damage_canvas_tiles_gauge;
        out.compose_width = self.width;
        out.compose_height = self.height;
        out.encoder_sessions = self.encoder_session_count() as u64;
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
        let (encoder, nv12, spare) = self.vram_estimate();
        out.vram_encoder_bytes = encoder;
        out.vram_nv12_bytes = nv12;
        out.vram_spare_bytes = spare;
        // The brief's three pools only (encoder slots + NVENC NV12 pool + spare pools); the canvas
        // and preview targets are not counted.
        out.vram_bytes = encoder + nv12 + spare;
        self.pipe_total.accumulate(&out);
        self.pipe_last = out;
        out
    }

    /// The counters handed out by the last [`Self::take_pipeline_counters`] call.
    pub fn pipeline_counters(&self) -> PipelineCounters {
        self.pipe_last
    }

    /// VRAM estimate for the encoder slots and NV12 rings, the NV12 conversion targets/read-backs,
    /// and the spare texture pools. All three are gauges; the estimate assumes one mip and BGRA8 /
    /// NV12 layouts. GPU filter pool textures and live source textures are not included.
    fn vram_estimate(&self) -> (u64, u64, u64) {
        let canvas = u64::from(self.width) * u64::from(self.height) * 4;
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
            // The two conversion targets: luma (w x h) and interleaved chroma (w/2 x h/2 x 2).
            nv12 += u64::from(p.dst.0) * u64::from(p.dst.1) * 3 / 2;
            // Per read-back slot, the luma and chroma buffers (padded rows).
            nv12 += self.slots.len() as u64
                * (u64::from(p.y_row) * u64::from(p.dst.1)
                    + u64::from(p.uv_row) * u64::from(p.dst.1 / 2));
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
    pub fn reconfigure(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        if width < 2 || height < 2 {
            anyhow::bail!("the compose size must be at least 2x2 ({width}x{height})");
        }
        #[cfg(windows)]
        if !self.encoders.is_empty() {
            anyhow::bail!("the compositor has an in-process encoder attached");
        }
        #[cfg(windows)]
        if self.shared_rings.iter().any(Option::is_some) {
            anyhow::bail!("a shared preview ring is attached");
        }
        // Finish what is in flight before the read-back slots and the canvas disappear.
        self.discard_pending();
        for slot in 0..self.slots.len() {
            self.drain(slot);
        }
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
        });
        let target_view = target.create_view(&Default::default());
        let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let slots = (0..2)
            .map(|_| Slot {
                bgra: map_buffer(
                    &self.device,
                    "readback",
                    u64::from(padded_row) * u64::from(height),
                ),
                ts: self
                    .timing
                    .is_some()
                    .then(|| map_buffer(&self.device, "ts read", 16 + 16 * u64::from(YUV_TIMED))),
                yuv_timed: 0,
                planes: None,
                done: Arc::new(AtomicUsize::new(0)),
                expect: 0,
                has_nv12: false,
                nv12_jfif: false,
                has_bgra: false,
                has_ts: false,
                preview: None,
                has_preview: false,
                sub: None,
            })
            .collect();
        self.target = target;
        self.target_view = target_view;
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
        self.preview_generation += 1;
        self.target_blit_bind = None;
        self.prefix = None;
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
        self.shared_last = [None, None, None];
        #[cfg(windows)]
        {
            self.side_memo = [None, None, None];
        }
        self.shared_live = None;
        self.perf_pass_ms = None;
        self.perf_yuv_ms = None;
        self.yuv_timed_now = 0;
        log::info!("GPU compositor reconfigured to {width}x{height}");
        Ok(())
    }

    pub fn cached_textures(&self) -> usize {
        self.cache.len()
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
            };
            let texture = self.device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_tex,
                &desc,
                wgpu::TextureUses::RESOURCE,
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

    fn texture_for(&mut self, frame: &VideoFrame) -> usize {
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
        let key = Arc::as_ptr(&frame.data) as usize;
        if self
            .cache
            .get(&key)
            .is_some_and(|c| c.size == (frame.width, frame.height))
        {
            return key;
        }
        let size = wgpu::Extent3d {
            width: frame.width,
            height: frame.height,
            depth_or_array_layers: 1,
        };
        let dims = (frame.width, frame.height);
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
        self.cache.insert(
            key,
            CachedTexture {
                _frame: frame.data.clone(),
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
                    Some((qs, ..)) if self.timestamps_on() && self.yuv_timed_now < YUV_TIMED => {
                        Some(wgpu::RenderPassTimestampWrites {
                            query_set: qs,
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
        self.queue.submit([enc.finish()]);
        self.cache.insert(
            key,
            CachedTexture {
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

    /// Composes `layers` and waits for the result (one GPU round trip).
    /// Reads back into `buf`'s allocation (its contents are replaced); with
    /// `nv12`, the frame also carries the GPU-converted NV12 picture.
    pub fn compose_into(&mut self, layers: &[Layer<'_>], buf: Vec<u8>, nv12: bool) -> VideoFrame {
        self.discard_pending();
        let (groups, draw_prefix) = self.prepare(layers);
        self.record(&groups, 0, nv12, draw_prefix);
        self.collect(0, buf)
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
        let (groups, draw_prefix) = self.prepare(layers);
        if let Some(prev) = self.pending.take() {
            let stale = self
                .pending_since
                .is_none_or(|at| at.elapsed() > PENDING_STALE_AFTER);
            if !stale {
                let cur = 1 - prev;
                self.record(&groups, cur, nv12, draw_prefix);
                let frame = self.collect(prev, buf);
                self.pending = Some(cur);
                self.pending_since = Some(std::time::Instant::now());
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
    fn prepare(&mut self, layers: &[Layer<'_>]) -> (Vec<DrawnLayer>, bool) {
        let canvas = self.size();
        let (groups, draw_prefix, _) = self.prepare_mode(layers, false, false, canvas);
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
        let out = self.prepare_mode(layers, true, false, canvas);
        self.side_preparing = false;
        (out.0, out.1)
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
        let (groups, _draw_prefix, index_of) = self.prepare_mode(layers, true, false, canvas);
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
        let (groups, _, _) = self.prepare_mode(layers, true, true, canvas);
        self.transition_preparing = false;
        groups
    }

    fn prepare_mode(
        &mut self,
        layers: &[Layer<'_>],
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
            self.damage_plan(layers, plan)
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
            // Remember this frame for the next prefix decision (it holds the frames, so a freed
            // buffer's address can't be mistaken for the same picture).
            self.last_layers.clear();
            self.last_layers
                .extend(layers.iter().map(PrefixLayerKey::of));
            self.tile_plan = tile;
        }

        // On a hit the prefix layers are not drawn or filtered, but their source textures are kept
        // alive (so a later transform change does not have to upload them again). On a build they
        // are drawn into the cache, ordered after the dynamic layers so the main pass keeps UBO
        // slots 0.. and the offscreen pass uses the tail.
        let order: Vec<usize> = if build {
            (prefix_len..layers.len()).chain(0..prefix_len).collect()
        } else if matches!(plan, PrefixPlan::Hit(_)) {
            (prefix_len..layers.len()).collect()
        } else {
            (0..layers.len()).collect()
        };

        // Layers that would draw nothing (invisible, or entirely outside the canvas) are left out
        // altogether: no upload, no NV12 conversion, no filter passes, no bind group.
        let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
        // Where a layer shows only part of a large NV12 picture, only that part is uploaded and converted
        // (unless the same picture is drawn twice, which would need two different parts of one texture).
        let regions: Vec<Option<[u32; 4]>> = layers
            .iter()
            .map(|l| {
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
            })
            .collect();
        let keys: Vec<Option<usize>> = layers
            .iter()
            .zip(&regions)
            .map(|(l, region)| {
                layer_draws(l, cw, ch).then(|| match (l.frame.src_nv12.as_ref(), region) {
                    (Some(nv12), Some(r)) if l.frame.gpu.is_none() => {
                        self.texture_for_nv12(l.frame, nv12, Some(*r))
                    }
                    _ => self.texture_for(l.frame),
                })
            })
            .collect();
        // Frames no longer in the scene: their textures go to the spare list. Prefix layers count as
        // present even on a hit, so their textures stay for the next invalidation. A side render
        // draws a different scene, so it evicts only the textures *it* used last time (never the
        // program's) and puts them in the spare pool for its own reuse.
        let evict = |cache: &mut HashMap<usize, CachedTexture>,
                     spare: &mut Vec<((u32, u32), wgpu::Texture, wgpu::TextureView)>,
                     spare_yuv: &mut Vec<YuvSet>,
                     stale: &[usize]| {
            for k in stale {
                if let Some(c) = cache.remove(k) {
                    match c.yuv {
                        Some(set) => {
                            if spare_yuv.len() < SPARE_TEXTURES {
                                spare_yuv.push(set);
                            }
                        }
                        None => {
                            if spare.len() < SPARE_TEXTURES {
                                spare.push((c.size, c.texture, c.view));
                            }
                        }
                    }
                }
            }
        };
        if transition {
            // Both scene pictures are prepared every frame of the mix; evicting either one would
            // re-upload both on the next frame. The first program frame after the transition
            // evicts everything the program no longer uses, as usual.
        } else if side {
            let used: Vec<usize> = keys
                .iter()
                .flatten()
                .copied()
                .filter(|k| *k < SHARED_KEY)
                .collect();
            // The sheet has its own set: the pane and the grid draw in the same frame, and sharing
            // one set would evict each other's textures (and re-upload both every frame).
            let previous = if self.sheet_preparing {
                &mut self.sheet_used
            } else {
                &mut self.side_used
            };
            let stale: Vec<usize> = previous
                .iter()
                .copied()
                .filter(|k| !used.contains(k))
                .collect();
            evict(
                &mut self.cache,
                &mut self.spare,
                &mut self.spare_yuv,
                &stale,
            );
            *previous = used;
        } else {
            let gone: Vec<usize> = self
                .cache
                .keys()
                .filter(|k| !keys.contains(&Some(**k)))
                .copied()
                .collect();
            evict(&mut self.cache, &mut self.spare, &mut self.spare_yuv, &gone);
        }

        // Video filters run as passes over each filtered layer's texture, before the composite pass
        // (submitted first, so the queue keeps them in order). Cached prefix layers are not included:
        // their filters were baked into the prefix when it was built.
        let live_luts: Vec<usize> = order
            .iter()
            .flat_map(|&i| layers[i].filters.iter())
            .filter_map(|f| match f {
                crate::filters::GpuFilter::Lut { lut, .. } => Some(Arc::as_ptr(lut) as usize),
                _ => None,
            })
            .collect();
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
        let views: Vec<Option<wgpu::TextureView>> = order
            .iter()
            .map(|&i| {
                let l = &layers[i];
                let src = self.view_for(keys[i]?);
                if l.filters.is_empty() {
                    return Some(src);
                }
                let enc = fx_encoder.get_or_insert_with(|| {
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("fx"),
                        })
                });
                Some(match self.fx.as_mut() {
                    Some(fx) => {
                        // Identity steps are skipped and pointwise chains fuse, so the counter
                        // follows the passes actually drawn, not the number of filters configured.
                        fx.set_fusion(self.fx_fusion);
                        let (view, passes) = fx.run(
                            &self.device,
                            &self.queue,
                            enc,
                            &src,
                            (l.frame.width, l.frame.height),
                            l.filters,
                        );
                        filter_passes += passes;
                        view
                    }
                    None => src,
                })
            })
            .collect();
        self.pipe.filter_passes += filter_passes;
        if let Some(enc) = fx_encoder {
            self.queue.submit([enc.finish()]);
        }

        if order.len() > self.ubo_slots {
            self.ubo_slots = order.len().next_power_of_two();
            self.ubo = params_buffer(&self.device, self.ubo_stride, self.ubo_slots);
            self.layer_binds.clear();
        }
        let stride = self.ubo_stride as usize;
        let mut staged: Vec<u8> = Vec::new();
        let mut bind_groups = Vec::new();
        // The input layer each group was built from, in group order: `bind_groups` skips a layer
        // that would draw nothing, so a caller drawing several regions of one target (the multiview
        // sheet) needs the mapping back.
        let mut group_inputs: Vec<usize> = Vec::new();
        // Layers are ordered dynamic-first for a build; count the ones that actually produced a
        // group so the prefix tail can be split off (some layers draw nothing and have no group).
        let dynamic_layers = if build {
            layers.len() - prefix_len
        } else {
            order.len()
        };
        let mut dynamic_groups = 0usize;
        for (pos, (&i, view)) in order.iter().zip(&views).enumerate() {
            let Some(view) = view else { continue };
            let layer = &layers[i];
            let region = &regions[i];
            let t = &layer.transform;
            let f = layer.frame;
            let [cl, ct, cr, cb] = t.crop;
            let src_w = f.width.saturating_sub(cl + cr);
            let src_h = f.height.saturating_sub(ct + cb);
            // The texture holds a part of the picture: texture coordinates are relative to that part.
            let (ox, oy, tw, th) = match region {
                Some([x, y, w, h]) => (*x as f32, *y as f32, *w as f32, *h as f32),
                None => (0.0, 0.0, f.width as f32, f.height as f32),
            };
            if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0
            {
                continue;
            }
            let (hw, hh) = (
                src_w as f32 * t.scale_x / 2.0,
                src_h as f32 * t.scale_y / 2.0,
            );
            let rotated = t.is_rotated();
            let (c, s) = if rotated { t.rotation_cs() } else { (1.0, 0.0) };
            let params = Params {
                center: [t.x + hw, t.y + hh, hw, hh],
                uv: [
                    (cl as f32 - ox) / tw,
                    (ct as f32 - oy) / th,
                    ((cl + src_w) as f32 - ox) / tw,
                    ((ct + src_h) as f32 - oy) / th,
                ],
                opacity: [
                    t.opacity.clamp(0.0, 1.0),
                    c,
                    s,
                    if rotated { 1.0 } else { 0.0 },
                ],
                canvas: [cw, ch, 0.0, 0.0],
                mode: [t.scale_filter as u8 as f32, t.blend as u8 as f32, 0.0, 0.0],
            };
            staged.resize((bind_groups.len() + 1) * stride, 0);
            let at = bind_groups.len() * stride;
            staged[at..at + std::mem::size_of::<Params>()]
                .copy_from_slice(bytemuck::bytes_of(&params));
            // The bind group depends only on the texture view (the parameters sit at a dynamic
            // offset), so a texture that is drawn again next frame keeps its bind group.
            let (device, layout, ubo, sampler) =
                (&self.device, &self.layout, &self.ubo, &self.sampler);
            let bg = self.layer_binds.entry(view.clone()).or_insert_with(|| {
                (
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("layer"),
                        layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: ubo,
                                    offset: 0,
                                    size: std::num::NonZeroU64::new(
                                        std::mem::size_of::<Params>() as u64
                                    ),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(sampler),
                            },
                        ],
                    }),
                    0,
                )
            });
            bg.1 = frames;
            let bg = bg.0.clone();
            let bounds = layer_bounds(t, f.width, f.height).unwrap_or([
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::INFINITY,
            ]);
            bind_groups.push(DrawnLayer {
                bind: bg,
                blend: t.blend as usize,
                bounds,
            });
            group_inputs.push(i);
            if pos < dynamic_layers {
                dynamic_groups += 1;
            }
        }
        if !staged.is_empty() {
            self.queue.write_buffer(&self.ubo, 0, &staged);
        }
        // Only what this frame drew is kept, so a bind group never holds on to a retired texture.
        self.layer_binds.retain(|_, (_, used)| *used == frames);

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
            let (encoder, nv12, spare) = self.vram_estimate();
            let vram = encoder + nv12 + spare;
            let p = &self.pipe_total;
            #[cfg(windows)]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, fences {}, binds {}, spare {}/{}, encoders {}, preview gen {} | pipe: compose {}, filters {}, nv12 {}, source nv12 {}, canvas copies {}, repeat copies {}, readbacks {}, vp blits {}, encodes {}, repeats {}, idle {}, skipped {} | vram {} MB (encoder {} / nv12 {} / spare {})",
                self.cache.len(),
                self.shared.len(),
                self.fences.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.encoders.len(),
                self.preview_generation,
                p.compose_passes,
                p.filter_passes,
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
            );
            #[cfg(not(windows))]
            log::info!(
                "GPU stats: {frames} frames, cache {}, shared {}, binds {}, spare {}/{}, preview gen {} | pipe: compose {}, filters {}, nv12 {}, source nv12 {}, readbacks {} | vram {} MB (encoder {} / nv12 {} / spare {})",
                self.cache.len(),
                self.shared.len(),
                self.layer_binds.len(),
                self.spare.len(),
                self.spare_yuv.len(),
                self.preview_generation,
                p.compose_passes,
                p.filter_passes,
                p.nv12_passes,
                p.source_nv12_passes,
                p.readbacks,
                vram / (1024 * 1024),
                encoder / (1024 * 1024),
                nv12 / (1024 * 1024),
                spare / (1024 * 1024),
            );
        }

        (bind_groups, draw_prefix, group_inputs)
    }

    /// B3: decides whether this frame can redraw only damaged tiles, and which ones.
    ///
    /// Called before `last_layers` is replaced. A tile compose is allowed only when the previous
    /// canvas is known to match `last_layers`, the frame is not a prefix (re)build, no scene
    /// transition is blending, the layer list is unchanged and every dynamic layer is in the
    /// conservative whitelist. Damage is the union of each changed layer's old and new boxes (plus
    /// the static-prefix blit as the bottom layer), and anything broad falls back to a full compose.
    fn damage_plan(&mut self, layers: &[Layer<'_>], prefix: PrefixPlan) -> TilePlan {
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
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
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("static prefix precompose"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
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
        self.prefix = Some(PrefixCache {
            _texture: texture,
            bind,
            size,
            total_layers,
            layers: layers.iter().map(PrefixLayerKey::of).collect(),
        });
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
        let filter = Nv12Filter::of(self.nv12_filter);
        if let Some(p) = &self.nv12 {
            if p.jfif == self.nv12_jfif && p.src == src && p.dst == dst {
                return true;
            }
            if p.jfif != self.nv12_jfif && p.src == src && p.dst == dst {
                // Other colour formula, same sizes: the slots' buffers stay.
                let pass = Nv12Pass::new(
                    &self.device,
                    &self.queue,
                    &self.target,
                    src,
                    dst,
                    self.nv12_jfif,
                    filter,
                );
                self.nv12 = Some(pass);
                return true;
            }
        }
        let pass = Nv12Pass::new(
            &self.device,
            &self.queue,
            &self.target,
            src,
            dst,
            self.nv12_jfif,
            filter,
        );
        let (y_bytes, uv_bytes) = (
            pass.y_row as u64 * u64::from(dh),
            pass.uv_row as u64 * u64::from(dh / 2),
        );
        for s in &mut self.slots {
            // A target change needs the slot buffers to match; the old read-backs are dropped.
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
            Some(()) => (self.target_view.clone(), None),
            None if compose_to_canvas => (self.target_view.clone(), None),
            None => match (shared_target, shared_slot) {
                (Some(target), Some(slot)) => self.shared_frame_targets(target, slot),
                _ => (self.target_view.clone(), None),
            },
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        let mix = self.pending_mix.take();
        let tint = tile_mode && self.damage_debug && !tile.runs.is_empty();
        if tile_mode {
            self.draw_damage_tiles(&mut enc, &tile, groups, draw_prefix, true, true);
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
                let mut current = usize::MAX;
                for (i, layer) in mix.overlay.iter().enumerate() {
                    if layer.blend != current {
                        rp.set_pipeline(&self.pipelines[layer.blend]);
                        current = layer.blend;
                    }
                    rp.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                    rp.draw(0..4, 0..1);
                    drawn += 1;
                }
            }
            self.pipe.layer_draws += drawn;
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
                if let (Some(cache), Some(prefix_pass)) = (&self.prefix, &self.prefix_pass) {
                    pass.set_pipeline(&prefix_pass.pipe);
                    pass.set_bind_group(0, &cache.bind, &[]);
                    pass.draw(0..4, 0..1);
                    drawn += 1;
                }
            }
            let mut current = usize::MAX;
            for (i, layer) in groups.iter().enumerate() {
                if layer.blend != current {
                    pass.set_pipeline(&self.pipelines[layer.blend]);
                    current = layer.blend;
                }
                pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
            }
            drawn += groups.len() as u64;
            self.pipe.layer_draws += drawn;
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
        if tile_mode || compose_to_canvas {
            // The persistent canvas is the source of the picture. A ring slot rotates, so each slot
            // needs the whole picture: blit it in with one full-screen texel copy (a render pass,
            // because the shared texture is not a COPY_DST and never leaves the render state the
            // ring's fence hand-off expects).
            if let Some(shared) = shared_slot {
                if let Some(slot_view) = shared_target
                    .and_then(|target| self.shared_rings[target.index()].as_ref())
                    .map(|target| target.ring.slot_view(shared).clone())
                {
                    self.blit_canvas_to(&mut enc, &slot_view);
                    self.pipe.canvas_copies += 1;
                }
            }
            self.canvas_fresh = true;
        } else if composed_to_slot {
            // D1-B drew into an encoder slot: the persistent canvas still holds an older picture, so
            // the next tile-mode frame must fall back to a full compose.
            self.canvas_fresh = false;
        } else {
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
                        texture: &self.target,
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
        let bgra = self.want_bgra;
        let s = &self.slots[slot];
        if bgra {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &s.bgra,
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
        if nv12 {
            if let (Some(n), Some((yb, uvb))) = (&self.nv12, &s.planes) {
                let (nw, nh) = n.dst;
                n.encode(&mut enc, yb, uvb, nw, nh);
                // Luma and chroma are two full-screen passes.
                self.pipe.nv12_passes += 2;
            }
        }
        self.preview_drawn = false;
        if let (true, Some((pw, ph))) = (self.on_window, preview) {
            // Drawn where the window reads it: the queue orders this against the window's own drawing.
            if self
                .preview_pass
                .as_ref()
                .is_none_or(|p| (p.w, p.h) != (pw, ph))
            {
                self.preview_pass = Some(PreviewPass::new(&self.device, &self.target, pw, ph));
                self.preview_generation += 1;
            }
            self.preview_pass
                .as_ref()
                .expect("made above")
                .draw(&mut enc);
            self.preview_drawn = true;
        }
        let preview = preview.filter(|_| !self.on_window);
        if let Some((pw, ph)) = preview {
            if self
                .preview_pass
                .as_ref()
                .is_none_or(|p| (p.w, p.h) != (pw, ph))
            {
                self.preview_pass = Some(PreviewPass::new(&self.device, &self.target, pw, ph));
                self.preview_generation += 1;
            }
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
            self.preview_pass
                .as_ref()
                .expect("made above")
                .encode(&mut enc, buf, row);
        }
        if tint {
            // The output has the tint; put the persistent canvas back to the correct picture.
            self.draw_damage_tiles(&mut enc, &tile, groups, draw_prefix, false, false);
        }
        // Timestamp work happens only while a consumer is watching: one resolve + copy per timed
        // pass, then a map in `collect`. With collection off nothing below is recorded.
        let collect_timestamps = self.timestamps_on();
        if collect_timestamps {
            if let (Some((qs, resolve, _)), Some(ts)) = (&self.timing, &self.slots[slot].ts) {
                // A zero-damage tile frame records no pass to timestamp; the query set then still
                // holds the previous composition's sample, which is the closest available reading.
                enc.resolve_query_set(qs, 0..2, resolve, 0);
                enc.copy_buffer_to_buffer(resolve, 0, ts, 0, 16);
                self.pipe.timestamp_resolves += 1;
                let n = self.yuv_timed_now;
                if n > 0 {
                    enc.resolve_query_set(qs, 2..2 + 2 * n, resolve, YUV_TS_OFFSET);
                    enc.copy_buffer_to_buffer(resolve, YUV_TS_OFFSET, ts, 16, u64::from(16 * n));
                    self.pipe.timestamp_resolves += 1;
                }
            }
        }
        self.slots[slot].yuv_timed = if collect_timestamps {
            self.yuv_timed_now
        } else {
            0
        };
        #[cfg(windows)]
        let fed = self.feed_encoders(&mut enc);
        let sub = self.queue.submit([enc.finish()]);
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
            map(&s.bgra);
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
        s.sub = Some(sub);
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
            let published = self.shared_rings[target.index()]
                .as_mut()?
                .ring
                .publish(slot);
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
    /// sampling); `overlay` is the stinger video or a matte's picture half.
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
        mask: Option<(u32, u32, &[u8])>,
        overlay: &[Layer<'_>],
        buf: Vec<u8>,
        nv12: bool,
    ) -> Option<VideoFrame> {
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
        let to_groups = self.prepare_transition(to);
        self.draw_scratch(&to_groups, &to_view);
        let mask_view = {
            let pass = self.transition.as_mut()?;
            pass.set_mask(&self.device, &self.queue, mask)
        };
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
        Some(self.collect(0, buf))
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
            let mut current = usize::MAX;
            for (i, layer) in groups.iter().enumerate() {
                if layer.blend != current {
                    pass.set_pipeline(&self.pipelines[layer.blend]);
                    current = layer.blend;
                }
                pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                pass.draw(0..4, 0..1);
                drawn += 1;
            }
        }
        self.pipe.layer_draws += drawn;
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
                    let mut current = usize::MAX;
                    for i in range.clone() {
                        let Some(layer) = groups.get(i) else { continue };
                        if layer.blend != current {
                            pass.set_pipeline(&self.pipelines[layer.blend]);
                            current = layer.blend;
                        }
                        pass.set_bind_group(0, &layer.bind, &[(i as u64 * self.ubo_stride) as u32]);
                        pass.draw(0..4, 0..1);
                        drawn += 1;
                    }
                    // The pass ends here, so the cell's scissor need not be undone: scissor state
                    // is per render pass and dies with it.
                }
            } else {
                let mut current = usize::MAX;
                for (i, layer) in groups.iter().enumerate() {
                    if layer.blend != current {
                        pass.set_pipeline(&self.pipelines[layer.blend]);
                        current = layer.blend;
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
        let _ = self.queue.submit([enc.finish()]);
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

    /// Copies the persistent canvas into `dst` (a shared-preview ring slot) with one full-screen
    /// texel load per pixel. A render pass rather than `copy_texture_to_texture`: the ring texture
    /// is render-target only, and this keeps its D3D12 tracker in the state the fence hand-off
    /// expects.
    fn blit_canvas_to(&mut self, enc: &mut wgpu::CommandEncoder, dst: &wgpu::TextureView) {
        if self.prefix_pass.is_none() {
            self.prefix_pass = Some(PrefixPass::new(&self.device));
        }
        if self.target_blit_bind.is_none() {
            let layout = &self.prefix_pass.as_ref().expect("made above").layout;
            self.target_blit_bind =
                Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("canvas blit"),
                    layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&self.target_view),
                    }],
                }));
        }
        let pass = self.prefix_pass.as_ref().expect("made above");
        let bind = self.target_blit_bind.as_ref().expect("made above");
        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("canvas blit"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        rp.set_pipeline(&pass.pipe);
        rp.set_bind_group(0, bind, &[]);
        rp.draw(0..4, 0..1);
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
                    view: &self.target_view,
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
                    if let (Some(cache), Some(prefix_pass)) = (&self.prefix, &self.prefix_pass) {
                        pass.set_pipeline(&prefix_pass.pipe);
                        pass.set_bind_group(0, &cache.bind, &[]);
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
                let mut current = usize::MAX;
                for (i, layer) in groups.iter().enumerate() {
                    let b = &layer.bounds;
                    if b[2] <= tx0 || b[0] >= tx1 || b[3] <= ty0 || b[1] >= ty1 {
                        continue;
                    }
                    if layer.blend != current {
                        pass.set_pipeline(&self.pipelines[layer.blend]);
                        current = layer.blend;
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
                view: &self.target_view,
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
        self.stalls += 1;
        self.stalls_total += 1;
        if self.stalls == 1 || self.stalls.is_multiple_of(20) {
            log::error!(
                "the GPU didn't finish a frame within {} s ({} in a row); the frame is dropped",
                GPU_WAIT_LIMIT.as_secs(),
                self.stalls
            );
        }
        self.unmap_slot(slot);
        let s = &mut self.slots[slot];
        s.sub = None;
        s.expect = 0;
        s.done = Arc::new(AtomicUsize::new(0));
    }

    fn unmap_slot(&self, slot: usize) {
        let s = &self.slots[slot];
        if s.has_bgra {
            s.bgra.unmap();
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

    fn collect(&mut self, slot: usize, buf: Vec<u8>) -> VideoFrame {
        // Wait (a no-op when the GPU is already done) but keep the mappings.
        let waited = std::time::Instant::now();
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
        self.stalls = 0;
        let (nw, nh) = self.nv12_size();
        let nv12_buf = self.slots[slot]
            .has_nv12
            .then(|| self.nv12_buffer(nw as usize * nh as usize * 3 / 2));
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
            let Ok(data) = s.bgra.slice(..).get_mapped_range() else {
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
            VideoFrame {
                width: self.width,
                height: self.height,
                data: Arc::new(Vec::new()),
                nv12: None,
                nv12_jfif: false,
                gpu: None,
                src_nv12: None,
            }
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
                let copy = |v: &mut Vec<u8>, src: &[u8], stride: usize, rows: usize| {
                    if stride == w {
                        v.extend_from_slice(&src[..w * rows]);
                    } else {
                        for r in 0..rows {
                            v.extend_from_slice(&src[r * stride..][..w]);
                        }
                    }
                };
                copy(&mut v, &y, n.y_row as usize, h);
                copy(&mut v, &uv, n.uv_row as usize, h / 2);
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
        if s.has_ts && self.timestamp_collection {
            if let Some(ts) = &s.ts {
                if let (Some((_, _, period)), Ok(data)) =
                    (&self.timing, ts.slice(..).get_mapped_range())
                {
                    self.pipe.timestamp_reads += 1;
                    let t0 = u64::from_le_bytes(data[0..8].try_into().unwrap_or_default());
                    let t1 = u64::from_le_bytes(data[8..16].try_into().unwrap_or_default());
                    drop(data);
                    self.last_gpu_ms = (t1 > t0).then(|| (t1 - t0) as f32 * period / 1_000_000.0);
                    self.perf_pass_ms = self.last_gpu_ms;
                    // The conversion passes are only read if the whole buffer is mapped as asked.
                    let n = s.yuv_timed as usize;
                    if n > 0 {
                        if let Ok(data) = ts.slice(..).get_mapped_range() {
                            let mut total = 0u64;
                            for k in 0..n {
                                let at = 16 + 16 * k;
                                let a = u64::from_le_bytes(
                                    data[at..at + 8].try_into().unwrap_or_default(),
                                );
                                let b = u64::from_le_bytes(
                                    data[at + 8..at + 16].try_into().unwrap_or_default(),
                                );
                                total += b.saturating_sub(a);
                            }
                            self.perf_yuv_ms = Some(total as f32 * period / 1_000_000.0);
                        }
                    }
                }
            }
        }
        self.unmap_slot(slot);
        frame
    }
}

/// A readback target: the canvas as BGRA, optionally as NV12 planes, and
/// the pass's timestamps.
struct Slot {
    bgra: wgpu::Buffer,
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

/// Waits until `s`'s submission and its mappings have finished, keeping the mappings.
/// False if that didn't happen within `GPU_WAIT_LIMIT`.
fn wait_slot(device: &wgpu::Device, s: &mut Slot) -> bool {
    let deadline = std::time::Instant::now() + GPU_WAIT_LIMIT;
    if let Some(sub) = s.sub.take() {
        if let Err(wgpu::PollError::Timeout) = device.poll(wgpu::PollType::Wait {
            submission_index: Some(sub),
            timeout: Some(GPU_WAIT_LIMIT),
        }) {
            return false;
        }
    }
    while s.done.load(Ordering::SeqCst) < s.expect {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero()
            || device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(left),
                })
                .is_err()
        {
            return s.done.load(Ordering::SeqCst) >= s.expect;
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

impl PreviewPass {
    fn new(device: &wgpu::Device, target: &wgpu::Texture, w: u32, h: u32) -> Self {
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
            format: wgpu::TextureFormat::Rgba8Unorm,
            // Sampled by the window when the compositor shares its device, as plain RGBA8 like egui's
            // own textures.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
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
                    format: wgpu::TextureFormat::Rgba8Unorm,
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
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview"),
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
            ],
        });
        let view = tex.create_view(&Default::default());
        Self {
            w,
            h,
            tex,
            view,
            pipe,
            bind,
        }
    }

    fn encode(&self, enc: &mut wgpu::CommandEncoder, buf: &wgpu::Buffer, row: u32) {
        self.draw(enc);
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

    fn draw(&self, enc: &mut wgpu::CommandEncoder) {
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("preview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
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
}

impl Nv12Filter {
    /// The output-scale filter to use for a setting.
    ///
    /// Only the filters that ask for more detail leave the default: `Auto`, `Bilinear` and `Area`
    /// keep the single bilinear tap the pass has always used, so an untouched setting cannot move
    /// a pixel. (`Area`'s footprint average is what the CPU converter does; the GPU pass has no
    /// area mode yet, see `ferrous_output::convert`.)
    const fn of(filter: ferrous_core::ScaleFilter) -> Self {
        match filter {
            ferrous_core::ScaleFilter::Bicubic => Self::Bicubic,
            ferrous_core::ScaleFilter::Lanczos => Self::Lanczos,
            ferrous_core::ScaleFilter::Point => Self::Point,
            ferrous_core::ScaleFilter::Auto
            | ferrous_core::ScaleFilter::Bilinear
            | ferrous_core::ScaleFilter::Area => Self::Bilinear,
        }
    }

    const fn mode(self) -> f32 {
        match self {
            Self::Bilinear => 0.0,
            Self::Bicubic => 1.0,
            Self::Lanczos => 2.0,
            Self::Point => 3.0,
        }
    }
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

// The scene colour under this output pixel, with the selected scale filter. Mode 0 is the single
// bilinear tap the pass always used (exact texels at 1:1), so the default cannot change pixels.
fn sample_rgb(uv: vec2<f32>) -> vec3<f32> {
    switch u32(scale.mode.x + 0.5) {
        case 3u: {
            return source_texel(vec2<i32>(floor(uv * scale.src.xy)));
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
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        src: (u32, u32),
        dst: (u32, u32),
        jfif: bool,
        filter: Nv12Filter,
    ) -> Self {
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
            })
        };
        let y_tex = tex("nv12 y", w, h, wgpu::TextureFormat::R8Unorm);
        let uv_tex = tex("nv12 uv", w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm);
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
            uv_row: w.div_ceil(align) * align,
            jfif,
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
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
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
        copy(enc, &self.uv_tex, uv_buf, self.uv_row, w / 2, h / 2);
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
        mask: Option<(u32, u32, &[u8])>,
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
mod tests {
    use super::*;
    use ferrous_core::Transform;

    fn gpu(w: u32, h: u32) -> Option<GpuCompositor> {
        match GpuCompositor::new(w, h) {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("no GPU adapter ({e}); skipping");
                None
            }
        }
    }

    fn scene() -> Vec<VideoFrame> {
        let mut a = vec![0u8; 64 * 48 * 4];
        for (i, px) in a.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 64, i / 64);
            px.copy_from_slice(&[(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]);
        }
        vec![
            VideoFrame::new(64, 48, a),
            VideoFrame::solid(64, 48, [10, 200, 90, 255]),
        ]
    }

    fn layer(f: &VideoFrame) -> Layer<'_> {
        Layer {
            frame: f,
            transform: Transform::default(),
            filters: &[],
        }
    }

    #[test]
    fn gpu_transition_fade_matches_the_cpu_blend() {
        let Some(mut g) = gpu(64, 48) else { return };
        g.set_want_bgra(true);
        let a = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
        let b = VideoFrame::solid(64, 48, [255, 0, 0, 255]);
        let out = g
            .compose_transition(
                &[layer(&a)],
                &[layer(&b)],
                &TransitionKind::Fade,
                0.5,
                None,
                &[],
                Vec::new(),
                false,
            )
            .expect("a fade mixes on the GPU");
        assert_eq!((out.width, out.height), (64, 48));
        let want = crate::transitions::apply(&TransitionKind::Fade, &a, &b, 0.5);
        let worst = out
            .data
            .iter()
            .zip(want.data.iter())
            .map(|(got, expected)| (*got as i32 - *expected as i32).abs())
            .max()
            .unwrap_or(0);
        assert!(
            worst <= 1,
            "the GPU fade differs from the CPU reference by {worst} (AC-1 allows 1)"
        );
        // The picture came back without a second read-back of either scene.
        let counters = g.take_pipeline_counters();
        assert_eq!(counters.readbacks, 1, "one program read-back, not three");
        assert_eq!(
            counters.compose_passes, 3,
            "two scene composes + one mix pass"
        );
    }

    #[test]
    fn a_cut_never_makes_the_mix_pipeline() {
        let Some(mut g) = gpu(64, 48) else { return };
        let a = VideoFrame::solid(64, 48, [0, 0, 0, 255]);
        let b = VideoFrame::solid(64, 48, [255, 255, 255, 255]);
        assert!(g
            .compose_transition(
                &[layer(&a)],
                &[layer(&b)],
                &TransitionKind::Cut,
                0.5,
                None,
                &[],
                Vec::new(),
                false,
            )
            .is_none());
        assert!(
            g.transition.is_none(),
            "a cut allocates no scratch pictures"
        );
    }

    #[test]
    fn nv12_matches_a_reference_conversion() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let out = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        assert_eq!(nv12.len(), 64 * 48 * 3 / 2);
        let bgra = &out.data;
        let mut worst = 0i32;
        for y in 0..48usize {
            for x in 0..64usize {
                let i = (y * 64 + x) * 4;
                let (b, gg, r) = (
                    bgra[i] as f32 / 255.0,
                    bgra[i + 1] as f32 / 255.0,
                    bgra[i + 2] as f32 / 255.0,
                );
                let want = 16.0 + 219.0 * (0.2126 * r + 0.7152 * gg + 0.0722 * b);
                worst = worst.max((nv12[y * 64 + x] as f32 - want).abs().round() as i32);
            }
        }
        assert!(worst <= 2, "luma off by {worst}");
        // Chroma of a 2x2 block: the average colour, converted.
        let (mut cb_worst, mut cr_worst) = (0i32, 0i32);
        for by in 0..24usize {
            for bx in 0..32usize {
                let (mut r, mut gg, mut b) = (0.0, 0.0, 0.0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let i = ((by * 2 + dy) * 64 + bx * 2 + dx) * 4;
                    b += bgra[i] as f32 / 255.0 / 4.0;
                    gg += bgra[i + 1] as f32 / 255.0 / 4.0;
                    r += bgra[i + 2] as f32 / 255.0 / 4.0;
                }
                let y = 0.2126 * r + 0.7152 * gg + 0.0722 * b;
                let (cb, cr) = (
                    128.0 + 224.0 * (b - y) / 1.8556,
                    128.0 + 224.0 * (r - y) / 1.5748,
                );
                let o = 64 * 48 + (by * 32 + bx) * 2;
                cb_worst = cb_worst.max((nv12[o] as f32 - cb).abs().round() as i32);
                cr_worst = cr_worst.max((nv12[o + 1] as f32 - cr).abs().round() as i32);
            }
        }
        assert!(
            cb_worst <= 3 && cr_worst <= 3,
            "chroma off by {cb_worst}/{cr_worst}"
        );
    }

    /// A text-like test picture: bright strokes of `stroke` pixels on a dark gradient, plus a
    /// filled block, so edges, thin detail and flat areas are all present.
    fn text_scene(w: u32, h: u32, stroke: u32) -> VideoFrame {
        text_scene_shifted(w, h, stroke, 0)
    }

    /// [`text_scene`] with the glyph pattern shifted `dx` pixels to the right (wrapping), so a
    /// sequence of frames is not static.
    fn text_scene_shifted(w: u32, h: u32, stroke: u32, dx: u32) -> VideoFrame {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let glyph = |x: u32, y: u32| -> bool {
            let x = (x + dx) % w;
            let (gx, gy) = (x / (8 * stroke), y / (12 * stroke));
            let (l, t) = ((x % (8 * stroke)) / stroke, (y % (12 * stroke)) / stroke);
            // Blocky glyphs: vertical stems, a crossbar and a diagonal, like text at a distance.
            let stem = (l == 0 || l == 6) && t > 0 && t < 10;
            let bar = (t == 1 || t == 9) && l > 0 && l < 7;
            let diag = t == 4 && l > 1 && l < 6;
            (gx + gy) % 3 != 0 && (stem || bar || diag)
        };
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = ((i as u32) % w, (i as u32) / w);
            let base = (30 + (x * 40 / w) + (y * 20 / h)) as u8;
            let (b, g, r) = if glyph(x, y) {
                (255, 255, 250)
            } else if x > w / 2 && y > h * 3 / 4 {
                (40, 90, 200)
            } else {
                (base, base.saturating_add(12), base.saturating_add(24))
            };
            p.copy_from_slice(&[b, g, r, 255]);
        }
        VideoFrame::new(w, h, px)
    }

    fn bgra_luma(p: &[u8]) -> f32 {
        0.2126 * p[2] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[0] as f32
    }

    fn cubic(x: f32) -> f32 {
        let a = x.abs();
        if a < 1.0 {
            1.5 * a * a * a - 2.5 * a * a + 1.0
        } else if a < 2.0 {
            -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0
        } else {
            0.0
        }
    }

    fn lanczos(x: f32) -> f32 {
        let a = x.abs();
        if a < 1e-5 {
            return 1.0;
        }
        if a >= 3.0 {
            return 0.0;
        }
        let px = std::f32::consts::PI * x;
        3.0 * px.sin() * (px / 3.0).sin() / (px * px)
    }

    /// The CPU form of the shader's kernel pass: Catmull-Rom (radius 1) or Lanczos-3 (radius 2),
    /// sampling BGRA with a clamped border, returning the scaled luma in BT.709 limited range
    /// (16..235), as the NV12 pass writes it. `radius == 0` is one bilinear tap (the sampler).
    fn cpu_scale_luma(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, radius: i32) -> Vec<f32> {
        let tap = |ip: (i32, i32)| -> f32 {
            let x = ip.0.clamp(0, sw as i32 - 1) as usize;
            let y = ip.1.clamp(0, sh as i32 - 1) as usize;
            bgra_luma(&src[(y * sw as usize + x) * 4..])
        };
        let wf: fn(f32) -> f32 = if radius == 2 { lanczos } else { cubic };
        let mut out = Vec::with_capacity((dw * dh) as usize);
        for oy in 0..dh {
            for ox in 0..dw {
                let uv = ((ox as f32 + 0.5) / dw as f32, (oy as f32 + 0.5) / dh as f32);
                let pos = (uv.0 * sw as f32 - 0.5, uv.1 * sh as f32 - 0.5);
                if radius == 0 {
                    // One bilinear tap, exactly what the sampler does.
                    let base = (pos.0.floor(), pos.1.floor());
                    let f = (pos.0 - base.0, pos.1 - base.1);
                    let p = |dx: i32, dy: i32| tap((base.0 as i32 + dx, base.1 as i32 + dy));
                    let top = p(0, 0) * (1.0 - f.0) + p(1, 0) * f.0;
                    let bottom = p(0, 1) * (1.0 - f.0) + p(1, 1) * f.0;
                    let luma = top * (1.0 - f.1) + bottom * f.1;
                    out.push((16.0 + 219.0 * luma / 255.0).clamp(0.0, 255.0));
                    continue;
                }
                let base = (pos.0.floor(), pos.1.floor());
                let f = (pos.0 - base.0, pos.1 - base.1);
                let (mut acc, mut wsum) = (0.0, 0.0);
                for j in -radius..=radius + 1 {
                    let wy = wf(j as f32 - f.1);
                    for k in -radius..=radius + 1 {
                        let w = wy * wf(k as f32 - f.0);
                        acc += tap((base.0 as i32 + k, base.1 as i32 + j)) * w;
                        wsum += w;
                    }
                }
                out.push((16.0 + 219.0 * (acc / wsum.max(1e-5)) / 255.0).clamp(0.0, 255.0));
            }
        }
        out
    }

    /// The CPU form of the shader's `kernel_sample`, for a layer stretched to fill a `dw x dh`
    /// canvas: Catmull-Rom (radius 1) or Lanczos-3 (radius 2) over premultiplied BGRA with a
    /// clamped border, the same `acc / wsum` then `acc.rgb / acc.a` steps, blended Normal onto the
    /// cleared (black, opaque) canvas. A3's parity check compares the GPU kernel against this, so it
    /// pins the weights and their order however the loops are arranged.
    fn cpu_kernel_layer(src: &VideoFrame, dw: u32, dh: u32, radius: i32) -> Vec<u8> {
        // Premultiplied like the shader's `vec4(s.rgb * s.a, s.a)`, so `acc / wsum` then
        // `acc.rgb / acc.a` is the same arithmetic in the same order.
        let texel = |ip: (i32, i32)| -> [f32; 4] {
            let x = ip.0.clamp(0, src.width as i32 - 1) as usize;
            let y = ip.1.clamp(0, src.height as i32 - 1) as usize;
            let i = (y * src.width as usize + x) * 4;
            let p = &src.data[i..];
            let (r, g, b) = (
                p[2] as f32 / 255.0,
                p[1] as f32 / 255.0,
                p[0] as f32 / 255.0,
            );
            let a = p[3] as f32 / 255.0;
            [r * a, g * a, b * a, a]
        };
        let wf: fn(f32) -> f32 = if radius == 2 { lanczos } else { cubic };
        let mut out = Vec::with_capacity((dw * dh * 4) as usize);
        for oy in 0..dh {
            for ox in 0..dw {
                let pos = (
                    (ox as f32 + 0.5) / dw as f32 * src.width as f32 - 0.5,
                    (oy as f32 + 0.5) / dh as f32 * src.height as f32 - 0.5,
                );
                let base = (pos.0.floor(), pos.1.floor());
                let f = (pos.0 - base.0, pos.1 - base.1);
                let (mut acc, mut wsum) = ([0.0f32; 4], 0.0f32);
                for j in -radius..=radius + 1 {
                    let wy = wf(j as f32 - f.1);
                    for k in -radius..=radius + 1 {
                        let w = wy * wf(k as f32 - f.0);
                        let s = texel((base.0 as i32 + k, base.1 as i32 + j));
                        for (a, sv) in acc.iter_mut().zip(s) {
                            *a += sv * w;
                        }
                        wsum += w;
                    }
                }
                let wsum = wsum.max(1e-5);
                let a = (acc[3] / wsum).clamp(0.0, 1.0);
                let rgb = if a <= 0.0 {
                    [0.0; 3]
                } else {
                    let d = (acc[3] / wsum).max(1e-5);
                    [
                        (acc[0] / wsum / d).clamp(0.0, 1.0),
                        (acc[1] / wsum / d).clamp(0.0, 1.0),
                        (acc[2] / wsum / d).clamp(0.0, 1.0),
                    ]
                };
                let b = |v: f32| (v * a * 255.0).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[b(rgb[2]), b(rgb[1]), b(rgb[0]), 255]);
            }
        }
        out
    }

    /// Global SSIM of two luma planes (the same form as the P0-6 parity test in `lib.rs`).
    fn ssim(a: &[f32], b: &[f32]) -> f64 {
        let n = a.len() as f64;
        let ma = a.iter().map(|x| *x as f64).sum::<f64>() / n;
        let mb = b.iter().map(|x| *x as f64).sum::<f64>() / n;
        let (mut va, mut vb, mut cov) = (0.0, 0.0, 0.0);
        for (x, y) in a.iter().zip(b) {
            let (dx, dy) = (*x as f64 - ma, *y as f64 - mb);
            va += dx * dx;
            vb += dy * dy;
            cov += dx * dy;
        }
        let (va, vb, cov) = (va / n, vb / n, cov / n);
        let c1 = (0.01 * 255.0f64).powi(2);
        let c2 = (0.03 * 255.0f64).powi(2);
        ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2))
    }

    /// The filter setting never changes the default pixels: the pass at the canvas size is exactly
    /// what it was before the scale uniforms existed (one bilinear tap at texel centres).
    #[test]
    fn nv12_default_output_is_unchanged_by_the_scale_uniforms() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let plain = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        let plain = plain.nv12.expect("nv12 requested");
        // Asking for an explicit canvas-sized target in the default filter must be byte-identical.
        g.set_nv12_size(Some((64, 48)));
        g.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
        let targeted = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        let targeted = targeted.nv12.expect("nv12 requested");
        assert_eq!(plain, targeted, "the default path moved a pixel");
        g.set_nv12_filter(ferrous_core::ScaleFilter::Bilinear);
        let bilinear = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        assert_eq!(plain, bilinear.nv12.expect("nv12 requested"));
        g.set_nv12_size(None);
        let restored = g.compose_into(&[layer(&frames[0])], Vec::new(), true);
        assert_eq!(plain, restored.nv12.expect("nv12 requested"));
    }

    /// P1-1: the fused bicubic scale converts and scales in the same Y/UV passes; its luma is the
    /// reference kernel's, and it is not the bilinear tap.
    #[test]
    fn nv12_bicubic_matches_a_reference_conversion() {
        let (cw, ch) = (128u32, 72u32);
        let (ow, oh) = (64u32, 36u32);
        let Some(mut g) = gpu(cw, ch) else { return };
        let src = text_scene(cw, ch, 2);
        g.set_want_bgra(false);
        g.set_nv12_size(Some((ow, oh)));
        g.set_nv12_filter(ferrous_core::ScaleFilter::Bicubic);
        let out = g.compose_into(&[layer(&src)], Vec::new(), true);
        assert!(out.data.is_empty(), "no BGRA was asked for");
        let nv12 = out.nv12.expect("nv12 requested");
        let got = &nv12[..(ow * oh) as usize];
        let want = cpu_scale_luma(&src.data, cw, ch, ow, oh, 1);
        let worst = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as f32 - b).abs())
            .fold(0.0f32, f32::max);
        let mean = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as f32 - b).abs())
            .sum::<f32>()
            / got.len() as f32;
        eprintln!("bicubic luma vs reference: mean {mean:.3}/255 worst {worst:.1}/255");
        assert!(
            mean <= 1.0 && worst <= 4.0,
            "mean {mean:.3} worst {worst:.1}"
        );
        // And it is the kernel, not the bilinear tap: a quarter of the pixels differ clearly.
        g.set_nv12_filter(ferrous_core::ScaleFilter::Bilinear);
        let out = g.compose_into(&[layer(&src)], Vec::new(), true);
        let nv12 = out.nv12.expect("nv12 requested");
        let differ = got
            .iter()
            .zip(&nv12[..(ow * oh) as usize])
            .filter(|(a, b)| (**a as i32 - **b as i32).abs() > 2)
            .count();
        assert!(
            differ > (ow * oh / 4) as usize,
            "bicubic and bilinear differ on only {differ} pixels"
        );
    }

    /// A2: the vertical target takes the fused pass with the program's shape — one compose plus the
    /// two NV12 passes at the output size and one picture read-back, no BGRA — and the default
    /// (BGRA) path is untouched. The luma is the reference conversion of the very picture the old
    /// path read back, so a vertical FFmpeg output converts nothing.
    #[test]
    fn the_vertical_target_can_take_the_fused_nv12_pass() {
        let (vw, vh) = (108u32, 192u32);
        let (ow, oh) = (54u32, 96u32);
        let Some(mut g) = gpu(vw, vh) else { return };
        let src = text_scene(vw, vh, 1);
        // The old vertical path: the canvas as BGRA, no NV12 (what an FFmpeg output used to get).
        let plain = g.compose_into(&[layer(&src)], Vec::new(), false);
        assert_eq!(plain.data.len(), (vw * vh * 4) as usize);
        assert!(plain.nv12.is_none(), "no fused pass on the default path");
        // The vertical block's wiring for an output served at `ow x oh` (A2).
        let _ = g.take_pipeline_counters(); // count this frame only
        g.set_want_bgra(false);
        g.set_nv12_size(Some((ow, oh)));
        g.set_nv12_filter(ferrous_core::ScaleFilter::Auto);
        let out = g.compose_into(&[layer(&src)], Vec::new(), true);
        let after = g.take_pipeline_counters();
        assert!(
            out.data.is_empty(),
            "a fused vertical frame carries no BGRA read-back"
        );
        assert_eq!(
            (out.width, out.height),
            (vw, vh),
            "the frame still names the vertical canvas"
        );
        let nv12 = out.nv12.expect("the fused NV12 pass ran");
        assert_eq!(nv12.len(), (ow * oh * 3 / 2) as usize);
        assert_eq!(
            after.nv12_passes, 2,
            "one luma and one chroma pass, not three"
        );
        assert_eq!(after.bgra_readbacks, 0, "no BGRA read-back");
        assert_eq!(
            after.readbacks, 1,
            "the plane pair is one picture read-back"
        );
        assert_eq!(after.compose_passes, 1, "the fused pass adds no compose");
        // Byte compatibility: the fused luma is the reference conversion of the canvas the old
        // path handed over (`cpu_scale_luma`'s radius 0 is the single bilinear tap).
        let want = cpu_scale_luma(&plain.data, vw, vh, ow, oh, 0);
        let got = &nv12[..(ow * oh) as usize];
        let worst = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as f32 - b).abs())
            .fold(0.0f32, f32::max);
        let mean = got
            .iter()
            .zip(&want)
            .map(|(a, b)| (*a as f32 - b).abs())
            .sum::<f32>()
            / got.len() as f32;
        assert!(
            mean <= 1.0 && worst <= 4.0,
            "fused vertical luma: mean {mean:.3} worst {worst:.1}"
        );
    }

    /// P1-1's quality claim, on the text/detail picture: the fused bicubic scale is closer to a
    /// high-quality (Lanczos-3) downscale than the single bilinear tap is.
    #[test]
    fn nv12_bicubic_is_closer_to_a_quality_downscale_than_bilinear() {
        let (cw, ch) = (512u32, 288u32);
        let (ow, oh) = (256u32, 144u32);
        let Some(mut g) = gpu(cw, ch) else { return };
        let src = text_scene(cw, ch, 2);
        g.set_want_bgra(false);
        g.set_nv12_size(Some((ow, oh)));
        let mut y = |filter| {
            g.set_nv12_filter(filter);
            let out = g.compose_into(&[layer(&src)], Vec::new(), true);
            let nv12 = out.nv12.expect("nv12 requested");
            nv12[..(ow * oh) as usize]
                .iter()
                .map(|v| *v as f32)
                .collect::<Vec<f32>>()
        };
        let bilinear = y(ferrous_core::ScaleFilter::Bilinear);
        let bicubic = y(ferrous_core::ScaleFilter::Bicubic);
        let reference = cpu_scale_luma(&src.data, cw, ch, ow, oh, 2);
        let (sb, sc) = (ssim(&bilinear, &reference), ssim(&bicubic, &reference));
        eprintln!(
            "SSIM vs Lanczos-3 downscale ({}x{} -> {}x{} text scene): bilinear {sb:.5}, bicubic {sc:.5}",
            cw, ch, ow, oh
        );
        assert!(sc >= sb, "bicubic {sc:.5} < bilinear {sb:.5}");
    }

    /// Not run by default: the pass-level cost of the fused scale (`cargo test -p ferrous-render
    /// nv12_scale_bench -- --ignored --nocapture`). Wall time includes the NV12 read-back, which
    /// waits for the pass, so the number is GPU-bound.
    #[test]
    #[ignore]
    fn nv12_scale_bench() {
        let frames = 200;
        for (label, size, filter) in [
            (
                "4K -> 4K  bilinear",
                None,
                ferrous_core::ScaleFilter::Bilinear,
            ),
            (
                "4K -> 1080p bilinear",
                Some((1920, 1080)),
                ferrous_core::ScaleFilter::Bilinear,
            ),
            (
                "4K -> 1080p bicubic",
                Some((1920, 1080)),
                ferrous_core::ScaleFilter::Bicubic,
            ),
            (
                "4K -> 1080p lanczos",
                Some((1920, 1080)),
                ferrous_core::ScaleFilter::Lanczos,
            ),
        ] {
            let Some(mut g) = gpu(3840, 2160) else { return };
            let src = text_scene(3840, 2160, 4);
            g.set_want_bgra(false);
            g.set_nv12_size(size);
            g.set_nv12_filter(filter);
            // Warm up (pipelines, textures).
            for _ in 0..10 {
                let _ = g.compose_into(&[layer(&src)], Vec::new(), true);
            }
            let t = std::time::Instant::now();
            for _ in 0..frames {
                let out = g.compose_into(&[layer(&src)], Vec::new(), true);
                assert!(out.nv12.is_some());
            }
            eprintln!(
                "{label}: {:.3} ms/frame",
                t.elapsed().as_secs_f64() * 1000.0 / frames as f64
            );
        }
    }

    /// Not run by default: writes the material for the SSIM/visual check
    /// (`cargo test -p ferrous-render --release nv12_scale_dump -- --ignored --nocapture`):
    /// 30 moving text/detail frames of 1080p canvas -> 540p NV12 with bilinear and bicubic, the
    /// Y planes as raw grey and one frame each as PNG, plus the Lanczos-3 reference Y planes.
    #[test]
    #[ignore]
    fn nv12_scale_dump() {
        let (cw, ch) = (1920u32, 1080u32);
        let (ow, oh) = (960u32, 540u32);
        let frames = 30u32;
        let Some(mut g) = gpu(cw, ch) else { return };
        let dir = std::env::temp_dir().join("ferrous-nv12-scale");
        let _ = std::fs::create_dir_all(&dir);
        g.set_want_bgra(false);
        g.set_nv12_size(Some((ow, oh)));
        let mut reference = Vec::new();
        for (name, filter) in [
            ("bilinear", ferrous_core::ScaleFilter::Bilinear),
            ("bicubic", ferrous_core::ScaleFilter::Bicubic),
        ] {
            g.set_nv12_filter(filter);
            let mut luma = Vec::new();
            for k in 0..frames {
                let src = text_scene_shifted(cw, ch, 4, k * 7);
                let out = g.compose_into(&[layer(&src)], Vec::new(), true);
                let nv12 = out.nv12.expect("nv12 requested");
                let y = &nv12[..(ow * oh) as usize];
                luma.extend_from_slice(y);
                if k == 0 {
                    let path = dir.join(format!("{name}.png"));
                    image::GrayImage::from_raw(ow, oh, y.to_vec())
                        .expect("grey frame")
                        .save(&path)
                        .expect("png");
                    eprintln!("wrote {}", path.display());
                }
                if name == "bicubic" {
                    reference.extend(cpu_scale_luma(&src.data, cw, ch, ow, oh, 2));
                }
            }
            let path = dir.join(format!("{name}_y.raw"));
            std::fs::write(&path, &luma).expect("raw luma");
            eprintln!("wrote {} ({} bytes)", path.display(), luma.len());
        }
        let refs: Vec<u8> = reference
            .iter()
            .map(|v| v.round().clamp(0.0, 255.0) as u8)
            .collect();
        let path = dir.join("reference_y.raw");
        std::fs::write(&path, &refs).expect("raw reference");
        eprintln!("wrote {} ({} bytes)", path.display(), refs.len());
    }

    #[test]
    fn pipelined_frames_arrive_one_call_late_and_in_order() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        // First call primes the pipeline and returns its own picture.
        let (f0, current) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
        assert!(current);
        assert_eq!(&f0.data[..4], &frames[0].data[..4]);
        // Then each call returns the previous call's picture.
        let (f1, current) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
        assert!(!current);
        assert_eq!(&f1.data[..4], &frames[0].data[..4], "still the first scene");
        let (f2, _) = g.compose_pipelined(&[layer(&frames[1])], Vec::new(), false);
        assert_eq!(
            &f2.data[..4],
            &[10, 200, 90, 255],
            "the second scene arrives a call later"
        );
        // Leaving the pipeline gives a synchronous, current result again.
        let f3 = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
        assert_eq!(&f3.data[..4], &frames[0].data[..4]);
    }

    #[test]
    fn pipelined_and_synchronous_output_agree() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let sync = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
        g.discard_pending();
        let (piped, _) = g.compose_pipelined(&[layer(&frames[0])], Vec::new(), false);
        assert_eq!(sync.data, piped.data);
    }

    #[test]
    fn pipeline_counters_count_passes_and_readbacks() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let filter = crate::filters::GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        let filtered = [Layer {
            frame: &frames[0],
            transform: Transform::default(),
            filters: std::slice::from_ref(&filter),
        }];
        let _ = g.compose(&filtered);
        let c = g.take_pipeline_counters();
        assert_eq!(c.compose_passes, 1, "one canvas render pass");
        assert_eq!(c.filter_passes, 1, "one filter pass");
        assert!(c.readbacks >= 1, "the BGRA picture is read back");
        assert_eq!(c.encoder_sessions, 0, "no encoder attached");
        assert_eq!(c.vram_bytes, 0, "no encoder slots, NV12 pool or spares yet");
        assert_eq!(c.canvas_copies, 0, "no encoder slot to copy into");

        // Counters reset per take, so a plain frame reports no filter work.
        let plain = [layer(&frames[1])];
        let _ = g.compose(&plain);
        let c = g.take_pipeline_counters();
        assert_eq!(c.compose_passes, 1);
        assert_eq!(c.filter_passes, 0);
    }

    #[test]
    fn timestamp_collection_is_off_by_default_and_counts_nothing() {
        let Some(mut g) = gpu(64, 48) else { return };
        // Off means off even if the developer's shell exported FERROUS_GPU_STATS.
        g.set_timestamp_collection(false);
        assert!(!g.timestamp_collection());
        // Force a full compose every time: a still scene would reuse tiles and record no pass to
        // time on the second composition.
        g.damage_enabled = false;
        g.prefix_enabled = false;
        let frame = VideoFrame::solid(64, 48, [10, 20, 30, 255]);
        let _ = g.compose(&[layer(&frame)]);
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.timestamp_resolves, 0,
            "no query resolve when nobody watches"
        );
        assert_eq!(c.timestamp_reads, 0, "no timing buffer map/read either");
        assert_eq!(g.last_gpu_ms(), None, "no number is fabricated");
        assert_eq!(g.take_perf_ms(), (None, None));

        if g.timing.is_none() {
            eprintln!("adapter has no timestamp queries; the off case is all that can run");
            return;
        }
        g.set_timestamp_collection(true);
        assert!(g.timestamp_collection());
        let _ = g.compose(&[layer(&frame)]);
        let c = g.take_pipeline_counters();
        assert_eq!(c.timestamp_resolves, 1, "one resolve per composition");
        assert_eq!(c.timestamp_reads, 1, "the timing buffer is read back once");
        let ms = g.last_gpu_ms().expect("a pass time while collecting");
        assert!((0.0..1000.0).contains(&ms), "sane pass time: {ms}");
        assert_eq!(
            g.take_perf_ms().0,
            Some(ms),
            "the perf log gets the same value"
        );

        // Turning the consumer off drops the reading and the timestamp work with it.
        g.set_timestamp_collection(false);
        assert_eq!(g.last_gpu_ms(), None);
        let _ = g.compose(&[layer(&frame)]);
        let c = g.take_pipeline_counters();
        assert_eq!(c.timestamp_resolves, 0);
        assert_eq!(c.timestamp_reads, 0);
    }

    /// P1-4: a pending frame older than `PENDING_STALE_AFTER` is dropped, so the first frame after
    /// an idle pause is the new picture, not the one that was in flight before the pause. Normal
    /// pacing (one frame of latency) is untouched.
    #[test]
    fn a_long_idle_drops_the_pending_frame() {
        let Some(mut g) = gpu(64, 48) else { return };
        let red = VideoFrame::solid(64, 48, [0, 0, 255, 255]);
        let green = VideoFrame::solid(64, 48, [0, 255, 0, 255]);
        let (first, current) = g.compose_pipelined(&[layer(&red)], Vec::new(), false);
        assert!(current, "the prime returns its own frame");
        assert_eq!(&first.data[..4], &[0, 0, 255, 255]);
        let (second, current) = g.compose_pipelined(&[layer(&green)], Vec::new(), false);
        assert!(!current);
        assert_eq!(&second.data[..4], &[0, 0, 255, 255], "one frame behind");

        // Pretend the render loop sat idle past the threshold (no composition for ~1.25 s).
        g.pending_since = Some(
            std::time::Instant::now() - PENDING_STALE_AFTER - std::time::Duration::from_secs(1),
        );
        let (fresh, current) = g.compose_pipelined(&[layer(&green)], Vec::new(), false);
        assert!(current, "the first frame after the idle is the fresh one");
        assert_eq!(
            &fresh.data[..4],
            &[0, 255, 0, 255],
            "not the pre-pause picture"
        );
        assert_eq!(
            g.pending_since.map(|at| at.elapsed() < PENDING_STALE_AFTER),
            Some(true),
            "the new pipeline is freshly stamped"
        );

        // Normal pacing resumes: the next call is one frame behind again.
        let (next, current) = g.compose_pipelined(&[layer(&red)], Vec::new(), false);
        assert!(!current);
        assert_eq!(&next.data[..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn pipeline_counter_since_ignores_history_and_keeps_gauges() {
        let before = PipelineCounters {
            compose_passes: 3,
            canvas_copies: 2,
            ..Default::default()
        };
        let after = PipelineCounters {
            compose_passes: 5,
            canvas_copies: 2,
            encoder_sessions: 1,
            vram_bytes: 4096,
            ..before
        };
        let d = after.since(&before);
        assert_eq!(d.compose_passes, 2);
        assert_eq!(d.canvas_copies, 0);
        assert_eq!(d.encoder_sessions, 1);
        assert_eq!(d.vram_bytes, 4096);

        // Summing work leaves the gauges from the compositor that owns them.
        let mut total = after;
        total.add_work(&PipelineCounters::default());
        assert_eq!(total.vram_bytes, 4096);
        assert_eq!(total.encoder_sessions, 1);
        assert_eq!(total.compose_passes, 5);
    }

    /// Shrinking must average the source, not skip over it: 1-pixel white lines every 4th pixel,
    /// drawn at a quarter size, should come out as about 25% grey (bilinear alone lands between the
    /// lines and gives black).
    #[test]
    fn downscaling_averages_instead_of_skipping_pixels() {
        let Some(mut g) = gpu(64, 64) else { return };
        let mut src = vec![0u8; 256 * 256 * 4];
        for (i, px) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = if (i % 256) % 4 == 0 { 255 } else { 0 };
            px.copy_from_slice(&[v, v, v, 255]);
        }
        let f = VideoFrame::new(256, 256, src);
        let tf = Transform {
            scale_x: 0.25,
            scale_y: 0.25,
            ..Transform::default()
        };
        let out = g.compose_into(
            &[Layer {
                frame: &f,
                transform: tf,
                filters: &[],
            }],
            Vec::new(),
            false,
        );
        let inner: Vec<u8> = out
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(i, _)| (4..60).contains(&(i % 64)) && (4..60).contains(&(i / 64)))
            .map(|(_, p)| p[0])
            .collect();
        let mean = inner.iter().map(|&v| v as f32).sum::<f32>() / inner.len() as f32;
        let worst = inner
            .iter()
            .map(|&v| (v as f32 - 64.0).abs())
            .fold(0.0, f32::max);
        assert!((mean - 64.0).abs() < 8.0, "mean {mean}, expected ~64");
        assert!(
            worst < 24.0,
            "pixels vary by {worst} from the average: the lines were skipped, not averaged"
        );
    }

    /// 1:1 and upscaled layers must keep the plain single-sample path (and so the CPU compositor's result).
    #[test]
    fn unscaled_layers_are_not_blurred() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let a = g.compose_into(&[layer(&frames[0])], Vec::new(), false);
        assert_eq!(&a.data[..4], &frames[0].data[..4]);
        assert_eq!(a.data, frames[0].data, "a 1:1 layer changed");
    }

    // ---- GPU video filters against their CPU reference ----

    fn varied(w: u32, h: u32) -> VideoFrame {
        let mut d = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                // A green-screen block, skin-ish tones, gradients, and a range of alpha.
                let green = x < w / 3 && y < h / 2;
                let (b, g, r) = if green {
                    (30, 200, 40)
                } else {
                    (
                        (x * 255 / w) as u8,
                        (y * 255 / h) as u8,
                        ((x + y) * 3 % 256) as u8,
                    )
                };
                d[i..i + 4].copy_from_slice(&[b, g, r, 255 - (x * 2 % 90) as u8]);
            }
        }
        VideoFrame::new(w, h, d)
    }

    /// GPU-filtered composite vs the CPU filters composited on the CPU. Differences should be rounding only.
    fn check_filters(plan: Vec<crate::filters::GpuFilter>, tolerance: i32) {
        let Some(mut g) = gpu(96, 64) else { return };
        let f = varied(96, 64);
        let on_gpu = g.compose_into(
            &[Layer {
                frame: &f,
                transform: Transform::default(),
                filters: &plan,
            }],
            Vec::new(),
            false,
        );
        let baked = crate::filters::apply_plan_cpu(&f, &plan);
        let on_cpu = crate::Compositor::new(96, 64).compose(&[Layer {
            frame: &baked,
            transform: Transform::default(),
            filters: &[],
        }]);
        let worst = on_gpu
            .data
            .iter()
            .zip(on_cpu.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap();
        assert!(
            worst <= tolerance,
            "GPU and CPU filters differ by {worst} (allowed {tolerance})"
        );
        assert_ne!(
            on_gpu.data,
            g.compose_into(&[layer(&f)], Vec::new(), false).data,
            "the filter changed nothing"
        );
    }

    use crate::filters::GpuFilter;

    #[test]
    fn gpu_chroma_key_matches_cpu() {
        check_filters(
            vec![GpuFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            }],
            4,
        );
    }

    #[test]
    fn gpu_color_correction_matches_cpu() {
        check_filters(
            vec![GpuFilter::ColorCorrection {
                gamma: 0.3,
                contrast: 0.2,
                brightness: 0.1,
                saturation: 0.4,
                hue_shift: 40.0,
                opacity: 0.8,
            }],
            4,
        );
        check_filters(
            vec![GpuFilter::ColorCorrection {
                gamma: -0.5,
                contrast: -0.3,
                brightness: -0.1,
                saturation: -0.6,
                hue_shift: 0.0,
                opacity: 1.0,
            }],
            4,
        );
    }

    #[test]
    fn gpu_scroll_matches_cpu() {
        // A pure pixel shuffle: the only difference is the compositors' own alpha-blend rounding (1).
        check_filters(vec![GpuFilter::Scroll { dx: 7.0, dy: -5.0 }], 1);
        check_filters(
            vec![GpuFilter::Scroll {
                dx: 200.0,
                dy: 130.4,
            }],
            1,
        ); // more than a frame: wraps
    }

    #[test]
    fn gpu_lut_matches_cpu() {
        // A 3x3x3 cube that tints and swaps channels, so any axis mix-up shows.
        let mut text = String::from("LUT_3D_SIZE 3\n");
        for b in 0..3 {
            for g in 0..3 {
                for r in 0..3 {
                    let (r, g, b) = (r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0);
                    text.push_str(&format!(
                        "{} {} {}\n",
                        (g * 0.8 + 0.1).min(1.0),
                        (b * 0.9).min(1.0),
                        (r * 0.5 + 0.3).min(1.0)
                    ));
                }
            }
        }
        let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
        check_filters(vec![GpuFilter::Lut { lut, amount: 0.7 }], 4);
    }

    #[test]
    fn gpu_background_mask_matches_cpu() {
        let n = ferrous_matte::SIZE;
        let cells: Vec<f32> = (0..n * n)
            .map(|i| ((i % n) as f32 / n as f32 * 0.7 + (i / n) as f32 / n as f32 * 0.3).min(1.0))
            .collect();
        let mask = Arc::new(crate::matte::Mask { cells, version: 3 });
        check_filters(
            vec![GpuFilter::Matte {
                mask,
                threshold: 0.5,
                softness: 0.2,
            }],
            4,
        );
    }

    #[test]
    fn gpu_filter_chains_run_in_order() {
        let chain = vec![
            GpuFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            },
            GpuFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.3,
                hue_shift: 25.0,
                opacity: 0.9,
            },
            GpuFilter::Scroll { dx: 11.0, dy: 3.0 },
        ];
        // Three GPU passes each round to the 8-bit intermediate; the CPU reference stays in f32, so
        // a few levels of accumulated rounding are expected. Ten still catches an order or colour bug.
        check_filters(chain.clone(), 10);
        let mut reversed = chain;
        reversed.reverse();
        check_filters(reversed, 10);
    }

    #[test]
    fn fused_filter_chain_is_byte_identical_to_per_pass() {
        let Some(mut g) = gpu(96, 64) else { return };
        let f = varied(96, 64);
        // A tinting 3x3x3 cube, so the LUT pass is real and non-identity.
        let mut text = String::from("LUT_3D_SIZE 3\n");
        for b in 0..3 {
            for g_ in 0..3 {
                for r in 0..3 {
                    let (r, g_, b) = (r as f32 / 2.0, g_ as f32 / 2.0, b as f32 / 2.0);
                    text.push_str(&format!(
                        "{} {} {}\n",
                        (g_ * 0.8 + 0.1).min(1.0),
                        (b * 0.9).min(1.0),
                        (r * 0.5 + 0.3).min(1.0)
                    ));
                }
            }
        }
        let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
        let chain = [
            GpuFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.3,
                hue_shift: 25.0,
                opacity: 0.9,
            },
            GpuFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            },
            GpuFilter::Lut {
                lut: lut.clone(),
                amount: 0.7,
            },
        ];
        let layer_for = || Layer {
            frame: &f,
            transform: Transform::default(),
            filters: &chain,
        };
        // Caching would hide the filter path on the second call.
        g.prefix_enabled = false;
        g.damage_enabled = false;
        g.fx_fusion = false;
        let per_pass = g.compose_into(&[layer_for()], Vec::new(), false);
        let unfused = g.take_pipeline_counters().filter_passes;
        g.fx_fusion = true;
        let fused = g.compose_into(&[layer_for()], Vec::new(), false);
        let passes = g.take_pipeline_counters().filter_passes;
        assert_eq!(unfused, 3, "one pass per filter with fusion off");
        assert_eq!(passes, 1, "the whole pointwise chain is one pass");
        let diffs = fused
            .data
            .iter()
            .zip(per_pass.data.iter())
            .filter(|(a, b)| a != b)
            .count();
        let worst = fused
            .data
            .iter()
            .zip(per_pass.data.iter())
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap_or(0);
        // `gpufx.rs` emulates 8-bit blending with `round8`, and whether FXC keeps that exact
        // rounding depends on the build: wgpu passes `D3DCOMPILE_SKIP_OPTIMIZATION` only when
        // `InstanceFlags::DEBUG` is set, which `from_build_config()` does only under
        // `debug_assertions`. Release therefore lets FXC optimise the fused shader and a couple
        // of bytes land one level off. Debug stays an exact gate; the release budget is orders
        // below a real fusion bug (a swapped chain moves ~18 000 bytes by 200+ levels).
        if cfg!(debug_assertions) {
            assert_eq!(
                (diffs, worst),
                (0, 0),
                "fusion changed pixels ({diffs} bytes differ, max {worst})"
            );
        } else {
            assert!(
                worst <= 1 && diffs <= 8,
                "fusion moved {diffs} bytes, max {worst} level(s) (budget: 8 bytes, 1 level)"
            );
        }
    }

    #[test]
    fn identity_filters_run_no_pass_and_match_the_plain_layer() {
        let Some(mut g) = gpu(96, 64) else { return };
        let f = varied(96, 64);
        let identity_lut = {
            let mut text = String::from("LUT_3D_SIZE 2\n");
            for b in 0..2 {
                for g_ in 0..2 {
                    for r in 0..2 {
                        text.push_str(&format!("{r} {g_} {b}\n"));
                    }
                }
            }
            Arc::new(crate::filters::Lut3d::parse(&text).unwrap())
        };
        // Every default that costs a pass when untouched, in one chain.
        let chain = [
            GpuFilter::ColorCorrection {
                gamma: 0.0,
                contrast: 0.0,
                brightness: 0.0,
                saturation: 0.0,
                hue_shift: 0.0,
                opacity: 1.0,
            },
            GpuFilter::Scroll { dx: 0.0, dy: 0.0 },
            GpuFilter::Lut {
                lut: identity_lut,
                amount: 0.0,
            },
        ];
        g.prefix_enabled = false;
        g.damage_enabled = false;
        let filtered = g.compose_into(
            &[Layer {
                frame: &f,
                transform: Transform::default(),
                filters: &chain,
            }],
            Vec::new(),
            false,
        );
        let passes = g.take_pipeline_counters().filter_passes;
        let plain = g.compose_into(&[layer(&f)], Vec::new(), false);
        assert_eq!(passes, 0, "identity filters cost no pass");
        assert_eq!(filtered.data, plain.data, "identity filters changed pixels");
    }

    /// P1-3 evidence (ignored: it measures, it does not assert pixels): GPU throughput of the same
    /// three-filter chain as three full-screen passes vs one fused pass at 1080p. Run with
    /// `cargo test -p ferrous-render --lib -- --ignored --nocapture filter_chain_gpu_time`.
    #[test]
    #[ignore = "GPU timing evidence; run explicitly with --ignored --nocapture"]
    fn filter_chain_gpu_time_three_passes_vs_fused() {
        let Some(mut g) = gpu(1920, 1080) else { return };
        let f = varied(1920, 1080);
        let key = g.texture_for(&f);
        let src = g.view_for(key);
        let mut text = String::from("LUT_3D_SIZE 3\n");
        for b in 0..3 {
            for g_ in 0..3 {
                for r in 0..3 {
                    let (r, g_, b) = (r as f32 / 2.0, g_ as f32 / 2.0, b as f32 / 2.0);
                    text.push_str(&format!(
                        "{} {} {}\n",
                        (g_ * 0.8 + 0.1).min(1.0),
                        (b * 0.9).min(1.0),
                        (r * 0.5 + 0.3).min(1.0)
                    ));
                }
            }
        }
        let lut = Arc::new(crate::filters::Lut3d::parse(&text).unwrap());
        let chain = [
            GpuFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.3,
                hue_shift: 25.0,
                opacity: 0.9,
            },
            GpuFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            },
            GpuFilter::Lut {
                lut: lut.clone(),
                amount: 0.7,
            },
        ];
        let live = [Arc::as_ptr(&lut) as usize];
        let mut fx = Fx::new(&g.device, &g.queue, false);
        let bench = |fx: &mut Fx, fuse: bool| -> f32 {
            fx.set_fusion(fuse);
            let frames = 200u32;
            // Let the driver settle and the target pool warm up.
            for _ in 0..20 {
                fx.begin_frame(&live);
                let mut enc = g
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                let _ = fx.run(&g.device, &g.queue, &mut enc, &src, (1920, 1080), &chain);
                g.queue.submit([enc.finish()]);
            }
            let start = std::time::Instant::now();
            for _ in 0..frames {
                fx.begin_frame(&live);
                let mut enc = g
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                let _ = fx.run(&g.device, &g.queue, &mut enc, &src, (1920, 1080), &chain);
                g.queue.submit([enc.finish()]);
            }
            let _ = g.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            });
            start.elapsed().as_secs_f32() * 1000.0 / frames as f32
        };
        let per_pass = bench(&mut fx, false);
        let fused = bench(&mut fx, true);
        eprintln!(
            "1080p 3-filter chain: 3 passes {per_pass:.3} ms/frame, fused 1 pass {fused:.3} ms/frame \
             ({:.0}% lower)",
            (1.0 - fused / per_pass) * 100.0
        );
    }

    #[test]
    fn filtered_layers_do_not_disturb_unfiltered_ones() {
        let Some(mut g) = gpu(96, 64) else { return };
        let f = varied(96, 64);
        let plain = g.compose_into(&[layer(&f)], Vec::new(), false);
        let plan = [GpuFilter::Scroll { dx: 5.0, dy: 0.0 }];
        // Same frame drawn twice, once filtered: the unfiltered copy must be untouched, and repeated
        // composition (texture reuse) must give the same result each time.
        for _ in 0..3 {
            let mixed = g.compose_into(
                &[
                    layer(&f),
                    Layer {
                        frame: &f,
                        transform: Transform {
                            x: 0.0,
                            y: 0.0,
                            scale_x: 0.5,
                            scale_y: 0.5,
                            ..Transform::default()
                        },
                        filters: &plan,
                    },
                ],
                Vec::new(),
                false,
            );
            assert_eq!(
                &mixed.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
                &plain.data[(60 * 96 * 4)..(60 * 96 * 4 + 40)],
                "bottom rows come only from the unfiltered layer"
            );
        }
    }

    /// Each blend mode and scale filter draws the same picture on the GPU as on the CPU.
    #[test]
    fn blend_modes_and_filters_match_the_cpu() {
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let mut top = vec![0u8; 16 * 12 * 4];
        for (i, px) in top.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 16, i / 16);
            px.copy_from_slice(&[
                (x * 16) as u8,
                128,
                (y * 20) as u8,
                if x < 4 { 255 } else { 160 },
            ]);
        }
        let top = VideoFrame::new(16, 12, top);
        for blend in ferrous_core::BlendMode::ALL {
            for filter in [
                ferrous_core::ScaleFilter::Auto,
                ferrous_core::ScaleFilter::Point,
            ] {
                let tf = Transform {
                    x: 8.0,
                    y: 6.0,
                    scale_x: 2.0,
                    scale_y: 2.0,
                    opacity: 0.8,
                    blend,
                    scale_filter: filter,
                    ..Transform::default()
                };
                let layers = [
                    layer(&frames[0]),
                    Layer {
                        frame: &top,
                        transform: tf,
                        filters: &[],
                    },
                ];
                let on_gpu = g.compose_into(&layers, Vec::new(), false);
                let on_cpu = crate::Compositor::new(64, 48).compose(&layers);
                let worst = on_gpu
                    .data
                    .iter()
                    .zip(on_cpu.data.iter())
                    .map(|(a, b)| (*a as i32 - *b as i32).abs())
                    .max()
                    .unwrap();
                assert!(worst <= 3, "{blend:?} / {filter:?}: off by {worst}");
            }
        }
    }

    /// Bicubic and Lanczos enlarge a hard edge more sharply than bilinear does.
    #[test]
    fn bicubic_and_lanczos_are_sharper_than_bilinear() {
        let Some(mut g) = gpu(64, 8) else { return };
        let mut edge = vec![0u8; 8 * 2 * 4];
        for (i, px) in edge.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = if i % 8 < 4 { 0 } else { 255 };
            px.copy_from_slice(&[v, v, v, 255]);
        }
        let edge = VideoFrame::new(8, 2, edge);
        let slope = |g: &mut GpuCompositor, f: ferrous_core::ScaleFilter| {
            let tf = Transform {
                scale_x: 8.0,
                scale_y: 4.0,
                scale_filter: f,
                ..Transform::default()
            };
            let out = g.compose_into(
                &[Layer {
                    frame: &edge,
                    transform: tf,
                    filters: &[],
                }],
                Vec::new(),
                false,
            );
            // How far the ramp's pixels sit from mid-grey: a sharper edge has fewer in-between values.
            let row: Vec<u8> = out.data[2 * 64 * 4..3 * 64 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[0])
                .collect();
            row[24..40]
                .iter()
                .map(|v| (*v as i32 - 128).abs())
                .sum::<i32>()
        };
        let bilinear = slope(&mut g, ferrous_core::ScaleFilter::Bilinear);
        assert!(slope(&mut g, ferrous_core::ScaleFilter::Bicubic) > bilinear);
        assert!(slope(&mut g, ferrous_core::ScaleFilter::Lanczos) > bilinear);
    }

    /// A3: hoisting the horizontal weights out of the row loop (and querying the texel size once)
    /// is an algebraic identity, not a new filter — both radii must still be the reference kernel's,
    /// per pixel. A hoist that changed a weight, paired the wrong one with a column or reordered the
    /// sum fails here even though the picture would still look sharp.
    #[test]
    fn the_hoisted_kernel_keeps_the_reference_weights() {
        let (dw, dh) = (128u32, 64u32);
        let Some(mut g) = gpu(dw, dh) else { return };
        // A 4x enlargement of a detailed picture: every tap is used, and the kernel's `f` lands on
        // quarter-pixel offsets, so a mis-indexed weight is visible.
        let src = text_scene(32, 16, 1);
        for (filter, radius) in [
            (ferrous_core::ScaleFilter::Bicubic, 1i32),
            (ferrous_core::ScaleFilter::Lanczos, 2),
        ] {
            let tf = Transform {
                scale_x: 4.0,
                scale_y: 4.0,
                scale_filter: filter,
                ..Transform::default()
            };
            let out = g.compose_into(
                &[Layer {
                    frame: &src,
                    transform: tf,
                    filters: &[],
                }],
                Vec::new(),
                false,
            );
            let want = cpu_kernel_layer(&src, dw, dh, radius);
            let worst = out
                .data
                .iter()
                .zip(&want)
                .map(|(a, b)| (*a as i32 - *b as i32).abs())
                .max()
                .unwrap();
            let mean = out
                .data
                .iter()
                .zip(&want)
                .map(|(a, b)| (*a as i32 - *b as i32).abs())
                .sum::<i32>() as f32
                / want.len() as f32;
            eprintln!("{filter:?} kernel vs reference: mean {mean:.3}/255 worst {worst}/255");
            assert!(
                worst <= 2 && mean <= 0.25,
                "{filter:?}: mean {mean:.3} worst {worst} (a hoist must not move a pixel)"
            );
        }
    }

    // ---- B4: static prefix ----

    /// A small opaque box at `x`, the kind of dynamic layer that sits above a static background.
    fn box_layer(f: &VideoFrame, x: f32) -> Layer<'_> {
        Layer {
            frame: f,
            transform: Transform {
                x,
                y: 8.0,
                ..Transform::default()
            },
            filters: &[],
        }
    }

    /// Our GPU prefix tests share the machine with the other GPU tests; one at a time keeps the
    /// number of live devices the same as the rest of the suite.
    static PREFIX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn prefix_test_lock() -> std::sync::MutexGuard<'static, ()> {
        PREFIX_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// True when `g` drew `layers` exactly like a full compose (prefix disabled for one frame,
    /// with the compositor state restored afterwards).
    fn assert_prefix_parity(g: &mut GpuCompositor, layers: &[Layer<'_>], what: &str) {
        let cached = g.compose_into(layers, Vec::new(), false);
        let full = g.compose_full_reference(layers);
        assert_eq!(
            cached.data, full.data,
            "{what}: cached prefix changed pixels"
        );
    }

    #[test]
    fn static_prefix_hit_matches_full_compose_and_cuts_layer_draws() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        // Static background + a static overlay: two prefix layers, then one moving box.
        let logo = VideoFrame::solid(12, 10, [30, 60, 220, 255]);
        let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
        let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);
        fn set<'a>(
            bg: &'a VideoFrame,
            logo: &'a VideoFrame,
            box_: &'a VideoFrame,
            x: f32,
        ) -> Vec<Layer<'a>> {
            vec![
                layer(bg),
                Layer {
                    frame: logo,
                    transform: Transform {
                        x: 4.0,
                        y: 4.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                box_layer(box_, x),
            ]
        }
        // First frame: no history, so both full-compose.
        assert_prefix_parity(&mut g, &set(&frames[0], &logo, &a, 8.0), "first frame");
        // Second: the bottom two layers are unchanged, the box moved: build the prefix once.
        assert_prefix_parity(&mut g, &set(&frames[0], &logo, &b, 12.0), "prefix build");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_builds, 1, "one precompose pass");
        assert_eq!(c.prefix_hits, 0);
        assert_eq!(c.prefix_misses, 2, "both frames had no usable cache");
        assert_eq!(c.compose_passes, 2, "one canvas pass per composed frame");
        // Full compose draws 3 layers twice; the build frame draws 1 prefix quad + 1 box
        // (the offscreen precompose is counted by prefix_builds, not layer_draws).
        assert_eq!(c.layer_draws, 3 + 2);
        // Third: a pure hit, with no upload/filter/quad for the two static layers.
        assert_prefix_parity(&mut g, &set(&frames[0], &logo, &a, 16.0), "prefix hit");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 1);
        assert_eq!(c.prefix_builds, 0);
        assert_eq!(c.prefix_misses, 0);
        assert_eq!(c.compose_passes, 1);
        assert_eq!(c.layer_draws, 2, "one prefix quad plus the moving box");
    }

    #[test]
    fn static_prefix_invalidates_on_frame_transform_blend_and_filter_changes() {
        let Some(mut g) = gpu(64, 48) else { return };
        let _serial = prefix_test_lock();
        let frames = scene();
        let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
        let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);
        fn plain<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
            vec![layer(bg), box_layer(box_, x)]
        }
        fn moved<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
            vec![
                Layer {
                    frame: bg,
                    transform: Transform {
                        x: 3.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                box_layer(box_, x),
            ]
        }
        fn changed_blend<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
            vec![
                Layer {
                    frame: bg,
                    transform: Transform {
                        x: 3.0,
                        blend: ferrous_core::BlendMode::Screen,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                box_layer(box_, x),
            ]
        }
        fn filtered<'a>(
            bg: &'a VideoFrame,
            filters: &'a [crate::filters::GpuFilter],
            box_: &'a VideoFrame,
            x: f32,
        ) -> Vec<Layer<'a>> {
            vec![
                Layer {
                    frame: bg,
                    transform: Transform {
                        x: 3.0,
                        ..Transform::default()
                    },
                    filters,
                },
                box_layer(box_, x),
            ]
        }

        // Build a one-layer prefix (the background).
        assert_prefix_parity(&mut g, &plain(&frames[0], &a, 8.0), "frame change: first");
        assert_prefix_parity(&mut g, &plain(&frames[0], &b, 12.0), "frame change: build");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_builds, 1);

        // Same frame buffer, moved background: the prefix must not be reused.
        assert_prefix_parity(&mut g, &moved(&frames[0], &a, 16.0), "transform change");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 0, "a transform change is a miss");
        assert_eq!(
            c.prefix_builds, 0,
            "the first layer changed, so nothing is cached"
        );

        // A blend-mode change is part of the same transform and must also invalidate.
        assert_prefix_parity(&mut g, &moved(&frames[0], &b, 20.0), "recovery 1");
        assert_prefix_parity(&mut g, &changed_blend(&frames[0], &a, 24.0), "blend change");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 0, "a blend change is a miss");

        // Filters are part of the key and run only when the prefix is (re)built.
        let scroll = crate::filters::GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        let filters = std::slice::from_ref(&scroll);
        assert_prefix_parity(
            &mut g,
            &filtered(&frames[0], filters, &b, 28.0),
            "filter first",
        );
        assert_prefix_parity(
            &mut g,
            &filtered(&frames[0], filters, &a, 32.0),
            "filter build",
        );
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.prefix_builds, 1,
            "the filtered background is in the prefix"
        );
        assert_eq!(c.filter_passes, 2, "the filter ran on both pre-hit frames");
        assert_prefix_parity(
            &mut g,
            &filtered(&frames[0], filters, &b, 36.0),
            "filter hit",
        );
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 1);
        assert_eq!(
            c.filter_passes, 0,
            "a hit does not re-run the prefix filter"
        );
        let scroll2 = crate::filters::GpuFilter::Scroll { dx: 9.0, dy: 0.0 };
        let filters2 = std::slice::from_ref(&scroll2);
        assert_prefix_parity(
            &mut g,
            &filtered(&frames[0], filters2, &a, 40.0),
            "filter parameter change",
        );
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 0, "a filter parameter change is a miss");
        assert_eq!(c.filter_passes, 1);
    }

    #[test]
    fn static_prefix_invalidates_when_a_new_frame_arrives_or_layers_reorder() {
        let Some(mut g) = gpu(64, 48) else { return };
        let _serial = prefix_test_lock();
        let frames = scene();
        let a = VideoFrame::solid(16, 16, [200, 40, 40, 255]);
        let b = VideoFrame::solid(16, 16, [40, 200, 40, 255]);

        // A static background, then a build, then a *new* background frame identity.
        fn set<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
            vec![layer(bg), box_layer(box_, x)]
        }
        fn reordered<'a>(bg: &'a VideoFrame, box_: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
            vec![box_layer(box_, x), layer(bg)]
        }
        assert_prefix_parity(&mut g, &set(&frames[0], &a, 8.0), "first");
        assert_prefix_parity(&mut g, &set(&frames[0], &b, 12.0), "build");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_builds, 1);
        assert_prefix_parity(&mut g, &set(&frames[1], &a, 16.0), "new background frame");
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.prefix_hits, 0,
            "a new background frame identity is a miss"
        );
        assert_eq!(c.prefix_builds, 0);

        // Reorder: the dynamic box moved below the old prefix. The common prefix is empty.
        assert_prefix_parity(&mut g, &set(&frames[1], &b, 20.0), "recovery");
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_builds, 1, "the recovery frame rebuilds the prefix");
        assert_prefix_parity(&mut g, &reordered(&frames[1], &a, 24.0), "reorder");
        let c = g.take_pipeline_counters();
        assert_eq!(
            c.prefix_hits, 0,
            "reorder moves a dynamic layer below the prefix"
        );
        assert_eq!(c.prefix_builds, 0);
    }

    #[test]
    fn static_prefix_falls_back_when_the_bottom_layer_is_dynamic() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(64, 48) else { return };
        let frames = scene();
        let overlay = VideoFrame::solid(12, 10, [220, 220, 40, 255]);
        fn set<'a>(game: &'a VideoFrame, overlay: &'a VideoFrame) -> Vec<Layer<'a>> {
            vec![
                layer(game),
                Layer {
                    frame: overlay,
                    transform: Transform {
                        x: 10.0,
                        y: 10.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
            ]
        }
        // A full-canvas game picture changes every frame: there is no static bottom layer.
        for game in [&frames[0], &frames[1], &frames[0], &frames[1]] {
            let _ = g.compose_into(&set(game, &overlay), Vec::new(), false);
        }
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 0);
        assert_eq!(c.prefix_builds, 0, "never cache the dynamic bottom layer");
        assert_eq!(c.layer_draws, 8, "every frame still draws both layers");
    }

    #[test]
    fn prefix_matching_is_anchored_to_the_canvas_size_and_layer_count() {
        let frames = scene();
        let layers = [layer(&frames[0])];
        let keys = vec![PrefixLayerKey::of(&layers[0])];
        assert!(prefix_matches(&keys, (64, 48), (64, 48), 1, &layers));
        assert!(
            !prefix_matches(&keys, (64, 48), (63, 48), 1, &layers),
            "resize"
        );
        assert!(
            !prefix_matches(&keys, (64, 48), (64, 47), 1, &layers),
            "resize"
        );
        assert!(
            !prefix_matches(&keys, (64, 48), (64, 48), 2, &layers),
            "layer count changed"
        );
        assert!(
            !prefix_matches(&keys, (64, 48), (64, 48), 1, &[]),
            "layer removed"
        );
        assert!(
            PrefixLayerKey::of(&layers[0]).matches(&layers[0]),
            "the same layer matches itself"
        );
    }

    // ---- B3: damage / tile compositing ----

    const DW: u32 = 640;
    const DH: u32 = 480;

    /// A filtered static background, two static overlays and a handful of moving-box frames: the B4
    /// fixture at a size that still has several 128 px tiles.
    fn damage_frames() -> (VideoFrame, VideoFrame, VideoFrame, Vec<VideoFrame>) {
        let mut bg_data = vec![0u8; (DW * DH * 4) as usize];
        for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % DW as usize, i / DW as usize);
            px.copy_from_slice(&[(x % 251) as u8, (y % 241) as u8, ((x + y) % 199) as u8, 255]);
        }
        let bg = VideoFrame::new(DW, DH, bg_data);
        let logo = VideoFrame::solid(140, 90, [30, 60, 220, 255]);
        let bar = VideoFrame::solid(560, 24, [220, 180, 30, 255]);
        let boxes = (0..3)
            .map(|i| VideoFrame::solid(96, 72, [40 + i as u8 * 60, 200 - i as u8 * 50, 80, 255]))
            .collect();
        (bg, logo, bar, boxes)
    }

    fn damage_set<'a>(
        bg: &'a VideoFrame,
        filters: &'a [crate::filters::GpuFilter],
        logo: &'a VideoFrame,
        bar: &'a VideoFrame,
        b: &'a VideoFrame,
        x: f32,
        y: f32,
    ) -> Vec<Layer<'a>> {
        vec![
            Layer {
                frame: bg,
                transform: Transform::default(),
                filters,
            },
            Layer {
                frame: logo,
                transform: Transform {
                    x: 24.0,
                    y: 24.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: bar,
                transform: Transform {
                    x: 40.0,
                    y: 440.0,
                    ..Transform::default()
                },
                filters: &[],
            },
            Layer {
                frame: b,
                transform: Transform {
                    x,
                    y,
                    ..Transform::default()
                },
                filters: &[],
            },
        ]
    }

    fn damage_bg_filter() -> crate::filters::GpuFilter {
        crate::filters::GpuFilter::ColorCorrection {
            gamma: 1.1,
            contrast: 1.05,
            brightness: 0.0,
            saturation: 1.1,
            hue_shift: 0.0,
            opacity: 1.0,
        }
    }

    #[test]
    fn damage_rects_union_clip_and_layer_boxes() {
        let mut r = DamageRect::default();
        assert!(r.is_empty());
        r = r.union(DamageRect {
            x0: -10,
            y0: 5,
            x1: 20,
            y1: 25,
        });
        assert_eq!(
            r.clip(640, 480),
            DamageRect {
                x0: 0,
                y0: 5,
                x1: 20,
                y1: 25
            }
        );
        assert_eq!(r.union(DamageRect::default()), r, "empty union");

        // A 100x50 layer at (300,200) covers the box plus the two-pixel raster margin.
        let t = Transform {
            x: 300.0,
            y: 200.0,
            ..Transform::default()
        };
        assert_eq!(
            layer_damage(&t, 100, 50, (640, 480)),
            DamageRect {
                x0: 298,
                y0: 198,
                x1: 402,
                y1: 252
            }
        );
        // Rotation grows to the circumscribed radius (plus the shader's antialias padding).
        let rotated = Transform {
            rotation: 45.0,
            ..t
        };
        let d = layer_damage(&rotated, 100, 50, (640, 480));
        assert!(d.x0 < 298 && d.y0 < 198 && d.x1 > 402 && d.y1 > 252);
        // Fully offscreen clips away; a non-finite transform conservatively damages everything.
        let off = Transform {
            x: -500.0,
            y: -500.0,
            ..Transform::default()
        };
        assert!(layer_damage(&off, 100, 50, (640, 480)).is_empty());
        let nan = Transform {
            x: f32::NAN,
            ..Transform::default()
        };
        assert_eq!(
            layer_damage(&nan, 100, 50, (640, 480)),
            DamageRect {
                x0: 0,
                y0: 0,
                x1: 640,
                y1: 480
            }
        );
        // Cropped layers use the cropped size.
        let cropped = Transform {
            x: 0.0,
            y: 0.0,
            crop: [10, 10, 10, 10],
            ..Transform::default()
        };
        assert_eq!(
            layer_damage(&cropped, 100, 50, (640, 480)),
            DamageRect {
                x0: 0,
                y0: 0,
                x1: 82,
                y1: 32
            }
        );
    }

    #[test]
    fn damage_tiles_match_full_compose_for_a_moving_box() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(DW, DH) else { return };
        let (bg, logo, bar, boxes) = damage_frames();
        let filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&filter);
        for i in 0..40 {
            let b = &boxes[i % boxes.len()];
            let x = 40.0 + ((i * 53) % 480) as f32;
            let y = 150.0 + ((i * 17) % 200) as f32;
            let layers = damage_set(&bg, bgf, &logo, &bar, b, x, y);
            let got = g.compose_into(&layers, Vec::new(), false);
            let want = g.compose_full_reference(&layers);
            assert_eq!(
                got.data, want.data,
                "frame {i}: tile compose changed pixels"
            );
        }
        let c = g.take_pipeline_counters();
        assert!(
            c.damage_tile_frames >= 30,
            "tile mode should engage after the first two frames: {c:?}"
        );
        assert!(
            c.damage_full_fallbacks <= 8,
            "only small damage should tile (a 50%-of-canvas hit falls back by design): {c:?}"
        );
        assert!(c.prefix_hits >= 35, "the static prefix should hit: {c:?}");
        let ratio = c.damage_tiles_drawn as f64 / c.damage_canvas_tiles_sum.max(1) as f64;
        assert!(
            ratio < 0.25,
            "a 96x72 box should damage a small part of the canvas, got {ratio:.3}"
        );
    }

    #[test]
    fn damage_tiles_work_without_a_static_prefix() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(DW, DH) else { return };
        g.prefix_enabled = false;
        let (bg, logo, bar, boxes) = damage_frames();
        // No prefix and no filter on the bottom layer (a filter would be a dynamic layer and tile
        // mode correctly refuses it).
        let nof: &[crate::filters::GpuFilter] = &[];
        for i in 0..20 {
            let b = &boxes[i % boxes.len()];
            let x = 40.0 + ((i * 43) % 480) as f32;
            let y = 150.0 + ((i * 19) % 200) as f32;
            let layers = damage_set(&bg, nof, &logo, &bar, b, x, y);
            let got = g.compose_into(&layers, Vec::new(), false);
            let want = g.compose_full_reference(&layers);
            assert_eq!(got.data, want.data, "no-prefix frame {i}");
        }
        let c = g.take_pipeline_counters();
        assert_eq!(c.prefix_hits, 0, "the prefix was disabled");
        assert_eq!(c.prefix_builds, 0);
        assert!(
            c.damage_tile_frames >= 15,
            "the clear+all-layers tile path should engage: {c:?}"
        );
    }

    #[test]
    fn damage_tiles_stay_stale_free_over_a_long_run() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(DW, DH) else { return };
        let (bg, logo, bar, boxes) = damage_frames();
        let bg2 = VideoFrame::solid(DW, DH, [12, 160, 70, 255]);
        let filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&filter);
        for i in 0..132 {
            // A new background identity half-way through forces the full invalidation path.
            let bg_now = if i >= 66 { &bg2 } else { &bg };
            let b = &boxes[i % boxes.len()];
            let x = 40.0 + ((i * 29) % 480) as f32;
            let y = 150.0 + ((i * 11) % 200) as f32;
            let layers = damage_set(bg_now, bgf, &logo, &bar, b, x, y);
            let got = g.compose_into(&layers, Vec::new(), false);
            // Compare often through the run, and every frame at the end (where a stale region
            // would have had the most frames to persist).
            if i % 3 == 0 || i > 120 {
                let want = g.compose_full_reference(&layers);
                assert_eq!(got.data, want.data, "frame {i}: stale region");
            }
        }
        let c = g.take_pipeline_counters();
        assert!(
            c.damage_tile_frames > 100,
            "the long run should stay in tile mode: {c:?}"
        );
    }

    /// Warm a compositor until the static prefix hits and a moving box is composed by damage tiles.
    fn warm_damage_mode(
        g: &mut GpuCompositor,
        bg: &VideoFrame,
        bgf: &[crate::filters::GpuFilter],
        logo: &VideoFrame,
        bar: &VideoFrame,
        b: &VideoFrame,
    ) {
        for i in 0..6 {
            let layers = damage_set(bg, bgf, logo, bar, b, 40.0 + i as f32 * 30.0, 150.0);
            g.compose_into(&layers, Vec::new(), false);
        }
        let c = g.take_pipeline_counters();
        assert!(
            c.damage_tile_frames > 0,
            "warm-up never reached tile mode: {c:?}"
        );
    }

    #[test]
    fn damage_tile_mode_falls_back_for_rotation_blend_filters_and_transitions() {
        let _serial = prefix_test_lock();
        let (bg, logo, bar, boxes) = damage_frames();
        let filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&filter);
        let b = &boxes[0];

        // Rotated dynamic layer.
        {
            let Some(mut g) = gpu(DW, DH) else { return };
            warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
            let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 300.0, 150.0);
            layers[3].transform.rotation = 15.0;
            let got = g.compose_into(&layers, Vec::new(), false);
            let c = g.take_pipeline_counters();
            assert_eq!(c.damage_tile_frames, 0, "rotation must full-compose");
            assert!(c.damage_full_fallbacks >= 1);
            let want = g.compose_full_reference(&layers);
            assert_eq!(got.data, want.data, "rotation fallback parity");
        }
        // Non-normal blend.
        {
            let Some(mut g) = gpu(DW, DH) else { return };
            warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
            let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 330.0, 150.0);
            layers[3].transform.blend = ferrous_core::BlendMode::Screen;
            let got = g.compose_into(&layers, Vec::new(), false);
            let c = g.take_pipeline_counters();
            assert_eq!(c.damage_tile_frames, 0, "blend must full-compose");
            assert!(c.damage_full_fallbacks >= 1);
            let want = g.compose_full_reference(&layers);
            assert_eq!(got.data, want.data, "blend fallback parity");
        }
        // A filter on the moving layer (the stand-in for a spatial filter: any dynamic filter falls
        // back in this pass).
        {
            let Some(mut g) = gpu(DW, DH) else { return };
            warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
            let scroll = crate::filters::GpuFilter::Scroll { dx: 3.0, dy: 0.0 };
            let boxf = std::slice::from_ref(&scroll);
            let mut layers = damage_set(&bg, bgf, &logo, &bar, b, 360.0, 150.0);
            layers[3].filters = boxf;
            let got = g.compose_into(&layers, Vec::new(), false);
            let c = g.take_pipeline_counters();
            assert_eq!(
                c.damage_tile_frames, 0,
                "a filtered layer must full-compose"
            );
            assert!(c.damage_full_fallbacks >= 1);
            let want = g.compose_full_reference(&layers);
            assert_eq!(got.data, want.data, "filter fallback parity");
        }
        // Scene transition.
        {
            let Some(mut g) = gpu(DW, DH) else { return };
            warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, b);
            g.set_transition_active(true);
            let layers = damage_set(&bg, bgf, &logo, &bar, b, 390.0, 150.0);
            let got = g.compose_into(&layers, Vec::new(), false);
            let c = g.take_pipeline_counters();
            assert_eq!(c.damage_tile_frames, 0, "a transition must full-compose");
            assert!(c.damage_full_fallbacks >= 1);
            let want = g.compose_full_reference(&layers);
            g.set_transition_active(false);
            assert_eq!(got.data, want.data, "transition fallback parity");
        }
    }

    /// P1-4 gives `compose_pipelined` a stale branch: a pending frame older than `PENDING_STALE_AFTER`
    /// is dropped and the *current* frame is returned, so the first frame after an idle pause is the
    /// new one. Two compositors fed the same frames stay in lockstep only while they cross that
    /// threshold together; on a loaded machine one can drain while the other does not, and the pair
    /// is then a frame apart for one iteration. Comparing those frames to each other made the test
    /// fail forever once that happened, so this compares only frames where both returned the same
    /// generation (their `is_current` flags agree). The stale branch is forced twice, and the
    /// one-sided drain once, so both paths are covered even on an idle machine.
    #[test]
    fn damage_tiles_agree_with_full_compose_under_pipelining() {
        let _serial = prefix_test_lock();
        let Some(mut on) = gpu(DW, DH) else { return };
        let Some(mut off) = gpu(DW, DH) else { return };
        off.prefix_enabled = false;
        off.damage_enabled = false;
        let (bg, logo, bar, boxes) = damage_frames();
        let filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&filter);
        let idle =
            || std::time::Instant::now() - PENDING_STALE_AFTER - std::time::Duration::from_secs(1);
        let mut compared = 0usize;
        let mut stale = 0usize;
        let mut split_seen = false;
        let mut natural_skips = 0usize;
        for i in 0..24 {
            let b = &boxes[i % boxes.len()];
            let x = 40.0 + ((i * 47) % 480) as f32;
            let y = 150.0 + ((i * 13) % 200) as f32;
            let layers = damage_set(&bg, bgf, &logo, &bar, b, x, y);
            // Frames 8 and 16: both compositors sat idle past the threshold, so both drop the frame
            // in flight and hand back the current one. Frame 20: only the reference compositor
            // drained, the exact split the scheduling gap used to produce (the other one is stamped
            // fresh so this is deterministic).
            let forced_stale = i == 8 || i == 16;
            let forced_split = i == 20;
            if forced_stale {
                on.pending_since = Some(idle());
                off.pending_since = Some(idle());
            } else if forced_split {
                on.pending_since = Some(std::time::Instant::now());
                off.pending_since = Some(idle());
            }
            let (tiled, tiled_current) = on.compose_pipelined(&layers, Vec::new(), false);
            let (full, full_current) = off.compose_pipelined(&layers, Vec::new(), false);
            if forced_stale {
                assert!(
                    tiled_current && full_current,
                    "frame {i}: a pending frame older than the threshold must be dropped"
                );
                stale += 1;
            }
            if forced_split {
                assert!(
                    !tiled_current && full_current,
                    "frame {i}: only the compositor past the threshold drops its pending frame"
                );
            }
            if tiled_current != full_current {
                // One compositor crossed the threshold and the other did not. Their next frames
                // line up again (both hand back this frame), so there is nothing to compare here.
                if forced_split {
                    split_seen = true;
                } else {
                    natural_skips += 1;
                }
                eprintln!("frame {i}: compositors took different pipelining paths; not compared");
                continue;
            }
            if let Some(first) = tiled
                .data
                .iter()
                .zip(full.data.iter())
                .position(|(a, b)| a != b)
            {
                let differing = tiled
                    .data
                    .iter()
                    .zip(full.data.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                let end = (first + 4).min(tiled.data.len());
                panic!(
                    "pipelined frame {i} differs at byte {first} ({differing} bytes differ): \
                     tiled {:?} vs full {:?}, both returned their current frame: {tiled_current}",
                    &tiled.data[first..end],
                    &full.data[first..end],
                );
            }
            compared += 1;
        }
        assert_eq!(stale, 2, "the stale branch must have been exercised");
        assert!(split_seen, "the one-sided drain must have been exercised");
        assert!(
            compared >= 18,
            "too few same-generation frames compared: {compared} of 24 ({natural_skips} natural skips)"
        );
        let counters = on.take_pipeline_counters();
        assert!(
            counters.damage_tile_frames > 0,
            "the tiled compositor never entered tile mode: {counters:?}"
        );
    }

    #[test]
    fn damage_debug_tint_never_leaks_into_the_next_frame() {
        let _serial = prefix_test_lock();
        let Some(mut g) = gpu(DW, DH) else { return };
        let Some(mut reference) = gpu(DW, DH) else {
            return;
        };
        reference.prefix_enabled = false;
        reference.damage_enabled = false;
        let (bg, logo, bar, boxes) = damage_frames();
        let filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&filter);
        warm_damage_mode(&mut g, &bg, bgf, &logo, &bar, &boxes[0]);

        let layers = damage_set(&bg, bgf, &logo, &bar, &boxes[1], 320.0, 150.0);
        let want = reference.compose_into(&layers, Vec::new(), false);
        g.damage_debug = true;
        let tinted = g.compose_into(&layers, Vec::new(), false);
        let c = g.take_pipeline_counters();
        assert!(c.damage_tile_frames >= 1, "debug frame should tile");
        assert_ne!(
            tinted.data, want.data,
            "the debug tint should be visible in the output"
        );
        g.damage_debug = false;
        // Same layers: no damage, so the output is the restored canvas, untouched by the tint.
        let after = g.compose_into(&layers, Vec::new(), false);
        assert_eq!(
            after.data, want.data,
            "debug tint persisted in the composed canvas"
        );
    }

    /// B4 measurement: a 1080p static background + two static overlays + one small moving box.
    /// Run with:
    /// `cargo test -p ferrous-render --release --lib static_prefix_work_report -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark: prints static-prefix work; run manually with --ignored --nocapture"]
    fn static_prefix_work_report() {
        let _serial = prefix_test_lock();
        const W: u32 = 1920;
        const H: u32 = 1080;
        const N: usize = 180;
        let Some(mut on) = gpu(W, H) else { return };
        let Some(mut off) = gpu(W, H) else { return };
        off.prefix_enabled = false;
        off.damage_enabled = false;
        // This report measures B4 alone; B3 has its own `damage_work_report`.
        on.damage_enabled = false;
        on.set_want_bgra(false);
        off.set_want_bgra(false);
        // The report prints GPU pass time, so collect it (P1-4 keeps it off by default).
        on.set_timestamp_collection(true);
        off.set_timestamp_collection(true);

        let mut bg_data = vec![0u8; (W * H * 4) as usize];
        for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % W as usize, i / W as usize);
            px.copy_from_slice(&[
                (x * 255 / W as usize) as u8,
                (y * 255 / H as usize) as u8,
                64,
                255,
            ]);
        }
        let bg = VideoFrame::new(W, H, bg_data);
        let logo = VideoFrame::solid(480, 200, [30, 60, 220, 255]);
        let bar = VideoFrame::solid(1760, 32, [220, 180, 30, 255]);
        let bg_filter = crate::filters::GpuFilter::ColorCorrection {
            gamma: 1.1,
            contrast: 1.05,
            brightness: 0.0,
            saturation: 1.1,
            hue_shift: 0.0,
            opacity: 1.0,
        };
        let bg_filters = std::slice::from_ref(&bg_filter);
        let boxes: Vec<VideoFrame> = (0..4)
            .map(|i| VideoFrame::solid(320, 180, [40 + i as u8 * 50, 200 - i as u8 * 40, 80, 255]))
            .collect();
        fn set<'a>(
            bg: &'a VideoFrame,
            bg_filters: &'a [crate::filters::GpuFilter],
            logo: &'a VideoFrame,
            bar: &'a VideoFrame,
            box_: &'a VideoFrame,
            x: f32,
        ) -> Vec<Layer<'a>> {
            vec![
                Layer {
                    frame: bg,
                    transform: Transform::default(),
                    filters: bg_filters,
                },
                Layer {
                    frame: logo,
                    transform: Transform {
                        x: 80.0,
                        y: 70.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                Layer {
                    frame: bar,
                    transform: Transform {
                        x: 80.0,
                        y: 1000.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                Layer {
                    frame: box_,
                    transform: Transform {
                        x,
                        y: 700.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
            ]
        }

        let run = |g: &mut GpuCompositor, label: &str| {
            for i in 0..30 {
                let f = &boxes[i % boxes.len()];
                let x = (i * 37 % (W as usize - 320)) as f32;
                g.compose_into(&set(&bg, bg_filters, &logo, &bar, f, x), Vec::new(), false);
            }
            // Reset the counters so the measured window is clean.
            let _ = g.take_pipeline_counters();
            let mut gpu_ms = 0.0f32;
            let mut gpu_n = 0u32;
            let t = std::time::Instant::now();
            for i in 0..N {
                let f = &boxes[(i + 30) % boxes.len()];
                let x = ((i + 30) * 37 % (W as usize - 320)) as f32;
                g.compose_into(&set(&bg, bg_filters, &logo, &bar, f, x), Vec::new(), false);
                if let Some(ms) = g.last_gpu_ms() {
                    gpu_ms += ms;
                    gpu_n += 1;
                }
            }
            let wall = t.elapsed().as_secs_f64() * 1000.0 / N as f64;
            // `take_pipeline_counters` returns the work since the previous take; the warmup's take
            // was reset above, so this is the measured window alone.
            let c = g.take_pipeline_counters();
            let per = |v: u64| v as f64 / N as f64;
            let gpu = (gpu_n > 0).then(|| format!(", compose GPU {:.3} ms", gpu_ms / gpu_n as f32));
            println!(
                "static prefix {label:<3} | wall {wall:6.3} ms/frame{} | compose {:.2} ({} passes), layer draws {:.2} ({}), filter {:.2}, prefix hits {:.3} ({}), misses {:.3}, builds {:.3}",
                gpu.unwrap_or_default(),
                per(c.compose_passes),
                c.compose_passes,
                per(c.layer_draws),
                c.layer_draws,
                per(c.filter_passes),
                per(c.prefix_hits),
                c.prefix_hits,
                per(c.prefix_misses),
                per(c.prefix_builds),
            );
        };
        // Baseline first, so a warm clock doesn't flatter the prefix.
        run(&mut off, "off");
        run(&mut on, "on");
    }

    /// B3 measurement: the B4 fixture (filtered 1440p background, logo, bar, moving 320x180 box) with
    /// a camera-like pan, comparing no-prefix, B4 and B4 + damage tiles.
    /// Run with:
    /// `cargo test -p ferrous-render --release --lib damage_work_report -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark: prints damage-tile work; run manually with --ignored --nocapture"]
    fn damage_work_report() {
        let _serial = prefix_test_lock();
        const W: u32 = 2560;
        const H: u32 = 1440;
        const N: usize = 180;
        let Some(mut none) = gpu(W, H) else { return };
        let Some(mut prefix) = gpu(W, H) else { return };
        let Some(mut tiles) = gpu(W, H) else { return };
        none.prefix_enabled = false;
        none.damage_enabled = false;
        prefix.damage_enabled = false;
        for g in [&mut none, &mut prefix, &mut tiles] {
            g.set_want_bgra(false);
            // The report prints GPU pass time, so collect it (P1-4 keeps it off by default).
            g.set_timestamp_collection(true);
        }

        let mut bg_data = vec![0u8; (W * H * 4) as usize];
        for (i, px) in bg_data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % W as usize, i / W as usize);
            px.copy_from_slice(&[
                (x * 255 / W as usize) as u8,
                (y * 255 / H as usize) as u8,
                64,
                255,
            ]);
        }
        let bg = VideoFrame::new(W, H, bg_data);
        let logo = VideoFrame::solid(480, 200, [30, 60, 220, 255]);
        let bar = VideoFrame::solid(1760, 32, [220, 180, 30, 255]);
        let bg_filter = damage_bg_filter();
        let bgf = std::slice::from_ref(&bg_filter);
        let boxes: Vec<VideoFrame> = (0..4)
            .map(|i| VideoFrame::solid(320, 180, [40 + i as u8 * 50, 200 - i as u8 * 40, 80, 255]))
            .collect();
        fn set<'a>(
            bg: &'a VideoFrame,
            bgf: &'a [crate::filters::GpuFilter],
            logo: &'a VideoFrame,
            bar: &'a VideoFrame,
            box_: &'a VideoFrame,
            x: f32,
            y: f32,
        ) -> Vec<Layer<'a>> {
            vec![
                Layer {
                    frame: bg,
                    transform: Transform::default(),
                    filters: bgf,
                },
                Layer {
                    frame: logo,
                    transform: Transform {
                        x: 80.0,
                        y: 70.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                Layer {
                    frame: bar,
                    transform: Transform {
                        x: 80.0,
                        y: 1360.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
                Layer {
                    frame: box_,
                    transform: Transform {
                        x,
                        y,
                        ..Transform::default()
                    },
                    filters: &[],
                },
            ]
        }
        // A slow diagonal pan: the box moves 3x1 px per frame, like a camera or talking head.
        let pos = |i: usize| {
            (
                ((i * 3) % (W as usize - 320)) as f32,
                650.0 + ((i % 120) as f32),
            )
        };

        let run = |g: &mut GpuCompositor, label: &str, frames: &[VideoFrame]| {
            for i in 0..30 {
                let (x, y) = pos(i);
                let f = &frames[i % frames.len()];
                g.compose_into(&set(&bg, bgf, &logo, &bar, f, x, y), Vec::new(), false);
            }
            let _ = g.take_pipeline_counters();
            let mut gpu_ms = 0.0f32;
            let mut gpu_n = 0u32;
            let t = std::time::Instant::now();
            for i in 0..N {
                let (x, y) = pos(i + 30);
                let f = &frames[(i + 30) % frames.len()];
                g.compose_into(&set(&bg, bgf, &logo, &bar, f, x, y), Vec::new(), false);
                if let Some(ms) = g.last_gpu_ms() {
                    gpu_ms += ms;
                    gpu_n += 1;
                }
            }
            let wall = t.elapsed().as_secs_f64() * 1000.0 / N as f64;
            let c = g.take_pipeline_counters();
            let per = |v: u64| v as f64 / N as f64;
            let gpu = if gpu_n > 0 {
                format!(" | compose GPU {:.3} ms", gpu_ms / gpu_n as f32)
            } else {
                String::new()
            };
            let tile_frames = c.damage_tile_frames.max(1) as f64;
            let fraction =
                c.damage_tiles_drawn as f64 / c.damage_canvas_tiles_sum.max(1) as f64 * 100.0;
            println!(
                "damage {label:<5} | wall {wall:6.3} ms/frame{gpu} | layer draws {:.2} | tiles {:.2}/frame ({fraction:.2}% of {}), fallbacks {:.2}, prefix hits {:.2}",
                per(c.layer_draws),
                c.damage_tiles_drawn.saturating_sub(c.damage_fallback_tiles) as f64 / tile_frames,
                c.damage_canvas_tiles,
                per(c.damage_full_fallbacks),
                per(c.prefix_hits),
            );
        };
        run(&mut none, "none", &boxes);
        run(&mut prefix, "B4", &boxes);
        run(&mut tiles, "tile", &boxes);
        // The acceptance shape: a 320x240 webcam over the same static 1440p scene.
        let cam = vec![VideoFrame::solid(320, 240, [90, 160, 220, 255])];
        run(&mut tiles, "tile240", &cam);
    }

    /// Reads one group slot back (the D1-B parity check). Test-only: the production path never
    /// reads a slot back.
    #[cfg(windows)]
    fn read_group_slot(g: &GpuCompositor, group: usize, slot: usize) -> Option<Vec<u8>> {
        let (w, h) = (g.width, g.height);
        let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = g.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("slot readback"),
            size: u64::from(row) * u64::from(h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = g.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &g.encoders[group].slots[slot],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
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
        g.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = g.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(5)),
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .ok()?
            .ok()?;
        let data = buffer.slice(..).get_mapped_range().ok()?.to_vec();
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let start = y * row as usize;
            out.extend_from_slice(&data[start..start + (w * 4) as usize]);
        }
        Some(out)
    }

    fn encoder_config(w: u32, h: u32) -> ferrous_nvenc::Config {
        ferrous_nvenc::Config {
            codec: ferrous_nvenc::Codec::H264,
            input: (w, h),
            output: (w, h),
            fps: 30,
            rate: ferrous_nvenc::Rate::Cbr(1000),
            preset: 5,
            keyframe_interval_frames: 30,
            lookahead: false,
            multipass: false,
            bframes: 0,
            b_ref: false,
        }
    }

    #[test]
    fn encoder_group_key_is_input_size_and_format_only() {
        let a = EncoderGroupKey::bgra(1920, 1080);
        assert_eq!(a, EncoderGroupKey::bgra(1920, 1080));
        assert_ne!(a, EncoderGroupKey::bgra(1280, 720));
        assert_ne!(EncoderGroupKey::bgra(1920, 1081), a);
        assert_eq!(a.format, EncoderSlotFormat::Bgra8Unorm);
        assert_eq!(a.bytes_per_frame(), 1920 * 1080 * 4);
        // A group key is a hash-map key (the compositor keeps one entry per group).
        let mut set = std::collections::HashSet::new();
        set.insert(a);
        set.insert(EncoderGroupKey::bgra(1920, 1080));
        set.insert(EncoderGroupKey::bgra(1280, 720));
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn group_policy_follows_the_d5_exclusions() {
        let config = encoder_config(1920, 1080);
        let key = EncoderGroupKey::bgra(1920, 1080);
        let opts = EncoderGroupOptions::new(false);
        assert!(group_accepts(key, &config, false, &config, opts));

        // Dynamic bitrate: never shared, even with identical static settings.
        assert!(!group_accepts(
            key,
            &config,
            false,
            &config,
            opts.with_dynamic_bitrate(true)
        ));

        // A different keyframe cadence (a replay segment) needs its own session.
        let mut replay = config.clone();
        replay.keyframe_interval_frames = 15;
        assert!(!group_accepts(key, &config, false, &replay, opts));

        // Hold-static is a property of the encoder thread, so the behaviours cannot mix.
        assert!(!group_accepts(
            key,
            &config,
            false,
            &config,
            EncoderGroupOptions::new(true)
        ));

        // A different input size is a different slot key, and a different codec is a different
        // encoding identity.
        assert!(!group_accepts(
            EncoderGroupKey::bgra(1280, 720),
            &config,
            false,
            &config,
            opts
        ));
        let mut hevc = config.clone();
        hevc.codec = ferrous_nvenc::Codec::Hevc;
        assert!(!group_accepts(key, &config, false, &hevc, opts));

        // A per-consumer GOP is excluded from the identity but still has to match the session's.
        let mut same = config.clone();
        same.keyframe_interval_frames = config.keyframe_interval_frames;
        assert!(group_accepts(key, &config, false, &same, opts));
    }

    /// P0-2 acceptance on hardware: two outputs with identical settings join one session, one
    /// canvas copy per frame reaches both, and detaching one leaves the other running.
    #[test]
    #[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
    fn hardware_encoder_group_copies_once_and_fans_out() {
        use ferrous_nvenc::share::OverflowPolicy;
        use std::time::{Duration, Instant};

        let Some(mut g) = gpu(320, 240) else { return };
        let config = encoder_config(320, 240);
        let opts = EncoderGroupOptions::new(false)
            .with_queue_capacity(32)
            .with_overflow(OverflowPolicy::DropOldest);
        let a = g
            .add_encoder(config.clone(), opts)
            .expect("first encoder consumer");
        assert!(!a.shared);
        assert_eq!(a.session_consumers, 1);
        let b = g
            .add_encoder(config.clone(), opts)
            .expect("second encoder consumer");
        assert!(b.shared, "identical settings must join the running session");
        assert_eq!(b.session_consumers, 2);
        assert_eq!(g.encoder_count(), 1, "one group, one session");

        let frame = VideoFrame::solid(320, 240, [40, 120, 200, 255]);
        let layers = [layer(&frame)];
        g.set_want_bgra(false);
        let mut pa = std::collections::BTreeMap::new();
        let mut pb = std::collections::BTreeMap::new();
        let mut fed = 0u64;
        let deadline = Instant::now() + Duration::from_secs(50);
        // Feed at least 60 frames and keep going until both consumers got a packet; the encoder may
        // be behind whenever another GPU test runs alongside this one.
        while fed < 600 && (fed < 60 || pa.is_empty() || pb.is_empty()) {
            assert!(Instant::now() < deadline, "timed out feeding the encoder");
            g.set_encode_pts(Some(fed));
            let _ = g.compose_into(&layers, Vec::new(), false);
            fed += 1;
            while let Some(p) = a.consumer.try_recv() {
                pa.insert(p.pts, p.data().to_vec());
            }
            while let Some(p) = b.consumer.try_recv() {
                pb.insert(p.pts, p.data().to_vec());
            }
            if fed >= 60 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // Give the worker a moment to collect the last pictures.
        let settle = Instant::now() + Duration::from_secs(10);
        while Instant::now() < settle && (pa.is_empty() || pb.is_empty()) {
            while let Some(p) = a.consumer.try_recv() {
                pa.insert(p.pts, p.data().to_vec());
            }
            while let Some(p) = b.consumer.try_recv() {
                pb.insert(p.pts, p.data().to_vec());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let common = *pa
            .keys()
            .find(|pts| pb.contains_key(pts))
            .expect("both consumers received a packet");
        assert_eq!(
            pa[&common], pb[&common],
            "the fan-out must be byte-identical"
        );

        let c = g.take_pipeline_counters();
        println!(
            "one session, two consumers: {} compositions, {} slot copies, {} direct composes, {} groups, {} skipped",
            c.compose_passes,
            c.encoder_slot_copies,
            c.encoder_direct_composes,
            c.encoder_groups,
            c.skipped_frames
        );
        assert_eq!(c.encoder_groups, 1, "one group for both outputs");
        assert_eq!(c.encoder_sessions, 1, "one NVENC session");
        assert_eq!(c.encoder_consumers, 2);
        assert!(
            c.encoder_slot_copies <= c.compose_passes,
            "{} copies for {} compositions: never more than one per group per frame",
            c.encoder_slot_copies,
            c.compose_passes
        );
        assert!(
            c.encoder_direct_composes + c.encoder_slot_copies + c.skipped_frames
                >= c.compose_passes,
            "every composition got its one copy (or was drawn into the slot, or skipped a busy one)"
        );
        // The free fence, not a sleep, decides reuse: the unthrottled test loop may outrun the
        // encoder (that is the skip counter, the documented back-pressure), but every recorded copy
        // still belongs to a slot the fence said was free.
        assert!(
            a.stats.frames.load(Ordering::Relaxed) > 0,
            "the encoder encoded something"
        );

        // Detaching one output leaves the other running on the same session.
        a.consumer.detach();
        let before = b.consumer.received();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pts = fed;
        while b.consumer.received() == before && Instant::now() < deadline {
            g.set_encode_pts(Some(pts));
            let _ = g.compose_into(&layers, Vec::new(), false);
            while b.consumer.try_recv().is_some() {}
            pts += 1;
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(g.encoder_count(), 1, "the shared group stays");
        assert!(
            b.consumer.received() > before,
            "the remaining consumer keeps receiving"
        );

        b.consumer.detach();
        // With the last consumer gone the hub asks the session to stop; the next tick reaps it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while g.encoder_count() > 0 && Instant::now() < deadline {
            g.encoders_tick(pts);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(g.encoder_count(), 0, "the last detach closes the session");
        let c = g.take_pipeline_counters();
        assert_eq!(c.encoder_groups, 0);
        assert_eq!(c.encoder_sessions, 0);
    }

    /// D5/B1: a dynamic-bitrate output never joins a running *session* even when its static
    /// settings match, but it reads the same picture: one conversion group, two sessions.
    #[test]
    #[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
    fn hardware_dynamic_bitrate_gets_its_own_session_and_shares_the_conversion() {
        use std::time::Instant;

        let Some(mut g) = gpu(320, 240) else { return };
        let config = encoder_config(320, 240);
        let opts = EncoderGroupOptions::new(false).with_queue_capacity(8);
        let shared = g.add_encoder(config.clone(), opts).expect("shared output");
        let dynamic = g
            .add_encoder(config.clone(), opts.with_dynamic_bitrate(true))
            .expect("dynamic-bitrate output");
        assert!(!dynamic.shared, "it cannot join the running session");
        assert_eq!(
            g.encoder_count(),
            1,
            "one conversion group: the picture is the same"
        );

        let frame = VideoFrame::solid(320, 240, [40, 120, 200, 255]);
        let layers = [layer(&frame)];
        g.set_want_bgra(false);
        let mut got_shared = 0;
        let mut got_dynamic = 0;
        for pts in 0..20 {
            g.set_encode_pts(Some(pts));
            let _ = g.compose_into(&layers, Vec::new(), false);
            while shared.consumer.try_recv().is_some() {
                got_shared += 1;
            }
            while dynamic.consumer.try_recv().is_some() {
                got_dynamic += 1;
            }
            // Pace it so both sessions keep up and the copy count is about the group, not skips.
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let c = g.take_pipeline_counters();
        assert_eq!(c.encoder_groups, 1, "one conversion ring");
        assert_eq!(c.encoder_sessions, 2, "two encoding identities");
        println!(
            "D5 + B1: {} compositions -> {} conversions, {} copies, {} blits, {} groups, {} sessions",
            c.compose_passes,
            c.encoder_conversions,
            c.encoder_slot_copies,
            c.video_processor_blits,
            c.encoder_groups,
            c.encoder_sessions
        );
        assert!(
            c.encoder_slot_copies <= c.compose_passes,
            "{} copies for {} compositions: one per conversion group, not one per session",
            c.encoder_slot_copies,
            c.compose_passes
        );
        assert!(
            c.encoder_conversions <= c.compose_passes,
            "{} conversions queued for {} compositions",
            c.encoder_conversions,
            c.compose_passes
        );
        assert!(
            got_shared > 0 && got_dynamic > 0,
            "both sessions encoded: {got_shared} and {got_dynamic} packets"
        );
        drop(shared);
        drop(dynamic);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while g.encoder_count() > 0 && Instant::now() < deadline {
            g.encoders_tick(0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(g.encoder_count(), 0);
    }

    /// B1 acceptance on hardware: a stream and a record with different encoding profiles at the
    /// same size share **one** conversion and run **two** sessions. Every frame is one
    /// `VideoProcessorBlt`, both consumers get packets, and the second session (a deeper
    /// look-ahead/B-frame pool) grows the ring without corrupting the first.
    #[test]
    #[ignore = "needs an NVIDIA GPU (NVENC) and a D3D12 compositor"]
    fn hardware_two_profiles_share_one_conversion() {
        use ferrous_nvenc::share::OverflowPolicy;
        use std::time::{Duration, Instant};

        let Some(mut g) = gpu(640, 360) else { return };
        // A live stream: no look-ahead, no B-frames, multipass off.
        let mut live = encoder_config(640, 360).live_defaults();
        live.keyframe_interval_frames = 60;
        // A recording: look-ahead, B-frames and multipass on. Same size and canvas, different
        // encoding identity, so it must be a second session and share the conversion.
        let mut record = encoder_config(640, 360).recording_defaults();
        record.keyframe_interval_frames = 60;
        let record_pool = record.input_pool_size();
        assert_ne!(
            ferrous_nvenc::share::ConfigHash::of(&live),
            ferrous_nvenc::share::ConfigHash::of(&record),
            "the test needs two distinct encoding identities"
        );
        let opts = EncoderGroupOptions::new(false)
            .with_queue_capacity(32)
            .with_overflow(OverflowPolicy::DropOldest);
        let a = g.add_encoder(live, opts).expect("stream session");
        let b = g.add_encoder(record, opts).expect("record session");
        assert!(!b.shared, "a different encoding identity is a new session");
        assert_eq!(g.encoder_count(), 1, "one conversion group");
        assert_eq!(g.encoders[0].sessions.len(), 2, "two sessions");
        // The stream's pool is 3 NV12 inputs (the formula's 2 is floored; F2), and the record's
        // look-ahead profile grows the shared ring to its own pool (8 look-ahead + 2), and both
        // sessions then read those slots.
        assert!(
            g.encoders[0].ring.depth() >= record_pool,
            "the ring grew to the deepest session pool ({} slots)",
            g.encoders[0].ring.depth()
        );

        let frame = VideoFrame::solid(640, 360, [40, 120, 200, 255]);
        let layers = [layer(&frame)];
        g.set_want_bgra(false);
        let mut pa = std::collections::BTreeSet::new();
        let mut pb = std::collections::BTreeSet::new();
        let fed = 80u64;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut pts = 0u64;
        while pts < fed || pa.is_empty() || pb.is_empty() {
            assert!(
                Instant::now() < deadline,
                "timed out feeding the encoders: {} frames fed, stream {} packets, record {} packets; ring {} conversions, {} dropped; skipped {} + {}",
                pts,
                pa.len(),
                pb.len(),
                g.encoders[0].ring.conversions(),
                g.encoders[0].ring.dropped(),
                a.stats.skipped.load(Ordering::Relaxed),
                b.stats.skipped.load(Ordering::Relaxed)
            );
            g.set_encode_pts(Some(pts));
            let _ = g.compose_into(&layers, Vec::new(), false);
            pts += 1;
            while let Some(p) = a.consumer.try_recv() {
                pa.insert(p.pts);
            }
            while let Some(p) = b.consumer.try_recv() {
                pb.insert(p.pts);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(g.encoders[0].sessions.len(), 2, "two sessions, one ring");
        // `video_processor_blits` trails the render thread (it is read from the conversion ring):
        // wait for the ring to go quiet so the work counters describe every fed frame.
        let quiet = Instant::now() + Duration::from_secs(10);
        let mut last = u64::MAX;
        while Instant::now() < quiet {
            let ring = &g.encoders[0].ring;
            let done = ring.conversions() + ring.dropped();
            if done == last && done > 0 {
                break;
            }
            last = done;
            std::thread::sleep(Duration::from_millis(100));
        }
        let c = g.take_pipeline_counters();
        println!(
            "B1: {} compositions, {} conversions, {} vp blits, {} slot copies, {} dropped, {} groups, {} sessions, packets {} + {} | vram {:.1} MB (BGRA slots {:.1}, NV12 ring {:.1})",
            c.compose_passes,
            c.encoder_conversions,
            c.video_processor_blits,
            c.encoder_slot_copies,
            c.encoder_dropped_frames,
            c.encoder_groups,
            c.encoder_sessions,
            pa.len(),
            pb.len(),
            c.vram_bytes as f64 / (1024.0 * 1024.0),
            c.vram_encoder_bytes as f64 / (1024.0 * 1024.0),
            c.vram_nv12_bytes as f64 / (1024.0 * 1024.0)
        );
        assert_eq!(c.encoder_groups, 1, "one BGRA→NV12 conversion ring");
        assert_eq!(c.encoder_sessions, 2, "two NVENC sessions");
        assert_eq!(
            c.encoder_conversions, c.encoder_slot_copies,
            "every fed frame queued exactly one conversion, whatever the session count"
        );
        assert_eq!(
            c.video_processor_blits, c.encoder_conversions,
            "every queued conversion ran; no extra per-session blit"
        );
        assert!(
            !pa.is_empty() && !pb.is_empty(),
            "both consumers received packets: {} and {}",
            pa.len(),
            pb.len()
        );
        // The two sessions see the same frames: the record's packets include the stream's timeline.
        assert!(
            pa.iter().any(|pts| pb.contains(pts)),
            "the two sessions consumed the same converted pictures"
        );

        drop(a);
        drop(b);
        let deadline = Instant::now() + Duration::from_secs(15);
        while g.encoder_count() > 0 && Instant::now() < deadline {
            g.encoders_tick(0);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(g.encoder_count(), 0);
    }

    /// D1-B prototype: with `FERROUS_ENCODER_SLOT_SHARED=1` and a single consumer group, the frame
    /// is composed straight into the group's slot and no canvas copy is made.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs an NVIDIA GPU (NVENC) and FERROUS_ENCODER_SLOT_SHARED=1"]
    fn hardware_slot_shared_composes_without_a_copy() {
        if !slot_shared_enabled() {
            eprintln!("set FERROUS_ENCODER_SLOT_SHARED=1 to run the D1-B prototype");
            return;
        }
        use std::time::{Duration, Instant};

        let Some(mut g) = gpu(1920, 1080) else { return };
        assert!(g.slot_shared, "the flag is read at construction");
        let config = encoder_config(1920, 1080);
        let a = g
            .add_encoder(
                config,
                EncoderGroupOptions::new(false).with_queue_capacity(32),
            )
            .expect("encoder consumer");
        assert!(a.slot_shared);

        // `want_bgra` on would need the private canvas; the engine turns it off for encoder-only
        // frames, which is the shape this prototype targets.
        let frame = VideoFrame::solid(1920, 1080, [40, 120, 200, 255]);
        let layers = [layer(&frame)];
        g.set_want_bgra(false);
        let sink = a.consumer;
        let mut packets = 0u64;
        let mut compose_time = Duration::ZERO;
        let deadline = Instant::now() + Duration::from_secs(50);
        for pts in 0..20u64 {
            assert!(Instant::now() < deadline, "timed out feeding the encoder");
            g.set_encode_pts(Some(pts));
            let t = Instant::now();
            let _ = g.compose_into(&layers, Vec::new(), false);
            compose_time += t.elapsed();
            while sink.try_recv().is_some() {
                packets += 1;
            }
            // Pace it: the measurement is about the copy, not about the encoder being behind (a busy
            // slot falls back to the canvas + copy path, which is correct but not what we measure).
            std::thread::sleep(Duration::from_millis(20));
        }
        let c = g.take_pipeline_counters();
        println!(
            "D1-B: {} compositions, {} direct, {} slot copies, {} canvas copies, {} packets, {:.3} ms/compose",
            c.compose_passes,
            c.encoder_direct_composes,
            c.encoder_slot_copies,
            c.canvas_copies,
            packets,
            compose_time.as_secs_f64() * 1000.0 / c.compose_passes.max(1) as f64
        );
        assert_eq!(
            c.encoder_direct_composes, c.compose_passes,
            "every composed frame went into the slot"
        );
        assert_eq!(c.encoder_slot_copies, 0, "no canvas -> slot copy at all");
        assert_eq!(c.canvas_copies, 0);
        assert!(packets > 0, "the encoder produced packets");

        // Parity: the slot holds the whole picture the composite pass drew (a slot may be written by
        // any of the last frames, and all frames here are the same solid colour).
        let expected = [40u8, 120, 200, 255];
        let mut checked = 0;
        for slot in 0..g.encoders[0].slots.len() {
            let pixels = read_group_slot(&g, 0, slot).expect("slot read-back");
            assert_eq!(pixels.len(), 1920 * 1080 * 4);
            assert!(
                pixels.as_chunks::<4>().0.iter().all(|p| p == &expected),
                "slot {slot} holds the composed picture"
            );
            checked += 1;
        }
        assert_eq!(checked, 3, "all three encoder slots were reachable");

        sink.detach();
        let deadline = Instant::now() + Duration::from_secs(10);
        while g.encoder_count() > 0 && Instant::now() < deadline {
            g.encoders_tick(20);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

// ---------------------------------------------------------------------------
// Shared preview GPU test: compose a known pattern, read it back on a second
// D3D11 device, and assert byte-for-byte parity (the spike's verifier shape).
// ---------------------------------------------------------------------------
#[cfg(all(test, windows))]
mod shared_preview_tests {
    use super::*;
    use crate::shared::SharedPreviewFormat;
    use windows::core::Interface;
    use windows::Win32::Foundation::{HANDLE, LUID};
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Direct3D12::{
        ID3D12InfoQueue, D3D12_MESSAGE_SEVERITY_CORRUPTION, D3D12_MESSAGE_SEVERITY_ERROR,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};

    const W: u32 = 128;
    const H: u32 = 64;

    fn luid_from_i64(value: i64) -> LUID {
        LUID {
            LowPart: value as u32,
            HighPart: (value >> 32) as i32,
        }
    }

    /// This test's own DX12 device, created under [`device_creation_lock`](super::device_creation_lock).
    ///
    /// The lock matters: in a debug build wgpu enables the process-global D3D12 debug layer for
    /// every instance, and a device created while another test is enabling it gets a half-registered
    /// layer that rejects valid descriptor handles and aborts the process with `0x87D`.
    fn preview_test_device(label: &str) -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
        let _creating = super::device_creation_lock();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::debugging(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter =
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            })) {
                Ok(adapter) => adapter,
                Err(error) => {
                    eprintln!("skip shared preview test: no DX12 adapter ({error})");
                    return None;
                }
            };
        let (device, queue) =
            match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some(label),
                ..Default::default()
            })) {
                Ok(pair) => pair,
                Err(error) => {
                    eprintln!("skip shared preview test: no DX12 device ({error})");
                    return None;
                }
            };
        Some((adapter, device, queue))
    }

    struct D3d11Readback {
        _device: ID3D11Device,
        context: ID3D11DeviceContext,
        context4: ID3D11DeviceContext4,
        shared: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        fence: ID3D11Fence,
        height: u32,
    }

    impl D3d11Readback {
        fn new(luid: LUID, handle: HANDLE, fence_handle: HANDLE) -> anyhow::Result<Self> {
            let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }?;
            let adapter: IDXGIAdapter = unsafe { factory.EnumAdapterByLuid(luid) }
                .map_err(|error| anyhow::anyhow!("EnumAdapterByLuid: {error}"))?;
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            }?;
            let device = device.ok_or_else(|| anyhow::anyhow!("no D3D11 device"))?;
            let context = context.ok_or_else(|| anyhow::anyhow!("no D3D11 context"))?;
            let device1: ID3D11Device1 = device.cast()?;
            let shared: ID3D11Texture2D = unsafe { device1.OpenSharedResource1(handle) }
                .map_err(|error| anyhow::anyhow!("OpenSharedResource1: {error}"))?;
            let device5: ID3D11Device5 = device.cast()?;
            let context4: ID3D11DeviceContext4 = context.cast()?;
            let mut fence: Option<ID3D11Fence> = None;
            unsafe { device5.OpenSharedFence(fence_handle, &mut fence) }?;
            let fence = fence.ok_or_else(|| anyhow::anyhow!("no D3D11 fence"))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { shared.GetDesc(&mut desc) };
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) }?;
            let staging = staging.ok_or_else(|| anyhow::anyhow!("no staging texture"))?;
            Ok(Self {
                _device: device,
                context,
                context4,
                shared,
                staging,
                fence,
                height: desc.Height,
            })
        }

        /// Wait for the producer, copy to staging, and map. Returns (row pitch, bytes).
        fn read(&self, value: u64) -> anyhow::Result<(u32, Vec<u8>)> {
            unsafe {
                self.context4.Wait(&self.fence, value)?;
                self.context.CopyResource(&self.staging, &self.shared);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let pitch = mapped.RowPitch;
                let len = pitch as usize * self.height as usize;
                let mut data = vec![0u8; len];
                std::ptr::copy_nonoverlapping(mapped.pData as *const u8, data.as_mut_ptr(), len);
                self.context.Unmap(&self.staging, 0);
                Ok((pitch, data))
            }
        }

        fn release(&self, value: u64) -> anyhow::Result<()> {
            unsafe {
                self.context4.Signal(&self.fence, value)?;
                self.context.Flush();
            }
            Ok(())
        }

        fn pixel(data: &[u8], pitch: u32, x: u32, y: u32) -> &[u8] {
            let offset = y as usize * pitch as usize + x as usize * 4;
            &data[offset..offset + 4]
        }
    }

    fn pattern_frame(bar_x: u32) -> VideoFrame {
        let mut data = vec![0u8; (W * H * 4) as usize];
        for y in 0..H {
            for x in 0..W {
                let color: [u8; 4] = if (bar_x..bar_x + 8).contains(&x) {
                    // Yellow.
                    [0, 255, 255, 255]
                } else if x < W / 2 && y < H / 2 {
                    // Red.
                    [0, 0, 255, 255]
                } else if x >= W / 2 && y < H / 2 {
                    // Green.
                    [0, 255, 0, 255]
                } else if x < W / 2 {
                    // Blue.
                    [255, 0, 0, 255]
                } else {
                    // White.
                    [255, 255, 255, 255]
                };
                let i = ((y * W + x) * 4) as usize;
                data[i..i + 4].copy_from_slice(&color);
            }
        }
        VideoFrame::new(W, H, data)
    }

    #[test]
    fn shared_canvas_matches_the_compositor_readback_and_the_known_pattern() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-preview-test")
        else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip shared preview test: {error:#}");
                return;
            }
        };
        if let Err(reason) = compositor.shared_preview_supported() {
            eprintln!("skip shared preview test: {reason}");
            return;
        }
        compositor
            .enable_shared_preview(SharedPreviewFormat::Bgra8)
            .expect("shared ring");
        let vram = compositor.shared_preview_vram().expect("ring vram");
        assert_eq!(vram, u64::from(W) * u64::from(H) * 4 * 3);

        // Optional D3D12 validation: the debug instance requests the debug layer; if the runtime
        // exposes ID3D12InfoQueue, count new error/corruption messages during the run.
        let info_queue: Option<ID3D12InfoQueue> = unsafe {
            compositor
                .device
                .as_hal::<wgpu::hal::api::Dx12>()
                .and_then(|hal| hal.raw_device().cast::<ID3D12InfoQueue>().ok())
        };
        if let Some(queue) = &info_queue {
            unsafe { queue.ClearStoredMessages() };
        }

        compositor.set_shared_preview_live(true);
        let mut readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        for frame_no in 0..6u32 {
            let frame = pattern_frame(frame_no * 8);
            let layer = Layer {
                frame: &frame,
                transform: Transform::default(),
                filters: &[],
            };
            let out = compositor.compose_into(&[layer], Vec::new(), false);
            let meta = compositor.shared_preview().expect("published slot");
            assert_eq!((meta.width, meta.height), (W, H));
            assert_eq!(meta.ring_size, 3);
            assert_eq!(meta.slot, frame_no % 3);
            // The generation counter is process-wide and other shared-preview tests may create
            // rings concurrently, so only require a real generation.
            assert!(meta.generation >= 1);
            // Per-slot fence values are disjoint: producer signals odd, consumer frees even.
            let cycle = u64::from(frame_no / 3);
            assert_eq!(meta.signal_value, 2 * cycle + 1);
            assert_eq!(meta.free_value, meta.signal_value + 1);

            let luid = luid_from_i64(meta.luid);
            let reader = readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid,
                        HANDLE(meta.handle as *mut _),
                        HANDLE(meta.fence_handle as *mut _),
                    )
                    .expect("open the shared texture and fence on D3D11")
                });
            let (pitch, pixels) = reader
                .read(meta.signal_value)
                .expect("wait, copy and map the shared frame");

            // Every byte of every pixel must match the compositor's own BGRA read-back.
            let mut mismatched = 0usize;
            for y in 0..H {
                for x in 0..W {
                    let expected = &out.data[((y * W + x) * 4) as usize..][..4];
                    let actual = D3d11Readback::pixel(&pixels, pitch, x, y);
                    if expected != actual {
                        mismatched += 1;
                    }
                }
            }
            assert_eq!(
                mismatched, 0,
                "frame {frame_no}: {mismatched} pixels differ between the shared canvas and the compositor"
            );

            // Analytic check: the quadrants and the moving yellow bar are exactly as composed.
            // `W/2 - 8` stays clear of the bar's 0..48 sweep.
            assert_eq!(
                D3d11Readback::pixel(&pixels, pitch, W / 2 - 8, H / 4),
                &[0, 0, 255, 255]
            );
            assert_eq!(
                D3d11Readback::pixel(&pixels, pitch, 3 * W / 4, H / 4),
                &[0, 255, 0, 255]
            );
            assert_eq!(
                D3d11Readback::pixel(&pixels, pitch, W / 2 - 8, 3 * H / 4),
                &[255, 0, 0, 255]
            );
            assert_eq!(
                D3d11Readback::pixel(&pixels, pitch, 3 * W / 4, 3 * H / 4),
                &[255, 255, 255, 255]
            );
            assert_eq!(
                D3d11Readback::pixel(&pixels, pitch, frame_no * 8 + 4, 10),
                &[0, 255, 255, 255]
            );

            reader.release(meta.free_value).expect("release the slot");
        }

        // Let the queue drain so the debug layer has seen every command list.
        let _ = compositor.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(2)),
        });
        if let Some(queue) = info_queue {
            let count = unsafe { queue.GetNumStoredMessages() };
            let mut errors = Vec::new();
            for index in 0..count {
                let mut len = 0usize;
                unsafe { queue.GetMessage(index, None, &mut len) }.expect("message size");
                let mut bytes = vec![0u8; len];
                let message =
                    bytes.as_mut_ptr() as *mut windows::Win32::Graphics::Direct3D12::D3D12_MESSAGE;
                unsafe { queue.GetMessage(index, Some(message), &mut len) }.expect("message");
                let message = unsafe { &*message };
                if message.Severity == D3D12_MESSAGE_SEVERITY_ERROR
                    || message.Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION
                {
                    let text = unsafe {
                        std::slice::from_raw_parts(
                            message.pDescription,
                            message.DescriptionByteLength,
                        )
                    };
                    errors.push(
                        String::from_utf8_lossy(text)
                            .trim_end_matches('\0')
                            .to_owned(),
                    );
                }
            }
            assert!(
                errors.is_empty(),
                "D3D12 validation errors during the shared preview run: {errors:?}"
            );
        } else {
            eprintln!(
                "note: ID3D12InfoQueue is unavailable; parity checked without the debug layer"
            );
        }

        // Drop the consumer handles before the producer ring goes away.
        drop(readers);
        compositor.disable_shared_preview();
    }

    /// B3 + shared preview: a static background with a small moving box, published through the
    /// shared ring every frame. The shared texture must match the compositor's read-back byte for
    /// byte, including every pixel in the untouched tiles.
    #[test]
    fn shared_canvas_matches_tile_composition() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-tile-test") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip shared preview test: {error:#}");
                return;
            }
        };
        if let Err(reason) = compositor.shared_preview_supported() {
            eprintln!("skip shared preview test: {reason}");
            return;
        }
        compositor
            .enable_shared_preview(SharedPreviewFormat::Bgra8)
            .expect("shared ring");
        compositor.set_shared_preview_live(true);
        let bg = pattern_frame(16);
        let box_ = VideoFrame::solid(8, 8, [30, 90, 200, 255]);
        let mut readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        for i in 0..10u32 {
            let layers = [
                Layer {
                    frame: &bg,
                    transform: Transform::default(),
                    filters: &[],
                },
                Layer {
                    frame: &box_,
                    transform: Transform {
                        x: 4.0 + i as f32 * 4.0,
                        y: 4.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
            ];
            let out = compositor.compose_into(&layers, Vec::new(), false);
            let meta = compositor.shared_preview().expect("published slot");
            let r = readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta.luid),
                        HANDLE(meta.handle as *mut _),
                        HANDLE(meta.fence_handle as *mut _),
                    )
                    .expect("open the shared texture and fence on D3D11")
                });
            let (pitch, pixels) = r
                .read(meta.signal_value)
                .expect("wait, copy and map the shared frame");
            let mut mismatched = 0usize;
            for y in 0..H {
                for x in 0..W {
                    let expected = &out.data[((y * W + x) * 4) as usize..][..4];
                    if expected != D3d11Readback::pixel(&pixels, pitch, x, y) {
                        mismatched += 1;
                    }
                }
            }
            assert_eq!(mismatched, 0, "tile frame {i}: shared canvas differs");
            r.release(meta.free_value).expect("release the slot");
        }
        let c = compositor.take_pipeline_counters();
        assert!(
            c.damage_tile_frames >= 6,
            "the shared-preview run should tile after the prefix build: {c:?}"
        );
        drop(readers);
        compositor.disable_shared_preview();
    }

    /// The consumer holds slot 0 past its first frame. After the other two slots cycle, the
    /// producer must stage a GPU wait on slot 0's `free_value` instead of reusing the texture.
    /// Signalling free then lets the queued frame complete and the slot is reused with new values.
    #[test]
    fn shared_preview_reuse_waits_for_the_consumer_free_value() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-shared-fence-test")
        else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip shared preview test: {error:#}");
                return;
            }
        };
        if let Err(reason) = compositor.shared_preview_supported() {
            eprintln!("skip shared preview test: {reason}");
            return;
        }
        compositor
            .enable_shared_preview(SharedPreviewFormat::Bgra8)
            .expect("shared ring");
        compositor.set_shared_preview_live(true);

        let bg = pattern_frame(16);
        let box_ = VideoFrame::solid(8, 8, [30, 90, 200, 255]);
        let mut readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        let mut held_frames: Vec<(u64, u32, u64)> = Vec::new();

        // Frames 0..2: read each slot but deliberately do not signal free yet.
        let hold_layer = |x: f32| {
            [
                Layer {
                    frame: &bg,
                    transform: Transform::default(),
                    filters: &[],
                },
                Layer {
                    frame: &box_,
                    transform: Transform {
                        x,
                        y: 4.0,
                        ..Transform::default()
                    },
                    filters: &[],
                },
            ]
        };
        let _out0 = compositor.compose_into(&hold_layer(4.0), Vec::new(), false);
        let meta0 = compositor.shared_preview().expect("frame 0 published");
        assert_eq!(
            (meta0.slot, meta0.signal_value, meta0.free_value),
            (0, 1, 2)
        );
        // The GPU tests bypass `Engine::acquire_shared_preview`, so mark the slot acquired the
        // same way it does: otherwise the producer treats it as never handed out.
        meta0
            .slot_acquired
            .fetch_max(meta0.signal_value, std::sync::atomic::Ordering::AcqRel);
        {
            let reader = readers
                .entry((meta0.generation, meta0.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta0.luid),
                        HANDLE(meta0.handle as *mut _),
                        HANDLE(meta0.fence_handle as *mut _),
                    )
                    .expect("open the shared texture and fence on D3D11")
                });
            reader.read(meta0.signal_value).expect("read frame 0");
        }
        held_frames.push((meta0.generation, meta0.slot, meta0.free_value));

        // Frames 1 and 2 use the other slots; hold them too.
        for i in 1..3u32 {
            let _out =
                compositor.compose_into(&hold_layer(4.0 + i as f32 * 4.0), Vec::new(), false);
            let meta = compositor.shared_preview().expect("frame published");
            assert_eq!(meta.slot, i);
            meta.slot_acquired
                .fetch_max(meta.signal_value, std::sync::atomic::Ordering::AcqRel);
            let reader = readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta.luid),
                        HANDLE(meta.handle as *mut _),
                        HANDLE(meta.fence_handle as *mut _),
                    )
                    .expect("open the shared texture and fence on D3D11")
                });
            reader.read(meta.signal_value).expect("read frame");
            held_frames.push((meta.generation, meta.slot, meta.free_value));
        }

        // Frame 3 lands on slot 0 again. Slot 0 is acquired but not free, so prepare must stage
        // a wait on free_value=2 before overwriting it. Release it from another thread while the
        // synchronous read-back waits, exactly like a live Qt consumer would.
        let free0 = meta0.free_value;
        let luid0 = meta0.luid;
        let texture0 = meta0.handle;
        let fence0 = meta0.fence_handle;
        let (out_last, meta3) = std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let signaler = D3d11Readback::new(
                    luid_from_i64(luid0),
                    HANDLE(texture0 as *mut _),
                    HANDLE(fence0 as *mut _),
                )
                .expect("open slot 0 to signal free");
                signaler.release(free0).expect("release frame 0");
            });
            let out = compositor.compose_into(&hold_layer(16.0), Vec::new(), false);
            let meta = compositor.shared_preview().expect("frame 3 published");
            (out, meta)
        });
        assert_eq!(meta3.slot, 0);
        assert_eq!((meta3.signal_value, meta3.free_value), (3, 4));
        meta3
            .slot_acquired
            .fetch_max(meta3.signal_value, std::sync::atomic::Ordering::AcqRel);
        let waits = compositor.shared_rings[CanvasTarget::Program.index()]
            .as_ref()
            .map(|t| &t.ring)
            .expect("ring")
            .wait_count();
        assert!(
            waits >= 1,
            "producer did not wait for the consumer's free value"
        );

        // Slot 0 was released by the thread above; release the other held slots too.
        for (generation, slot, free) in &held_frames {
            if *slot == meta0.slot {
                continue;
            }
            readers
                .get(&(*generation, *slot))
                .expect("held slot reader")
                .release(*free)
                .expect("release held frame");
        }
        let reader = readers
            .get(&(meta0.generation, meta0.slot))
            .expect("slot 0 reader");
        let (pitch, pixels) = reader.read(meta3.signal_value).expect("read frame 3");
        let mut mismatched = 0usize;
        for y in 0..H {
            for x in 0..W {
                let expected = &out_last.data[((y * W + x) * 4) as usize..][..4];
                if expected != D3d11Readback::pixel(&pixels, pitch, x, y) {
                    mismatched += 1;
                }
            }
        }
        assert_eq!(mismatched, 0, "reused slot differs from the compositor");
        reader.release(meta3.free_value).expect("release frame 3");

        drop(readers);
        compositor.disable_shared_preview();
    }

    /// M2 stage 2 fix: a compositor that goes away leaves no ring behind unless a consumer holds a
    /// lease on it, and a held ring is freed as soon as the lease is released and the keeper pruned.
    #[test]
    fn a_dropped_compositor_keeps_only_leased_rings() {
        let mut generations = Vec::new();
        let mut lease = None;
        for leased in [false, true] {
            let Some((adapter, device, queue)) = preview_test_device("ferrous-retire-test") else {
                return;
            };
            let mut compositor =
                match GpuCompositor::from_device(&adapter, device, queue, W, H, false) {
                    Ok(compositor) => compositor,
                    Err(error) => {
                        eprintln!("skip retire test: {error:#}");
                        return;
                    }
                };
            if compositor.shared_preview_supported().is_err() {
                eprintln!("skip retire test: not Direct3D 12");
                return;
            }
            compositor
                .enable_shared_preview(SharedPreviewFormat::Bgra8)
                .expect("shared ring");
            let ring = compositor.shared_rings[CanvasTarget::Program.index()]
                .as_ref()
                .map(|t| &t.ring)
                .expect("ring");
            generations.push(ring.generation());
            if leased {
                let held = ring.lifetime();
                held.acquire();
                lease = Some(held);
            }
            drop(compositor);
        }
        let kept = retired_shared_rings();
        assert!(
            !kept.iter().any(|r| r.generation == generations[0]),
            "an unleased ring must be gone with its compositor: {kept:?}"
        );
        assert!(
            kept.iter()
                .any(|r| r.generation == generations[1] && r.users == 1),
            "a leased ring must be kept with its lease: {kept:?}"
        );
        lease.expect("lease").release();
        let kept = prune_retired_shared_rings();
        assert!(
            !kept.iter().any(|r| r.generation == generations[1]),
            "a released ring must be freed by the prune: {kept:?}"
        );
    }

    /// M2 stage 2 fix: the teardown of a destroyed device runs its poll, and leaves a lent device
    /// alone.
    #[test]
    fn teardown_after_loss_polls_an_owned_device_and_spares_a_lent_one() {
        for lent in [false, true] {
            let Some((adapter, device, queue)) = preview_test_device("ferrous-teardown-test")
            else {
                return;
            };
            let compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, lent) {
                Ok(compositor) => compositor,
                Err(error) => {
                    eprintln!("skip teardown test: {error:#}");
                    return;
                }
            };
            if !lent {
                compositor.force_device_loss();
            }
            let teardown = compositor.teardown_after_loss();
            assert_eq!(teardown.lent, lent, "{teardown:?}");
            assert_eq!(teardown.polled, !lent, "{teardown:?}");
            if !lent {
                assert!(
                    matches!(teardown.poll_result, "queue-empty" | "wait-succeeded"),
                    "an idle destroyed device drains at once: {teardown:?}"
                );
            }
        }
    }

    fn layer_of(frame: &VideoFrame) -> Layer<'_> {
        Layer {
            frame,
            transform: Transform::default(),
            filters: &[],
        }
    }

    /// A layer drawn at its own place with a filter plan (so a test can rebuild the identical or a
    /// changed layer for each tick: [`Layer`] is not `Copy`).
    fn filtered_layer<'a>(
        frame: &'a VideoFrame,
        plan: &'a [crate::filters::GpuFilter],
    ) -> Layer<'a> {
        Layer {
            frame,
            transform: Transform::default(),
            filters: plan,
        }
    }

    /// Two targets on one compositor: each publishes its own scene into its own ring under its own
    /// generation, and reading one back does not disturb the other. This is the program/pane
    /// independence the studio pane relies on.
    #[test]
    fn two_targets_publish_their_own_scene_and_generation() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-two-targets") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip two-target test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip two-target test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
            .expect("program ring");
        compositor
            .enable_shared_target_for(CanvasTarget::Preview, SharedPreviewFormat::Bgra8, 2)
            .expect("preview ring");
        assert_eq!(compositor.shared_target_consumers(CanvasTarget::Preview), 2);
        assert_eq!(compositor.shared_target_consumers(CanvasTarget::Program), 1);

        // The program target: the known pattern (top-left is red).
        let program = pattern_frame(16);
        compositor.set_shared_preview_live(true);
        let _ = compositor.compose_into(&[layer_of(&program)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        let program_meta = compositor
            .shared_target(CanvasTarget::Program)
            .expect("program publication");

        // The preview target: a solid colour through the side render.
        let preview_frame = VideoFrame::solid(W, H, [30, 60, 90, 255]);
        let preview_meta = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&preview_frame)])
            .expect("preview publication");
        assert_ne!(
            preview_meta.generation, program_meta.generation,
            "every target holds its own generation"
        );
        assert_eq!(preview_meta.consumers, 2);
        assert_eq!(preview_meta.consumer_index, 0);
        assert_eq!(
            compositor
                .shared_target(CanvasTarget::Program)
                .expect("program publication")
                .generation,
            program_meta.generation,
            "a preview compose does not replace the program publication"
        );

        let luid = luid_from_i64(program_meta.luid);
        let read = |meta: &SharedPreview| {
            let reader = D3d11Readback::new(
                luid,
                HANDLE(meta.handle as *mut _),
                HANDLE(meta.fence_handle as *mut _),
            )
            .expect("open the published ring on D3D11");
            let (pitch, data) = reader.read(meta.signal_value).expect("read the slot");
            let px = D3d11Readback::pixel(&data, pitch, 4, 4).to_vec();
            reader
                .release(meta.free_value)
                .expect("signal the slot free");
            px
        };
        assert_eq!(
            read(&program_meta),
            [0, 0, 255, 255],
            "the program ring holds the program scene (red)"
        );
        assert_eq!(
            read(&preview_meta),
            [30, 60, 90, 255],
            "the preview ring holds the preview scene (its own compose)"
        );
    }

    /// The "vertical" target is the vertical renderer's program ring: it is allocated at the
    /// vertical canvas size (90x160 here, not the main canvas's 128x64), and that renderer's own
    /// compose — not an extra pass, not the main picture — is what the ring holds.
    #[test]
    fn the_vertical_target_is_allocated_at_the_vertical_canvas_size() {
        const VW: u32 = 90;
        const VH: u32 = 160;
        let Some((adapter, device, queue)) = preview_test_device("ferrous-vertical-target") else {
            return;
        };
        let mut vertical = match GpuCompositor::from_device(&adapter, device, queue, VW, VH, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip vertical-target test: {error:#}");
                return;
            }
        };
        if vertical.shared_preview_supported().is_err() {
            eprintln!("skip vertical-target test: not Direct3D 12");
            return;
        }
        vertical
            .enable_shared_target(CanvasTarget::Vertical, SharedPreviewFormat::Bgra8)
            .expect("vertical ring");
        assert_eq!(
            vertical.size(),
            (VW, VH),
            "the vertical renderer composes at the vertical canvas size"
        );
        assert_eq!(
            vertical.shared_target_consumers(CanvasTarget::Vertical),
            1,
            "the ring is enabled on the vertical renderer"
        );
        assert!(
            vertical
                .shared_target_vram(CanvasTarget::Vertical)
                .is_some(),
            "slots allocated at 90x160, the vertical canvas size"
        );

        // The ring is the consumer: no BGRA read-back, one compose (the publication itself).
        vertical.set_want_bgra(false);
        let before = vertical.take_pipeline_counters();
        let frame = VideoFrame::solid(VW, VH, [7, 8, 9, 255]);
        vertical.set_shared_target_live(Some(CanvasTarget::Vertical));
        let out = vertical.compose_into(&[layer_of(&frame)], Vec::new(), false);
        vertical.set_shared_target_live(None);
        let after = vertical.take_pipeline_counters();
        assert!(
            out.data.is_empty(),
            "no CPU read-back while the ring shows the picture"
        );
        assert_eq!(after.readbacks - before.readbacks, 0);
        assert_eq!(after.compose_passes - before.compose_passes, 1);
        let meta = vertical
            .shared_target(CanvasTarget::Vertical)
            .expect("vertical publication");
        assert_eq!(
            (meta.width, meta.height),
            (VW, VH),
            "published at the vertical canvas size"
        );
        assert!(
            vertical.shared_target(CanvasTarget::Program).is_none(),
            "the vertical compositor publishes its vertical ring, not a program ring"
        );

        // Read it back on D3D11 the way a shell consumer would.
        let reader = D3d11Readback::new(
            luid_from_i64(meta.luid),
            HANDLE(meta.handle as *mut _),
            HANDLE(meta.fence_handle as *mut _),
        )
        .expect("open the published ring on D3D11");
        let (pitch, data) = reader.read(meta.signal_value).expect("read the slot");
        let px = D3d11Readback::pixel(&data, pitch, 4, 4).to_vec();
        reader
            .release(meta.free_value)
            .expect("signal the slot free");
        assert_eq!(px, [7, 8, 9, 255], "the ring holds the vertical picture");

        // The main renderer never hosts it: at the main size there is no vertical ring unless some
        // caller explicitly enables one there (the engine never does).
        let Some((adapter, device, queue)) = preview_test_device("ferrous-main-no-vertical") else {
            return;
        };
        if let Ok(main) = GpuCompositor::from_device(&adapter, device, queue, W, H, false) {
            assert!(main.shared_target_vram(CanvasTarget::Vertical).is_none());
            assert_eq!(main.shared_target_consumers(CanvasTarget::Vertical), 0);
        }
    }

    /// The invariant that keeps the program honest: a preview side render moves only the passes it
    /// really draws. Read-backs, canvas copies, damage/prefix decisions and the program picture are
    /// untouched.
    #[test]
    fn a_preview_compose_leaves_the_program_picture_and_counters_alone() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-side-render") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip side-render test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip side-render test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
            .expect("program ring");
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");

        let program = pattern_frame(8);
        compositor.set_shared_preview_live(true);
        let first = compositor.compose_into(&[layer_of(&program)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        assert_eq!(first.data.len(), (W * H * 4) as usize);
        let before = compositor.take_pipeline_counters();
        assert!(
            before.compose_passes >= 1,
            "the program composition was counted before the side render"
        );

        let preview_frame = VideoFrame::solid(W, H, [200, 10, 20, 255]);
        let meta = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&preview_frame)])
            .expect("preview publication");
        assert!(meta.signal_value >= 1);
        let after = compositor.take_pipeline_counters();

        assert_eq!(
            after.compose_passes, 1,
            "exactly the preview's one pass (the program's passes were taken already)"
        );
        assert_eq!(after.readbacks, 0, "no read-back");
        assert_eq!(after.bgra_readbacks, 0);
        assert_eq!(after.canvas_copies, 0);
        assert_eq!(after.nv12_passes, 0);
        assert_eq!(after.damage_full_fallbacks, 0);
        assert_eq!(after.damage_tile_frames, 0);
        assert_eq!(after.prefix_hits, 0);
        assert_eq!(after.prefix_misses, 0);

        // The program still draws its own scene, unchanged, after the side render.
        compositor.set_shared_preview_live(true);
        let again = compositor.compose_into(&[layer_of(&program)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        assert_eq!(
            again.data, first.data,
            "the program picture is bit-identical after a preview compose"
        );
    }

    /// A1, at the compositor: the two states the engine's `studio_costs_program_readback` chooses
    /// between. While the studio pane holds its preview ring, the program picture is composed with
    /// no BGRA read-back and the pipelined read-back stays on; the CPU fallback (no ring serving the
    /// pane) reads it back once per composition, as before.
    #[test]
    fn a_held_studio_preview_reads_no_program_bgra_and_keeps_the_pipeline() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-a1-pipeline") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip A1 pipeline test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip A1 pipeline test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
            .expect("program ring");
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");

        // The studio pane: one consumer holds the preview ring, so the pane's picture comes from it.
        let preview_frame = VideoFrame::solid(W, H, [40, 50, 60, 255]);
        let held = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&preview_frame)])
            .expect("preview publication");
        // The pane's lease, as `Engine::acquire_shared_target` takes it.
        held.lifetime.consumer_acquire();
        held.slot_acquired
            .fetch_max(held.signal_value, Ordering::SeqCst);
        assert!(
            compositor.shared_target_held(CanvasTarget::Preview),
            "the pane holds the preview ring, so it serves the pane"
        );

        // Ring serving the pane: the engine asks for no BGRA and keeps pipelining.
        compositor.set_want_bgra(false);
        let frame = pattern_frame(12);
        let before = compositor.take_pipeline_counters();
        compositor.set_shared_preview_live(true);
        let (primed, primed_current) =
            compositor.compose_pipelined(&[layer_of(&frame)], Vec::new(), false);
        let (deferred, deferred_current) =
            compositor.compose_pipelined(&[layer_of(&frame)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        let after = compositor.take_pipeline_counters();

        assert!(
            primed_current,
            "the priming call returns the picture it submitted"
        );
        assert!(
            !deferred_current,
            "the next call returns the frame submitted last time: the pipeline is on"
        );
        assert!(
            primed.data.is_empty() && deferred.data.is_empty(),
            "no picture comes back to the CPU while the pane is on its ring"
        );
        assert_eq!(
            after.bgra_readbacks - before.bgra_readbacks,
            0,
            "the program BGRA read-back is off"
        );
        assert_eq!(
            after.readbacks - before.readbacks,
            0,
            "and no other read-back is paid either"
        );
        assert!(
            compositor.shared_target(CanvasTarget::Program).is_some(),
            "the program still publishes into its ring every frame"
        );

        // CPU fallback (nothing serves the pane): BGRA on, synchronous, one read-back per picture.
        compositor.set_want_bgra(true);
        compositor.set_shared_preview_live(true);
        let before = compositor.take_pipeline_counters();
        let out = compositor.compose_into(&[layer_of(&frame)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        let after = compositor.take_pipeline_counters();
        assert_eq!(
            after.bgra_readbacks - before.bgra_readbacks,
            1,
            "the CPU preview fallback reads the program picture back"
        );
        assert_eq!(out.data.len(), (W * H * 4) as usize);
        held.lifetime.consumer_release();
    }

    /// B4: a still staging scene is not recomposed, and every change that alters the picture
    /// (a moved layer, a new frame, a different filter plan, a new ring generation) draws it again,
    /// so the pane never shows a stale picture. A memo hit moves no counter at all.
    #[test]
    fn a_static_preview_scene_is_reused_and_any_change_recomposes_it() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-preview-memo") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip preview memo test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip preview memo test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");

        // The pane's centre-left pixel, read from the published slot the way a shell consumer does.
        let mut readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        let mut read_px = |meta: &SharedPreview| {
            let reader = readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta.luid),
                        HANDLE(meta.handle as *mut _),
                        HANDLE(meta.fence_handle as *mut _),
                    )
                    .expect("open the preview ring on D3D11")
                });
            let (pitch, data) = reader.read(meta.signal_value).expect("read the slot");
            let px = D3d11Readback::pixel(&data, pitch, 4, 4).to_vec();
            reader
                .release(meta.free_value)
                .expect("signal the slot free");
            px
        };

        // Still scene: one compose, then one per tick that reuses the publication.
        let frame_a = VideoFrame::solid(W, H, [10, 20, 30, 255]);
        let first = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&frame_a)])
            .expect("first publication");
        assert_eq!(read_px(&first), [10, 20, 30, 255]);

        // Counters are read as "since the last take": start from zero before the memo tick.
        let _ = compositor.take_pipeline_counters();
        let repeat = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&frame_a)])
            .expect("reused publication");
        let after = compositor.take_pipeline_counters();
        assert_eq!(
            (
                repeat.generation,
                repeat.slot,
                repeat.signal_value,
                repeat.serial
            ),
            (
                first.generation,
                first.slot,
                first.signal_value,
                first.serial
            ),
            "nothing was submitted or published: the same slot is handed back"
        );
        assert_eq!(after.compose_passes, 0, "a still scene composes nothing");
        assert_eq!(after.layer_draws, 0);
        assert_eq!(after.readbacks, 0);
        assert_eq!(after.canvas_copies, 0);
        assert_eq!(after.nv12_passes, 0);
        assert_eq!(
            read_px(&repeat),
            [10, 20, 30, 255],
            "the ring still holds the picture while the memo reuses it"
        );

        // A moved layer: recomposed, and the pane shows the new picture (the layer now covers the
        // right half only, so the sampled pixel is the side render's black clear).
        let moved = Layer {
            frame: &frame_a,
            transform: Transform {
                x: (W / 2) as f32,
                ..Default::default()
            },
            filters: &[],
        };
        let moved_meta = compositor
            .compose_side(CanvasTarget::Preview, &[moved])
            .expect("publication after a transform change");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "a transform change draws the scene again"
        );
        assert_eq!(read_px(&moved_meta), [0, 0, 0, 255]);

        // A new source picture: recomposed, and the pane shows it (no stale frame).
        let frame_b = VideoFrame::solid(W, H, [200, 100, 50, 255]);
        let source_meta = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&frame_b)])
            .expect("publication after a source change");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "a new frame draws the scene again"
        );
        assert_eq!(read_px(&source_meta), [200, 100, 50, 255]);

        // A different filter plan on the same frame: recomposed (the memo keys the filter list).
        let filter = crate::filters::GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        let filter_plan = [filter];
        let filter_meta = compositor
            .compose_side(
                CanvasTarget::Preview,
                &[filtered_layer(&frame_b, &filter_plan)],
            )
            .expect("publication after a filter change");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "a filter plan change draws the scene again"
        );
        // The same layer set is still one picture: a second identical call is reused.
        let filter_again = compositor
            .compose_side(
                CanvasTarget::Preview,
                &[filtered_layer(&frame_b, &filter_plan)],
            )
            .expect("reused publication");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            0,
            "the filtered picture is memoised like any other"
        );
        assert_eq!(filter_again.serial, filter_meta.serial);

        // A new ring generation (a re-enable, a resize/rebuild; a device loss builds a whole new
        // compositor, which has no memo at all): the identical layers must be drawn into it.
        let old_generation = filter_meta.generation;
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("re-enabled preview ring");
        let new_meta = compositor
            .compose_side(
                CanvasTarget::Preview,
                &[filtered_layer(&frame_b, &filter_plan)],
            )
            .expect("publication in the new generation");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "a new generation is composed, never served from the old ring's memo"
        );
        assert!(
            new_meta.generation > old_generation,
            "the publication belongs to the new ring"
        );
        assert_eq!(
            read_px(&new_meta),
            [200, 100, 50, 255],
            "the new generation holds the picture, not an empty slot"
        );
    }

    /// FILTERS-AB finding 4: the memo's inputs do not key on the *file* a LUT was loaded from, so an
    /// edit that rewrites a `.cube` in place yields an equal plan. The caller's serial is the extra
    /// key: a new serial redraws even though every layer input compares equal, and the unchanged
    /// serial is still free.
    #[test]
    fn a_new_chain_serial_recomposes_an_otherwise_identical_preview() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-preview-serial") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip preview serial test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip preview serial test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");
        let frame = VideoFrame::solid(W, H, [40, 80, 120, 255]);
        let layer = [layer_of(&frame)];
        let first = compositor
            .compose_side_serial(CanvasTarget::Preview, &layer, 7)
            .expect("first publication");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "the first picture of the generation is drawn"
        );
        // The same serial, the same layers: the memo's usual hit, and every other invalidation
        // (frame identity, size, transform, plan, generation, publication) is still compared.
        let again = compositor
            .compose_side_serial(CanvasTarget::Preview, &layer, 7)
            .expect("reused publication");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            0,
            "an unchanged request still costs nothing"
        );
        assert_eq!(again.serial, first.serial, "the same slot is handed back");
        // A new serial: the edit redrew, even though every input is equal.
        let edited = compositor
            .compose_side_serial(CanvasTarget::Preview, &layer, 8)
            .expect("publication after an accepted edit");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "a new chain serial redraws a picture whose plan compares equal"
        );
        assert!(
            edited.serial > first.serial,
            "the edited picture is a new publication"
        );
        // Studio mode's call (serial 0) is unchanged: no serial in the picture, memoised as before.
        let _ = compositor
            .compose_side(CanvasTarget::Preview, &layer)
            .expect("studio-style publication");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "serial 0 is a key like any other, not a bypass of the memo"
        );
        let _ = compositor
            .compose_side(CanvasTarget::Preview, &layer)
            .expect("reused studio publication");
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            0,
            "the studio path is memoised exactly as before"
        );
    }

    /// FILTERS-AB gate 6: the A/B picture is the item's picture. Composing the one-item scene through
    /// the preview target's side render is byte-identical to composing the same single layer through
    /// the program path at the same size — both for the "after" side (the staged chain's plan) and
    /// the "before" side (no plan at all) — and the memo's new serial does not change a pixel.
    #[test]
    fn the_filter_ab_side_render_is_byte_identical_to_the_same_layer_composed_normally() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-filter-ab-parity") else {
            return;
        };
        let mut g = match GpuCompositor::from_device(&adapter, device, queue, W, H, false) {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip filter A/B parity test: {error:#}");
                return;
            }
        };
        if g.shared_preview_supported().is_err() {
            eprintln!("skip filter A/B parity test: not Direct3D 12");
            return;
        }
        // A picture with a range of colour and alpha, so the filter changes real pixels.
        let mut data = vec![0u8; (W * H * 4) as usize];
        for (i, px) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = ((i as u32) % W, (i as u32) / W);
            let green = x < W / 3 && y < H / 2;
            let (b, g, r) = if green {
                (30, 200, 40)
            } else {
                (
                    (x * 255 / W) as u8,
                    (y * 255 / H) as u8,
                    ((x + y) * 3 % 256) as u8,
                )
            };
            px.copy_from_slice(&[b, g, r, 255 - (x * 2 % 90) as u8]);
        }
        let frame = VideoFrame::new(W, H, data);
        // A real, fusing plan: two pointwise steps become one shader pass (B5), which is exactly
        // what the program shows for the same chain.
        let plan = [
            crate::filters::GpuFilter::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.3,
                hue_shift: 25.0,
                opacity: 0.9,
            },
            crate::filters::GpuFilter::ChromaKey {
                key_rgb: [0, 255, 0],
                similarity: 400,
                smoothness: 80,
                spill: 100,
            },
        ];
        let with_plan = || Layer {
            frame: &frame,
            transform: Transform::default(),
            filters: &plan,
        };
        // The programme path, uncached so the filter really runs.
        g.prefix_enabled = false;
        g.damage_enabled = false;
        let canvas = g.compose_into(&[with_plan()], Vec::new(), false);
        let (w, h) = (canvas.width, canvas.height);
        assert!(!canvas.data.is_empty(), "the programme picture came back");

        // The A/B path: the same layer through the preview target's side render.
        g.enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");
        let published = g
            .compose_side_serial(CanvasTarget::Preview, &[with_plan()], 42)
            .expect("preview publication");
        let (pitch, pixels) = {
            let reader = D3d11Readback::new(
                luid_from_i64(published.luid),
                HANDLE(published.handle as *mut _),
                HANDLE(published.fence_handle as *mut _),
            )
            .expect("open the preview ring on D3D11");
            let (pitch, data) = reader.read(published.signal_value).expect("read the slot");
            reader
                .release(published.free_value)
                .expect("signal the slot free");
            (pitch, data)
        };
        let row = (w * 4) as usize;
        for y in 0..h as usize {
            let a = &canvas.data[y * row..(y + 1) * row];
            let b = &pixels[y * pitch as usize..y * pitch as usize + row];
            assert!(
                a == b,
                "row {y}: the preview side render differs from the same layer composed normally"
            );
        }
        // The original side: the same layer with no plan is the plain canvas picture.
        let plain = || Layer {
            frame: &frame,
            transform: Transform::default(),
            filters: &[],
        };
        let canvas_plain = g.compose_into(&[plain()], Vec::new(), false);
        let published_plain = g
            .compose_side_serial(CanvasTarget::Preview, &[plain()], 43)
            .expect("original-side publication");
        assert_ne!(
            published_plain.serial, published.serial,
            "the original side is its own publication"
        );
        let (pitch, pixels) = {
            let reader = D3d11Readback::new(
                luid_from_i64(published_plain.luid),
                HANDLE(published_plain.handle as *mut _),
                HANDLE(published_plain.fence_handle as *mut _),
            )
            .expect("open the preview ring on D3D11");
            let (pitch, data) = reader
                .read(published_plain.signal_value)
                .expect("read the slot");
            reader
                .release(published_plain.free_value)
                .expect("signal the slot free");
            (pitch, data)
        };
        for y in 0..h as usize {
            let a = &canvas_plain.data[y * row..(y + 1) * row];
            let b = &pixels[y * pitch as usize..y * pitch as usize + row];
            assert!(
                a == b,
                "row {y}: the original side differs from the plain layer"
            );
        }
        assert_ne!(
            canvas.data, canvas_plain.data,
            "the filtered side is actually filtered"
        );
    }

    /// B4's other half: a scene that moves composes on every tick it is asked to, exactly as before
    /// the memo (the pane's cadence must not change for live content).
    #[test]
    fn a_moving_preview_scene_composes_on_every_tick() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-preview-moving") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip moving preview test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip moving preview test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Preview, SharedPreviewFormat::Bgra8)
            .expect("preview ring");
        // Counters are read as "since the last take".
        let _ = compositor.take_pipeline_counters();
        let mut serials = Vec::new();
        for step in 0..5u8 {
            let frame = VideoFrame::solid(W, H, [step, step, step, 255]);
            let meta = compositor
                .compose_side(CanvasTarget::Preview, &[layer_of(&frame)])
                .expect("publication");
            serials.push(meta.serial);
        }
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            5,
            "a new picture every tick composes every tick"
        );
        assert!(
            serials.windows(2).all(|pair| pair[1] > pair[0]),
            "every tick published a new picture: {serials:?}"
        );
    }

    /// The fence protocol with a consumer count. One consumer behaves exactly as before (a slot it
    /// frees is reused with no wait); with two, a slot stays held until *both* consumers signal it
    /// free, so the producer stages a GPU wait instead of overwriting a texture a window samples.
    #[test]
    fn a_second_consumer_keeps_a_slot_held_until_it_signals_free() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-consumers") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip consumer-count test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip consumer-count test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
            .expect("one-consumer ring");
        compositor
            .enable_shared_target_for(CanvasTarget::Preview, SharedPreviewFormat::Bgra8, 2)
            .expect("two-consumer ring");
        let frame = VideoFrame::solid(W, H, [12, 34, 56, 255]);
        let mut readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        let mut read_and_free = |meta: &SharedPreview| {
            let reader = readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta.luid),
                        HANDLE(meta.handle as *mut _),
                        HANDLE(meta.fence_handle as *mut _),
                    )
                    .expect("open consumer 0's fence")
                });
            reader.read(meta.signal_value).expect("wait for the frame");
            reader.release(meta.free_value).expect("signal free");
        };

        // One consumer: acquire and free every frame, so no slot is ever still in use.
        for _ in 0..6 {
            let meta = compositor
                .compose_side(CanvasTarget::Program, &[layer_of(&frame)])
                .expect("publication");
            meta.slot_acquired
                .fetch_max(meta.signal_value, Ordering::SeqCst);
            read_and_free(&meta);
        }
        let program_waits = compositor.shared_rings[CanvasTarget::Program.index()]
            .as_ref()
            .expect("program ring")
            .ring
            .wait_count();
        assert_eq!(
            program_waits, 0,
            "a consumer that frees its slot is never waited on"
        );

        // Two consumers: consumer 0 frees, consumer 1 acquires and never frees. After three slots
        // the producer must wait for consumer 1 before reusing one.
        //
        // A fresh picture per compose: identical layers would be reused by B4's preview memo (one
        // publication instead of one per tick), and this test pins the fence protocol, not the memo.
        let mut first_round: Vec<SharedPreview> = Vec::new();
        let mut second_readers: HashMap<(u64, u32), D3d11Readback> = HashMap::new();
        for step in 0..3u8 {
            let moving = VideoFrame::solid(W, H, [12, 34, 56 + step, 255]);
            let meta = compositor
                .compose_side(CanvasTarget::Preview, &[layer_of(&moving)])
                .expect("publication");
            meta.slot_acquired
                .fetch_max(meta.signal_value, Ordering::SeqCst);
            let second = meta.for_consumer(1).expect("consumer 1 view");
            second
                .slot_acquired
                .fetch_max(second.signal_value, Ordering::SeqCst);
            read_and_free(&meta);
            first_round.push(meta);
        }
        // The fourth frame reuses slot 0 and stages a wait on consumer 1's fence. Do not read it
        // yet: the queue is waiting, and reading would block the test.
        let fourth_frame = VideoFrame::solid(W, H, [12, 34, 60, 255]);
        let fourth = compositor
            .compose_side(CanvasTarget::Preview, &[layer_of(&fourth_frame)])
            .expect("publication");
        fourth
            .slot_acquired
            .fetch_max(fourth.signal_value, Ordering::SeqCst);
        assert_eq!(fourth.slot, 0, "the round-robin came back to slot 0");
        // Let consumer 1 finish with the three slots it holds, from its own fence, the way a second
        // window would: this is what the staged wait is waiting for.
        for meta in &first_round {
            let second = meta.for_consumer(1).expect("consumer 1 view");
            let reader = second_readers
                .entry((meta.generation, meta.slot))
                .or_insert_with(|| {
                    D3d11Readback::new(
                        luid_from_i64(meta.luid),
                        HANDLE(meta.handle as *mut _),
                        HANDLE(second.fence_handle as *mut _),
                    )
                    .expect("open consumer 1's fence")
                });
            reader
                .release(meta.free_value)
                .expect("signal consumer 1 free");
        }
        read_and_free(&fourth);
        let preview_waits = compositor.shared_rings[CanvasTarget::Preview.index()]
            .as_ref()
            .expect("preview ring")
            .ring
            .wait_count();
        assert!(
            preview_waits > 0,
            "a slot consumer 1 still holds is not overwritten without a wait"
        );
    }

    /// A rebuild (a new compositor and device, the shape a device loss takes) republishes every
    /// target under a new generation. A generation a consumer still holds stays alive until the
    /// consumer releases it, and then goes.
    #[test]
    fn a_rebuild_republishes_both_targets_and_retires_the_held_generations() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-rebuild-before") else {
            return;
        };
        let mut before = match GpuCompositor::from_device(&adapter, device, queue, W, H, true) {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip rebuild test: {error:#}");
                return;
            }
        };
        if before.shared_preview_supported().is_err() {
            eprintln!("skip rebuild test: not Direct3D 12");
            return;
        }
        let frame = VideoFrame::solid(W, H, [1, 2, 3, 255]);
        for target in CanvasTarget::ALL {
            before
                .enable_shared_target(target, SharedPreviewFormat::Bgra8)
                .expect("ring");
        }
        before.set_shared_preview_live(true);
        let _ = before.compose_into(&[layer_of(&frame)], Vec::new(), false);
        before.set_shared_target_live(None);
        let _ = before
            .compose_side(CanvasTarget::Preview, &[layer_of(&frame)])
            .expect("preview publication");
        let old_program = before
            .shared_target(CanvasTarget::Program)
            .expect("program publication");
        let old_preview = before
            .shared_target(CanvasTarget::Preview)
            .expect("preview publication");
        // A consumer's lease on the program generation survives the compositor.
        let held = before.shared_rings[CanvasTarget::Program.index()]
            .as_ref()
            .expect("program ring")
            .ring
            .lifetime();
        held.consumer_acquire();
        drop(before);

        let Some((adapter, device, queue)) = preview_test_device("ferrous-rebuild-after") else {
            held.consumer_release();
            return;
        };
        let mut after = match GpuCompositor::from_device(&adapter, device, queue, W, H, false) {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip rebuild test: {error:#}");
                held.consumer_release();
                return;
            }
        };
        for target in CanvasTarget::ALL {
            after
                .enable_shared_target(target, SharedPreviewFormat::Bgra8)
                .expect("new ring");
        }
        after.set_shared_preview_live(true);
        let _ = after.compose_into(&[layer_of(&frame)], Vec::new(), false);
        after.set_shared_target_live(None);
        let _ = after
            .compose_side(CanvasTarget::Preview, &[layer_of(&frame)])
            .expect("preview publication");
        let new_program = after
            .shared_target(CanvasTarget::Program)
            .expect("program publication");
        let new_preview = after
            .shared_target(CanvasTarget::Preview)
            .expect("preview publication");
        assert!(
            new_program.generation > old_program.generation,
            "the program target moved to a new generation"
        );
        assert!(
            new_preview.generation > old_preview.generation,
            "the preview target moved to a new generation"
        );

        let kept = retired_shared_rings();
        assert!(
            kept.iter()
                .any(|r| r.generation == old_program.generation && r.users >= 1),
            "the held program generation is kept: {kept:?}"
        );
        held.consumer_release();
        let kept = prune_retired_shared_rings();
        assert!(
            !kept.iter().any(|r| r.generation == old_program.generation),
            "the released generation is freed: {kept:?}"
        );
    }

    /// No ring on the CPU backend: the caller must keep its CPU path, and the engine must not claim
    /// a preview pane can be shown.
    #[test]
    fn the_cpu_compositor_publishes_no_target() {
        let mut cpu = crate::Renderer::new(64, 64, false).0;
        let frame = VideoFrame::solid(64, 64, [1, 2, 3, 255]);
        let layer = layer_of(&frame);
        assert!(
            cpu.compose_to_target(CanvasTarget::Preview, &[layer])
                .expect("the CPU path answers")
                .is_none(),
            "the CPU compositor cannot publish a ring"
        );
        assert!(!cpu.shared_target_held(CanvasTarget::Preview));
        assert_eq!(cpu.shared_target_consumers(CanvasTarget::Preview), 0);
        assert!(cpu.shared_target(CanvasTarget::Preview).is_none());
    }
    // -----------------------------------------------------------------------
    // Multiview tier (b): per-tile composes into one sheet ring, one cell each.
    // -----------------------------------------------------------------------

    /// Two cells at 64x32 on a 128x32 sheet.
    const TILE: (u32, u32) = (64, 32);
    const SHEET: (u32, u32) = (128, 32);

    /// A tile's picture: its frame placed at `x` in the sheet (the caller adds the cell's origin),
    /// with no scaling — the test frames are already the tile size, so the cell holds the frame.
    fn tile_layer<'a>(frame: &'a VideoFrame, x: f32) -> Vec<Layer<'a>> {
        vec![Layer {
            frame,
            transform: Transform {
                x,
                y: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                ..Default::default()
            },
            filters: &[],
        }]
    }

    /// The sheet as the shell reads it: open the published slot on a second device and return it.
    /// The caller frees the slot.
    fn read_sheet(meta: &SharedPreview) -> (D3d11Readback, u32, Vec<u8>) {
        let reader = D3d11Readback::new(
            luid_from_i64(meta.luid),
            HANDLE(meta.handle as *mut _),
            HANDLE(meta.fence_handle as *mut _),
        )
        .expect("open the sheet ring on D3D11");
        let (pitch, data) = reader.read(meta.signal_value).expect("read the sheet slot");
        (reader, pitch, data)
    }

    /// A still tile set costs nothing once every ring slot holds it: every cell's memo still
    /// describes its pixels, so no pass is recorded and the previous publication is handed back
    /// (B4's rule, applied per cell and per slot).
    #[test]
    fn a_still_tile_set_reuses_every_cell() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-still") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip still-tile test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip still-tile test: not Direct3D 12");
            return;
        }
        compositor
            .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
            .expect("sheet ring");
        let a = VideoFrame::solid(TILE.0, TILE.1, [10, 20, 30, 255]);
        let b = VideoFrame::solid(TILE.0, TILE.1, [40, 50, 60, 255]);
        let ta = tile_layer(&a, 0.0);
        let tb = tile_layer(&b, 64.0);
        let tiles = [
            MultiviewTile {
                index: 0,
                cell: [0, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &ta,
            },
            MultiviewTile {
                index: 1,
                cell: [64, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &tb,
            },
        ];
        let _ = compositor.take_pipeline_counters();
        let mut first = compositor
            .compose_multiview_sheet(&tiles)
            .expect("published");
        assert_eq!(compositor.take_pipeline_counters().compose_passes, 1);
        assert_eq!(
            compositor.multiview_sheet_drawn(),
            2,
            "both cells were drawn"
        );

        // The ring rotates three slots, and a cell only exists in a slot it was drawn into, so the
        // first three publishes of a new grid each draw every cell (one pass, both cells).
        for _ in 0..2 {
            first = compositor
                .compose_multiview_sheet(&tiles)
                .expect("published");
            assert_eq!(compositor.take_pipeline_counters().compose_passes, 1);
            assert_eq!(compositor.multiview_sheet_drawn(), 2);
        }
        // Every slot now holds both cells: same layers, same serials, nothing to draw and nothing to
        // submit — the previous publication is handed back.
        let again = compositor
            .compose_multiview_sheet(&tiles)
            .expect("published");
        assert_eq!(compositor.take_pipeline_counters().compose_passes, 0);
        assert_eq!(compositor.multiview_sheet_drawn(), 0);
        assert_eq!(
            again.serial, first.serial,
            "the unchanged sheet hands back the slot it already published"
        );

        // The picture is the one that was composed: cell 0 is `a`, cell 1 is `b`.
        let (reader, pitch, data) = read_sheet(&again);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 8, 8), [10, 20, 30, 255]);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 72, 8), [40, 50, 60, 255]);
        reader.release(again.free_value).expect("free the slot");
    }

    /// A moving tile recomposes, and only that tile: one cell's frame changed, the other cell keeps
    /// its pixels without being redrawn (one pass, one cell drawn).
    #[test]
    fn a_moving_tile_recomposes_only_itself() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-moving") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip moving-tile test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip moving-tile test: not Direct3D 12");
            return;
        }
        compositor
            .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
            .expect("sheet ring");
        let still = VideoFrame::solid(TILE.0, TILE.1, [10, 20, 30, 255]);
        let moving_a = VideoFrame::solid(TILE.0, TILE.1, [200, 0, 0, 255]);
        let moving_b = VideoFrame::solid(TILE.0, TILE.1, [0, 200, 0, 255]);
        let la = tile_layer(&still, 0.0);
        let first = {
            let lb = tile_layer(&moving_a, 64.0);
            let tiles = [
                MultiviewTile {
                    index: 0,
                    cell: [0, 0, TILE.0, TILE.1],
                    serial: 0,
                    layers: &la,
                },
                MultiviewTile {
                    index: 1,
                    cell: [64, 0, TILE.0, TILE.1],
                    serial: 0,
                    layers: &lb,
                },
            ];
            // Warm every slot the ring rotates through (a cell exists only in the slot it was drawn
            // into), then leave the last publish as the one the moving change follows.
            let mut published = compositor
                .compose_multiview_sheet(&tiles)
                .expect("published");
            for _ in 0..2 {
                published = compositor
                    .compose_multiview_sheet(&tiles)
                    .expect("published");
            }
            published
        };
        let _ = compositor.take_pipeline_counters();
        let second = {
            let lb = tile_layer(&moving_b, 64.0);
            let tiles = [
                MultiviewTile {
                    index: 0,
                    cell: [0, 0, TILE.0, TILE.1],
                    serial: 0,
                    layers: &la,
                },
                MultiviewTile {
                    index: 1,
                    cell: [64, 0, TILE.0, TILE.1],
                    serial: 0,
                    layers: &lb,
                },
            ];
            compositor
                .compose_multiview_sheet(&tiles)
                .expect("published")
        };
        assert_eq!(
            compositor.take_pipeline_counters().compose_passes,
            1,
            "one pass for the one moving cell"
        );
        assert_eq!(compositor.multiview_sheet_drawn(), 1);
        assert!(second.serial > first.serial, "a new picture was published");
        let (reader, pitch, data) = read_sheet(&second);
        assert_eq!(
            D3d11Readback::pixel(&data, pitch, 8, 8),
            [10, 20, 30, 255],
            "the still cell kept its pixels"
        );
        assert_eq!(
            D3d11Readback::pixel(&data, pitch, 72, 8),
            [0, 200, 0, 255],
            "the moving cell was redrawn"
        );
        reader.release(second.free_value).expect("free the slot");
    }

    /// A different source in one tile shows different pixels in that tile only: the per-cell
    /// placement is the cell rect, not the whole sheet (a second grid implementation would smear
    /// both pictures over both cells).
    #[test]
    fn different_sources_land_in_their_own_cells() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-cells") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip cell-placement test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip cell-placement test: not Direct3D 12");
            return;
        }
        compositor
            .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
            .expect("sheet ring");
        let red = VideoFrame::solid(TILE.0, TILE.1, [0, 0, 255, 255]);
        let green = VideoFrame::solid(TILE.0, TILE.1, [0, 255, 0, 255]);
        let lr = tile_layer(&red, 0.0);
        let lg = tile_layer(&green, 64.0);
        let tiles = [
            MultiviewTile {
                index: 0,
                cell: [0, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &lr,
            },
            MultiviewTile {
                index: 1,
                cell: [64, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &lg,
            },
        ];
        let published = compositor
            .compose_multiview_sheet(&tiles)
            .expect("published");
        let (reader, pitch, data) = read_sheet(&published);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 4, 4), [0, 0, 255, 255]);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 60, 4), [0, 0, 255, 255]);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 68, 4), [0, 255, 0, 255]);
        assert_eq!(D3d11Readback::pixel(&data, pitch, 124, 4), [0, 255, 0, 255]);
        reader.release(published.free_value).expect("free the slot");
    }

    /// The sheet is not a canvas target: enabling, composing and disabling it leaves the programme
    /// target's publication, counters and ring untouched. This is the "programme path is
    /// untouched" gate in a unit test.
    #[test]
    fn the_sheet_never_touches_the_program_target() {
        let Some((adapter, device, queue)) = preview_test_device("ferrous-mv-program") else {
            return;
        };
        let mut compositor = match GpuCompositor::from_device(&adapter, device, queue, W, H, false)
        {
            Ok(compositor) => compositor,
            Err(error) => {
                eprintln!("skip program-untouched test: {error:#}");
                return;
            }
        };
        if compositor.shared_preview_supported().is_err() {
            eprintln!("skip program-untouched test: not Direct3D 12");
            return;
        }
        compositor
            .enable_shared_target(CanvasTarget::Program, SharedPreviewFormat::Bgra8)
            .expect("program ring");
        let program_frame = pattern_frame(16);
        compositor.set_shared_preview_live(true);
        let _ = compositor.compose_into(&[layer_of(&program_frame)], Vec::new(), false);
        compositor.set_shared_target_live(None);
        let before = compositor
            .shared_target(CanvasTarget::Program)
            .expect("program publication");

        compositor
            .enable_multiview_sheet(SHEET, SharedPreviewFormat::Bgra8, 1)
            .expect("sheet ring");
        let tile_a = VideoFrame::solid(TILE.0, TILE.1, [7, 7, 7, 255]);
        let tile_b = VideoFrame::solid(TILE.0, TILE.1, [9, 9, 9, 255]);
        let la = tile_layer(&tile_a, 0.0);
        let lb = tile_layer(&tile_b, 64.0);
        let tiles = [
            MultiviewTile {
                index: 0,
                cell: [0, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &la,
            },
            MultiviewTile {
                index: 1,
                cell: [64, 0, TILE.0, TILE.1],
                serial: 0,
                layers: &lb,
            },
        ];
        let _ = compositor.take_pipeline_counters();
        compositor
            .compose_multiview_sheet(&tiles)
            .expect("sheet publication");
        let after_pipe = compositor.take_pipeline_counters();
        assert_eq!(after_pipe.compose_passes, 1, "only the sheet pass ran");
        assert_eq!(
            (after_pipe.readbacks, after_pipe.bgra_readbacks),
            (0, 0),
            "the sheet is never read back"
        );
        let after = compositor
            .shared_target(CanvasTarget::Program)
            .expect("program publication");
        assert_eq!(after.generation, before.generation);
        assert_eq!(
            (after.slot, after.serial, after.signal_value),
            (before.slot, before.serial, before.signal_value),
            "the programme's ring was not published into"
        );
        assert!(
            compositor.shared_target(CanvasTarget::Preview).is_none(),
            "the sheet does not borrow the preview target"
        );
        // And tearing the sheet down leaves the programme's ring exactly as it was.
        compositor.disable_multiview_sheet();
        assert!(compositor.multiview_sheet().is_none());
        assert_eq!(
            compositor
                .shared_target(CanvasTarget::Program)
                .expect("program publication")
                .generation,
            before.generation
        );
    }
}
