//! CPU scene compositor.
//!
//! Layers are cropped, bilinearly scaled, alpha blended and drawn bottom-up
//! onto a BGRA canvas, parallelised across rows with rayon. This is the
//! portable reference path; a wgpu (D3D12/Vulkan) compositor is the planned
//! fast path and must produce the same output.

pub mod filters;
mod gpu;
mod gpufx;
mod health;
pub mod matte;
pub mod overrides;
mod share;
mod shared;
pub mod transitions;
mod usage;

use ferrous_core::{Transform, VideoFrame};
use rayon::prelude::*;

pub use ferrous_core::frame::FramePool;
pub use ferrous_nvenc;
/// Keeps Task Manager honest about our use of the card.
#[cfg(windows)]
pub use ferrous_nvenc::settle;
pub use gpu::{
    canvas_texture_size, device_creations, prune_retired_shared_rings, rebuild_experiments,
    retired_shared_rings, share_window_device, AsideKind, AsidePixels, AsideSize, CanvasTarget,
    DeviceHandoff, DeviceTeardown, EncoderAttachment, EncoderGroupKey, EncoderGroupOptions,
    EncoderSlotFormat, GpuCompositor, MultiviewTile, PipelineCounters, RetiredRingInfo, SEGMENTS,
};
pub use health::{
    classify_uncaptured, is_device_removal, DeviceHealth, DeviceOps, ErrorAction, ForceLoss,
    LossGuard, LossKind, LossReport, RebuildPlan, RebuildPolicy,
};
pub use overrides::TransformOverrides;
#[cfg(windows)]
pub use shared::RING_SIZE;
/// Shared rings only exist on Windows; the engine's log lines name the size everywhere.
#[cfg(not(windows))]
pub const RING_SIZE: usize = 3;
pub use shared::{SharedPreview, SharedPreviewFormat, SharedPreviewLifetime, MAX_CONSUMERS};
pub use usage::{process_usage, ProcessUsage};
pub use wgpu;

/// A composed picture with per-layer CPU/GPU timings.
pub struct Composed {
    pub frame: VideoFrame,
    /// Per layer, same order as the input.
    pub cpu_ms: Vec<f32>,
    /// Per layer; empty when GPU timing isn't available.
    pub gpu_ms: Vec<f32>,
    pub gpu_total_ms: Option<f32>,
}

/// Whichever compositor is in use. GPU when available, CPU otherwise.
///
/// Compositions are memoised: when every layer is the same frame buffer
/// with the same transform as a recent composition, that result is
/// returned as-is. Static scenes (images, text, colour, a paused browser)
/// then cost nothing per tick: no redraw, no GPU readback, and the output
/// keeps its buffer, so downstream consumers can skip work too.
pub struct Renderer {
    backend: Backend,
    /// Logical (base) canvas size. Item transforms are authored in this space; see
    /// [`Renderer::scale_transform`].
    base: (u32, u32),
    /// See [`Renderer::set_nested_size`].
    nested: Option<(u32, u32)>,
    memo: Memo,
    pool: FramePool,
    /// Which source pictures are proved fully opaque, for the occlusion half of the cull (see
    /// [`OpaqueMemo`]): a cover that stands still is scanned once, not every frame.
    opaque: OpaqueMemo,
    /// Read the GPU result a frame late instead of waiting for it.
    pipelined: bool,
    /// Have the GPU also produce the NV12 picture for encoders.
    nv12: bool,
    /// See [`Renderer::set_bgra`].
    bgra: bool,
    /// See [`Renderer::set_nv12_jfif`].
    nv12_jfif: bool,
    /// See [`Renderer::set_nv12_chroma`]: JPEG chroma at full resolution (4:4:4).
    nv12_full_chroma: bool,
    /// See [`Renderer::set_nv12_size`].
    nv12_size: Option<(u32, u32)>,
    /// See [`Renderer::set_nv12_filter`].
    nv12_filter: ferrous_core::ScaleFilter,
    /// See [`Renderer::set_preview_width`].
    preview: Option<u32>,
    /// Whether the last composition was served from the memo (nothing was drawn).
    memoized: bool,
    /// Draw the next composition even if the memo has a matching frame (a scene change or the end
    /// of a transition must reach the preview).
    force_draw: bool,
    /// Inputs of the composition the window preview texture was last drawn from. A memo hit for a
    /// different layer set would leave the texture showing the old picture.
    preview_inputs: Option<Inputs>,
    /// Inputs of the frame in flight on the GPU, so its result can be
    /// memoised under the right key when it arrives.
    in_flight: Option<Inputs>,
    /// See [`Renderer::set_sheet_space`]: the caller's transforms are in the multiview sheet's
    /// pixels, not the base canvas's.
    sheet_space: bool,
}

type Inputs = Vec<(
    std::sync::Arc<Vec<u8>>,
    u32,
    u32,
    Transform,
    Vec<filters::GpuFilter>,
)>;

fn inputs_of(layers: &[Layer<'_>]) -> Inputs {
    layers
        .iter()
        .map(|l| {
            (
                l.frame.identity().clone(),
                l.frame.width,
                l.frame.height,
                l.transform,
                l.filters.to_vec(),
            )
        })
        .collect()
}

/// Whether `inputs` describes exactly these layers (the same comparison the memo uses).
fn same_inputs(inputs: &Inputs, layers: &[Layer<'_>]) -> bool {
    inputs.len() == layers.len()
        && inputs.iter().zip(layers).all(|((d, w, h, t, f), l)| {
            std::sync::Arc::ptr_eq(d, l.frame.identity())
                && *w == l.frame.width
                && *h == l.frame.height
                && *t == l.transform
                && f.as_slice() == l.filters
        })
}

/// Bytes an NV12/JFIF frame at `size` carries: 3/2 per pixel for 4:2:0, 3 for 4:4:4. The sender
/// reads the same invariant from the frame's length (a 4:4:4 plane set is twice the chroma rows).
fn nv12_bytes(size: (u32, u32), full_chroma: bool) -> usize {
    let n = size.0 as usize * size.1 as usize;
    if full_chroma {
        n * 3
    } else {
        n * 3 / 2
    }
}

/// Each filtered layer's frame with its filters run on the CPU (`None` for an unfiltered layer), for
/// compositors that can't run them as GPU passes.
fn bake_filters(layers: &[Layer<'_>]) -> Vec<Option<VideoFrame>> {
    layers
        .iter()
        .map(|l| (!l.filters.is_empty()).then(|| filters::apply_plan_cpu(l.frame, l.filters)))
        .collect()
}

/// `layers` drawing the baked frames in place of the originals, with no filters left to run.
fn baked_layers<'a>(layers: &[Layer<'a>], baked: &'a [Option<VideoFrame>]) -> Vec<Layer<'a>> {
    layers
        .iter()
        .zip(baked)
        .map(|(l, b)| Layer {
            frame: b.as_ref().unwrap_or(l.frame),
            transform: l.transform,
            filters: &[],
        })
        .collect()
}

/// Whether `layer` can paint at least one pixel on a `canvas`-sized picture.
///
/// This is an exact premultiplication of the CPU `draw`'s early-outs for the common case: the same
/// crop/scale/opacity checks, then the same rounded rectangle (`floor` of the top-left, `ceil` of
/// the bottom-right, clipped to the canvas) that decides whether any row is drawn at all. So a layer
/// this rejects would have cost an upload, filter passes and a draw call to paint nothing.
///
/// Two cases are deliberately left in even when their unrotated box is off the canvas:
///
/// - a **rotated** layer: the box turns about its centre, so its real bounds reach outside the
///   unrotated one; only the box would be a wrong (not just conservative) answer, and the rotated
///   rasteriser also softens edges a pixel past it;
/// - a **filtered** layer: a filter may read or bleed past the layer's box (a matte, or a future
///   blur), so the box is not a safe bound for what it can paint.
///
/// Non-finite geometry is kept: the shader stays the authority on what it draws.
fn layer_contributes(layer: &Layer<'_>, canvas: (u32, u32)) -> bool {
    let t = &layer.transform;
    if t.opacity <= 0.0 {
        return false;
    }
    let [cl, ct, cr, cb] = t.crop;
    let src_w = layer.frame.width.saturating_sub(cl.saturating_add(cr));
    let src_h = layer.frame.height.saturating_sub(ct.saturating_add(cb));
    if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 {
        return false;
    }
    if t.is_rotated() || !layer.filters.is_empty() {
        return true;
    }
    let dst_w = src_w as f32 * t.scale_x;
    let dst_h = src_h as f32 * t.scale_y;
    if !(dst_w.is_finite() && dst_h.is_finite()) {
        return true;
    }
    // The rectangle `Compositor::draw` would actually fill, in whole pixels.
    let x0 = t.x.max(0.0).floor();
    let y0 = t.y.max(0.0).floor();
    let x1 = (t.x + dst_w).ceil().min(canvas.0 as f32);
    let y1 = (t.y + dst_h).ceil().min(canvas.1 as f32);
    x1 > x0 && y1 > y0
}

/// The canvas rectangle a `draw` of `layer` covers, clipped to a `canvas`-sized picture:
/// `(x0, y0, x1, y1)` with the exact corners `Compositor::draw` rounds to whole pixels (`floor` of
/// the top-left, `ceil` of the bottom-right). Keeping them unrounded lets a cover be asked to reach
/// past a pixel the layer only clips a corner of.
///
/// `None` when the box is not a bound on what the layer paints: a **rotated** quad turns outside its
/// unrotated box, non-finite geometry is left to the shader, and a zero size paints nothing.
/// A **filtered** layer is *not* excluded on this path: every filter pass is a full-screen triangle
/// into a target of the layer's own size (`gpufx.rs`, `run`), so the final texture has the layer's
/// dimensions and the composite maps exactly this box onto the canvas - a filter changes the pixels
/// inside the box, never the box's extent. (That is why [`layer_contributes`]'s offscreen proof keeps
/// filtered layers but the occlusion proof does not need to.)
fn painted_box(layer: &Layer<'_>, canvas: (u32, u32)) -> Option<(f32, f32, f32, f32)> {
    let t = &layer.transform;
    if t.is_rotated() {
        return None;
    }
    let [cl, ct, cr, cb] = t.crop;
    let src_w = layer.frame.width.saturating_sub(cl.saturating_add(cr));
    let src_h = layer.frame.height.saturating_sub(ct.saturating_add(cb));
    if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 {
        return None;
    }
    let dst_w = src_w as f32 * t.scale_x;
    let dst_h = src_h as f32 * t.scale_y;
    if !(t.x.is_finite() && t.y.is_finite() && dst_w.is_finite() && dst_h.is_finite()) {
        return None;
    }
    Some((
        t.x.max(0.0).min(canvas.0 as f32),
        t.y.max(0.0).min(canvas.1 as f32),
        (t.x + dst_w).max(0.0).min(canvas.0 as f32),
        (t.y + dst_h).max(0.0).min(canvas.1 as f32),
    ))
}

/// Remembers which source pictures are provably fully opaque (alpha 255 everywhere), so a cover that
/// stands still is proved once instead of every frame.
///
/// The key is the buffer itself (`Arc::ptr_eq`), which is sound because a frame's `data` is never
/// written in place - a changed picture is a new `Arc` (`VideoFrame`) - and the entry holds a clone,
/// so an address cannot be reused by a different picture while its verdict is cached. Bounded, so a
/// scene full of covers cannot grow it.
#[derive(Default)]
struct OpaqueMemo {
    /// Most recently used first. `Weak`: the address cannot be given to another picture while it is
    /// listed, and a picture the source is done with goes back to its buffer pool at once.
    entries: Vec<(std::sync::Weak<Vec<u8>>, bool)>,
}

impl OpaqueMemo {
    const KEEP: usize = 8;

    /// Whether every pixel of `frame` is opaque, so drawing it at opacity 1 with the `Normal` blend
    /// replaces what is under it. `false` whenever that cannot be proved from the frame alone.
    fn is_opaque(&mut self, frame: &VideoFrame) -> bool {
        // NV12 has no alpha channel at all: the compositor's conversion writes alpha 255 for every
        // pixel, so a decoded video layer is opaque by construction.
        if frame.src_nv12.is_some() {
            return true;
        }
        // A shared GPU texture has no CPU pixels to inspect, and reading it back to prove the alpha
        // would cost a submit, a stall and 8 MB - far more than this cull saves. Never an occluder.
        if frame.gpu.is_some() || frame.data.is_empty() {
            return false;
        }
        if let Some(i) = self
            .entries
            .iter()
            .position(|(buf, _)| std::ptr::eq(buf.as_ptr(), std::sync::Arc::as_ptr(&frame.data)))
        {
            let entry = self.entries.remove(i);
            let opaque = entry.1;
            self.entries.insert(0, entry);
            return opaque;
        }
        // The same scan, in the same shape, as `Compositor::covers_opaquely` for the bottom layer.
        let opaque = frame
            .data
            .par_chunks(1 << 16)
            .all(|c| c.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        if self.entries.len() >= Self::KEEP {
            self.entries.pop();
        }
        self.entries
            .insert(0, (std::sync::Arc::downgrade(&frame.data), opaque));
        opaque
    }
}

/// Whether `above` provably paints every pixel `below` can paint, and paints them opaque.
///
/// Each term is a proof read off the code, and all of them are required:
///
/// - **`Normal`, opacity 1**: the only composite branch that replaces the destination with the
///   source. `Multiply`, `Darken`, `Screen`, `Additive`... mix with what is under them (and fade
///   towards white at alpha 1), so they hide nothing. The shader multiplies the coverage by
///   `opacity`, so anything below 1 lets the layer through.
/// - **no filters on `above`**: a filter pass can change the alpha it emits (a chroma key or a
///   background-removal matte sets it), so the source frame's alpha says nothing about the
///   *filtered* picture's.
/// - **an unrotated box for both layers** (`painted_box`): a rotated quad turns outside its
///   unrotated box, and the rotated rasteriser softens the pixels along its edges.
/// - **`above`'s quad reaches past every canvas pixel `below` touches**, rounded outward: a pixel the
///   cover only clips a corner of would still show the layer under it. Covering the whole canvas is
///   the common case; covering the covered layer's own box is enough.
/// - **an opaque source picture** (`OpaqueMemo`): the composite samples only inside the cover's own
///   source rectangle, which is what the scan proves opaque.
///
/// Anything not proved here is kept: a missing layer is a visible bug, while a drawn invisible one
/// is only the cost this pass exists to remove.
fn occludes(
    above: &Layer<'_>,
    below: &Layer<'_>,
    canvas: (u32, u32),
    opaque: &mut OpaqueMemo,
) -> bool {
    let t = &above.transform;
    if t.blend != ferrous_core::BlendMode::Normal || t.opacity < 1.0 || !above.filters.is_empty() {
        return false;
    }
    let (Some((ax0, ay0, ax1, ay1)), Some((bx0, by0, bx1, by1))) =
        (painted_box(above, canvas), painted_box(below, canvas))
    else {
        return false;
    };
    let (cx0, cy0, cx1, cy1) = (bx0.floor(), by0.floor(), bx1.ceil(), by1.ceil());
    if cx1 <= cx0 || cy1 <= cy0 {
        return false;
    }
    if !(ax0 <= cx0 && ay0 <= cy0 && ax1 >= cx1 && ay1 >= cy1) {
        return false;
    }
    opaque.is_opaque(above.frame)
}

/// `FERROUS_NO_LAYER_CULL=1` hands every layer to the backend, as builds before the cull did.
///
/// The cull only removes layers that provably paint nothing visible (see [`layer_contributes`] and
/// [`occludes`]), so this is not a user setting: it exists for A/B measurement and for bisecting a
/// "my source disappeared" report without a rebuild. One switch for both proofs, so an A/B run turns
/// the whole cull off and the numbers are comparable with a build that has neither.
fn layer_cull_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| match std::env::var_os("FERROUS_NO_LAYER_CULL") {
        None => true,
        Some(v) => v.is_empty() || v == "0",
    })
}

/// The layers of `layers` that reach the backend, in order, and one tick per input layer saying
/// whether it is one of them.
///
/// Two proofs drop a layer, and either says the picture cannot change:
///
/// - [`layer_contributes`]: it would paint nothing at all;
/// - [`occludes`]: a provably opaque layer above it covers everything it could paint, so it would
///   upload a frame, run its filter chain and draw a quad to be painted over.
///
/// The result is a subsequence of the input, so the picture (and its z-order) is unchanged. Callers
/// keep their own memo keys: the kept list depends only on the frames (their sizes, and whether a
/// cover's alpha is opaque), the transforms, whether a layer has filters, and the canvas - all of
/// which are part of the memo key.
fn cull_layers<'a>(
    layers: &[Layer<'a>],
    canvas: (u32, u32),
    opaque: &mut OpaqueMemo,
) -> (Vec<Layer<'a>>, Vec<bool>) {
    let mut keep = vec![true; layers.len()];
    for i in 0..layers.len() {
        if !layer_contributes(&layers[i], canvas) {
            keep[i] = false;
            continue;
        }
        // The first provable cover above is enough. A cover that is itself hidden still counts: the
        // layer that hides it covers this one's box too (the containment is transitive).
        keep[i] = !(i + 1..layers.len()).any(|j| occludes(&layers[j], &layers[i], canvas, opaque));
    }
    let drawn = layers
        .iter()
        .zip(&keep)
        .filter(|(_, &drawn)| drawn)
        .map(|(l, _)| Layer {
            frame: l.frame,
            transform: l.transform,
            filters: l.filters,
        })
        .collect();
    (drawn, keep)
}

/// Whether [`cull_layers`] would drop anything: the cheap gate in front of it, so a scene with
/// nothing to remove allocates no vectors. The transform tests come first, so a cover's alpha is
/// only scanned after its box has already been proved to cover.
fn anything_culled(layers: &[Layer<'_>], canvas: (u32, u32), opaque: &mut OpaqueMemo) -> bool {
    if layers.iter().any(|l| !layer_contributes(l, canvas)) {
        return true;
    }
    (1..layers.len()).any(|j| (0..j).any(|i| occludes(&layers[j], &layers[i], canvas, opaque)))
}

/// Expands timings measured for the culled (drawn) layers back to one entry per input layer, zero
/// for the culled ones, so `Composed`'s vectors stay aligned with the caller's layers.
fn expand_ms(keep: Option<&[bool]>, ms: Vec<f32>) -> Vec<f32> {
    let Some(keep) = keep else { return ms };
    if keep.len() == ms.len() {
        return ms;
    }
    let mut ms = ms.into_iter();
    keep.iter()
        .map(|&drawn| if drawn { ms.next().unwrap_or(0.0) } else { 0.0 })
        .collect()
}

/// Which compositor implementation is active.
pub enum Backend {
    Cpu(Compositor),
    Gpu(Box<GpuCompositor>),
}

impl DeviceOps for Renderer {
    fn force_loss(&self) {
        self.force_device_loss();
    }
}

impl Renderer {
    /// `prefer_gpu = false` forces the CPU path.
    pub fn new(width: u32, height: u32, prefer_gpu: bool) -> (Self, Option<String>) {
        let (backend, err) = Self::backend(width, height, prefer_gpu);
        (Self::with_backend(backend, width, height), err)
    }

    /// [`Self::new`], reusing a device a previous renderer handed over (R7).
    ///
    /// A video-settings change re-spawns the render thread (the loop owns `VideoSettings` by
    /// value), but only the fields that pick a *device* need a new one. Everything else — canvas
    /// size, fps, the vertical size, encoder sizes, capture flags — re-initialises its textures on
    /// the same device, which is the expensive part saved. Falls back to a fresh device when the
    /// GPU is not wanted any more or the hand-off cannot be used.
    pub fn new_with_handoff(
        handoff: Option<crate::DeviceHandoff>,
        width: u32,
        height: u32,
        prefer_gpu: bool,
    ) -> (Self, Option<String>) {
        if prefer_gpu {
            if let Some(handoff) = handoff {
                let serial = handoff.serial;
                match GpuCompositor::from_handoff(handoff, width, height) {
                    Ok(g) => {
                        log::info!(
                            "GPU compositor re-initialised on its device (serial {serial}): a \
                             settings change reused the device"
                        );
                        return (
                            Self::with_backend(Backend::Gpu(Box::new(g)), width, height),
                            None,
                        );
                    }
                    Err(e) => log::warn!(
                        "could not re-initialise on the handed-over device ({e}); creating one"
                    ),
                }
            }
        }
        Self::new(width, height, prefer_gpu)
    }

    fn with_backend(backend: Backend, width: u32, height: u32) -> Self {
        Self {
            backend,
            base: (width, height),
            nested: None,
            memo: Memo::default(),
            pool: FramePool::default(),
            opaque: OpaqueMemo::default(),
            pipelined: false,
            nv12: false,
            bgra: true,
            nv12_jfif: false,
            nv12_full_chroma: false,
            nv12_size: None,
            nv12_filter: ferrous_core::ScaleFilter::Auto,
            preview: None,
            memoized: false,
            force_draw: false,
            preview_inputs: None,
            in_flight: None,
            sheet_space: false,
        }
    }

    /// The device this renderer runs on, for the renderer that replaces it (R7). `None` on the CPU
    /// backend, on the window's device, and on a lost device.
    pub fn device_handoff(&self) -> Option<crate::DeviceHandoff> {
        match &self.backend {
            Backend::Gpu(g) => g.device_handoff(),
            Backend::Cpu(_) => None,
        }
    }

    /// [`GpuCompositor::device_serial`]: equal across a re-init means the same device (0 on the CPU
    /// backend).
    pub fn device_serial(&self) -> u64 {
        match &self.backend {
            Backend::Gpu(g) => g.device_serial(),
            Backend::Cpu(_) => 0,
        }
    }

    /// A second renderer on this one's device — the vertical canvas's renderer (R7 follow-up: one
    /// device for both canvases).
    ///
    /// `None` for the CPU backend: the vertical canvas then keeps its own CPU compositor, exactly as
    /// before. On the GPU path it shares the `wgpu::Device`, its `Queue`, the adapter and the
    /// lost-device record, and builds only its own canvas-sized resources (pipelines, canvas,
    /// read-back slots, its rings) — no device, no driver init. That device work is what a
    /// Landscape↔Both↔Vertical toggle used to pay for.
    pub fn new_sharing(&self, width: u32, height: u32) -> Option<Self> {
        match &self.backend {
            Backend::Gpu(g) => match g.new_sharing(width, height) {
                Ok(shared) => Some(Self::with_backend(
                    Backend::Gpu(Box::new(shared)),
                    width,
                    height,
                )),
                Err(e) => {
                    log::warn!("could not build a renderer on the program's device ({e:#})");
                    None
                }
            },
            Backend::Cpu(_) => None,
        }
    }

    fn backend(width: u32, height: u32, prefer_gpu: bool) -> (Backend, Option<String>) {
        if prefer_gpu {
            return match GpuCompositor::new(width, height) {
                Ok(g) if g.is_software() && std::env::var_os("FERROUS_FORCE_GPU").is_none() => (
                    Backend::Cpu(Compositor::new(width, height)),
                    Some(format!(
                        "only a software GPU ({}) is available",
                        g.adapter_name()
                    )),
                ),
                Ok(g) => (Backend::Gpu(Box::new(g)), None),
                Err(e) => (
                    Backend::Cpu(Compositor::new(width, height)),
                    Some(e.to_string()),
                ),
            };
        }
        (Backend::Cpu(Compositor::new(width, height)), None)
    }

    /// Compose the given layers into a video frame.
    ///
    /// # Arguments
    /// * `layers` - The scene layers to compose, in back-to-front order
    ///
    /// # Returns
    /// The composed video frame
    pub fn compose(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        self.compose_timed(layers).frame
    }

    /// True when compositing on the GPU.
    pub fn is_gpu(&self) -> bool {
        matches!(self.backend, Backend::Gpu(_))
    }

    /// Logical canvas size the scene was authored at (the configured video base).
    pub fn base_size(&self) -> (u32, u32) {
        self.base
    }

    /// Size the next composition will produce (the compose size).
    pub fn size(&self) -> (u32, u32) {
        match &self.backend {
            Backend::Cpu(c) => c.size(),
            Backend::Gpu(g) => g.size(),
        }
    }

    /// Places a base-canvas transform on the current compose size. Identity when composing at base.
    pub fn scale_transform(&self, t: Transform) -> Transform {
        // The multiview sheet's layers are authored in the sheet's own pixels (each tile's item is
        // already placed in its cell), so they are not a base-canvas layout to be scaled.
        if self.sheet_space {
            return t;
        }
        t.scaled(self.base, self.size())
    }

    /// While set, transforms handed to the compositor are in the multiview sheet's pixels: the grid
    /// places every tile's item in its cell itself, so [`Self::scale_transform`] leaves them alone.
    /// The engine sets this only around its tile gathering.
    pub fn set_sheet_space(&mut self, on: bool) {
        self.sheet_space = on;
    }

    /// Composes at a new size from now on (P0-6). The base size is unchanged: transforms are still
    /// authored against it. Fails, leaving the old size, when the backend cannot resize (an
    /// in-process encoder or shared ring is attached).
    ///
    /// All memoised frames and pooled buffers belong to the old size, so they are dropped. The
    /// engine keeps the switch lazy (a short grace period) and calls this only when the wanted size
    /// has settled, so a preview toggling between base and output width does not thrash.
    pub fn set_canvas_size(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        if (width, height) == self.size() {
            return Ok(());
        }
        match &mut self.backend {
            Backend::Cpu(c) => c.set_size(width, height),
            Backend::Gpu(g) => g.reconfigure(width, height)?,
        }
        self.memo = Memo::default();
        self.pool = FramePool::default();
        self.preview_inputs = None;
        self.in_flight = None;
        self.memoized = false;
        self.force_draw = true;
        Ok(())
    }

    /// Changes the **logical** (base) canvas size in place (R7 follow-up).
    ///
    /// [`Self::set_canvas_size`] is the P0-6 compose size: it never moves the base, so a settings
    /// change used to need a whole new renderer just to re-author transforms at the new canvas.
    /// This moves the base itself:
    ///
    /// * composing at the base (the normal case, and any session with a ring, an output or a
    ///   transition) reallocates the canvas now, exactly as the restart used to;
    /// * composing at a smaller P0-6 size only re-authors the transforms — the surface is already
    ///   the right size, and the loop's compose-size choice resizes it when it goes back to base;
    /// * a released canvas (R14) only records the size; its allocation follows on the next
    ///   [`Self::set_canvas_usage`].
    ///
    /// Fails, leaving everything as it was, when a size change cannot happen now: a shared ring or
    /// an in-process encoder owns surfaces at the old size (`GpuCompositor::reconfigure`'s refusal).
    /// The render loop treats that as a deferral, not an error, and retries at the next frame
    /// boundary.
    pub fn set_base_size(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        if (width, height) == self.base {
            return Ok(());
        }
        if self.size() == self.base {
            // The surface is the base, so it has to move with it (or be recorded for later, when it
            // is released). At a P0-6 size the surface stays and only the layout changes.
            self.set_canvas_size(width, height)?;
        }
        self.base = (width, height);
        Ok(())
    }

    /// Tells the compositor which canvas it is for and whether it is in use (R14).
    ///
    /// The engine calls this once a frame with the global pair: the main compositor with
    /// `(main_in_use, false)`, the vertical renderer with `(false, vertical_in_use)`. A renderer
    /// whose own flag is off **releases its canvas texture** — a vertical-only session therefore
    /// never allocates the horizontal canvas at all (≈15 MB at 1440p, ≈8 MB at 1080×1920), and an
    /// idle landscape session does not keep the vertical one either. Returns whether the canvas
    /// changed state, so a cached "last picture" can be dropped.
    ///
    /// On the CPU path this is a no-op: there is no persistent canvas texture to release.
    pub fn set_canvas_usage(&mut self, main: bool, vertical: bool) -> bool {
        let changed = match &mut self.backend {
            Backend::Gpu(g) => g.set_canvas_usage(main, vertical),
            Backend::Cpu(_) => false,
        };
        if changed {
            // The same transient state `set_canvas_size` drops: a picture or pending attribution
            // from the old texture must not be reused against the new one.
            self.memo = Memo::default();
            self.pool = FramePool::default();
            self.preview_inputs = None;
            self.in_flight = None;
            self.memoized = false;
            self.force_draw = true;
        }
        changed
    }

    /// Whether this compositor's canvas texture is allocated.
    pub fn canvas_in_use(&self) -> bool {
        match &self.backend {
            Backend::Gpu(g) => g.canvas_in_use(),
            Backend::Cpu(_) => true,
        }
    }

    /// Bytes of the persistent canvas texture (0 once released, or on the CPU path).
    pub fn canvas_texture_bytes(&self) -> u64 {
        match &self.backend {
            Backend::Gpu(g) => g.canvas_texture_bytes(),
            Backend::Cpu(_) => 0,
        }
    }

    /// True when frames that live only in a shared GPU texture can be drawn: the GPU compositor on
    /// the same adapter as the capture. Turns false for good if opening one fails.
    /// Marks the next composition as the program picture for output frame `pts` (GPU encoders copy it).
    pub fn set_encode_pts(&mut self, pts: Option<u64>) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_encode_pts(pts);
        }
    }

    /// Tell the GPU compositor a scene transition is blending this frame, so damage tile mode falls
    /// back to a full compose (BEYOND-OBS B3). No effect on the CPU path.
    pub fn set_transition_active(&mut self, on: bool) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_transition_active(on);
        }
    }

    /// Attaches an output to an in-process hardware encoder group fed straight from the canvas
    /// texture (see [`GpuCompositor::add_encoder`]). Outputs with identical encoding settings share
    /// one session and one canvas copy (P0-1/P0-2); the returned attachment carries this output's
    /// own packet queue for a drain thread to consume.
    pub fn add_gpu_encoder(
        &mut self,
        config: ferrous_nvenc::Config,
        options: crate::EncoderGroupOptions,
    ) -> anyhow::Result<crate::EncoderAttachment> {
        let r = match &mut self.backend {
            Backend::Gpu(g) => g.add_encoder(config, options),
            Backend::Cpu(_) => anyhow::bail!("the CPU compositor can't feed a GPU encoder"),
        };
        // A memoised (static) scene would never be drawn again, so the new encoder would never get
        // its first picture and FFmpeg would wait for video forever: draw the next frame for real.
        self.memo.entries.clear();
        r
    }

    /// Once per output frame, after the program picture (see [`GpuCompositor::encoders_tick`]).
    pub fn encoders_tick(&mut self, pts: u64) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.encoders_tick(pts);
        }
    }

    /// Forces a keyframe on the next picture of every link encoder that holds static frames.
    pub fn force_link_keyframes(&mut self) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.force_link_keyframes();
        }
    }

    /// Get the number of active GPU encoders.
    ///
    /// Returns the count of encoders currently running on the GPU compositor.
    /// Returns 0 if using the CPU backend.
    pub fn gpu_encoder_count(&self) -> usize {
        match &self.backend {
            Backend::Gpu(g) => g.encoder_count(),
            Backend::Cpu(_) => 0,
        }
    }

    /// Pictures the in-process encoders had to leave out so far (see `GpuCompositor::encoder_skipped`).
    pub fn encoder_skipped(&self) -> u64 {
        match &self.backend {
            Backend::Gpu(g) => g.encoder_skipped(),
            Backend::Cpu(_) => 0,
        }
    }

    /// The adapter the GPU compositor draws on (a LUID), for things that must share textures with it.
    pub fn adapter_luid(&self) -> Option<i64> {
        match &self.backend {
            Backend::Gpu(g) => g.adapter_luid(),
            Backend::Cpu(_) => None,
        }
    }

    /// Check if the compositor can take GPU frames directly.
    ///
    /// Returns true if the GPU compositor backend is ready to accept GPU frames
    /// without CPU readback.
    pub fn takes_gpu_frames(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.shared_ok())
    }

    /// Opens a shared GPU frame ahead of drawing it. False means: use the source's CPU frame instead.
    pub fn accepts_gpu_frame(&mut self, frame: &VideoFrame) -> bool {
        match &mut self.backend {
            // NV12 planes the GPU compositor always takes; a shared texture only on the same adapter.
            Backend::Gpu(g) => g.accepts_shared(frame),
            Backend::Cpu(_) => !frame.is_gpu_only(),
        }
    }

    /// True for the GPU compositor, which draws pictures that arrive as NV12 (see
    /// [`ferrous_core::VideoFrame::src_nv12`]) by converting them on the GPU.
    pub fn takes_nv12_frames(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(_))
    }

    /// Reads GPU results a frame late, so the CPU never waits on the GPU.
    /// For one steady stream of compositions only (the program output): any
    /// other composition in between would be mistaken for it, so callers
    /// turn this off around those. No effect on the CPU path.
    pub fn set_pipelined(&mut self, on: bool) {
        self.pipelined = on;
    }

    /// Whether the GPU path should also produce NV12 for the encoders.
    pub fn set_nv12(&mut self, on: bool) {
        self.nv12 = on;
    }

    /// Whether the GPU path copies the picture back as BGRA (default on). Turn it off for frames
    /// where nothing on the CPU looks at the picture (no preview due, no virtual camera, outputs on
    /// NV12 or the GPU encoders): the returned frame then has empty `data`. No effect on the CPU path.
    pub fn set_bgra(&mut self, on: bool) {
        self.bgra = on;
    }

    /// Make the GPU's NV12 in JPEG's YCbCr (BT.601 full range) for the JPEG Link, instead of video's
    /// (BT.709 limited); frames say which in `nv12_jfif`. No effect on the CPU path.
    pub fn set_nv12_jfif(&mut self, on: bool) {
        self.nv12_jfif = on;
    }

    /// Make the JPEG YCbCr's chroma full resolution (4:4:4) instead of 4:2:0: the chroma pass writes
    /// one Cb/Cr pair per pixel, so the frame's `nv12` is `n * 3` bytes (not `n * 3/2`) and the
    /// sender can encode a 4:4:4 JPEG from it without a BGRA read-back. Only meaningful with
    /// [`Self::set_nv12_jfif`]; the two are the Link's format and the engine sets them together.
    pub fn set_nv12_chroma(&mut self, full: bool) {
        if self.nv12_full_chroma != full {
            self.nv12_full_chroma = full;
            // A memoised picture carries the NV12 format it was made in.
            self.force_draw = true;
        }
    }

    /// The NV12 format last requested (for the engine's pair assertions and tests).
    pub fn nv12_jfif(&self) -> bool {
        self.nv12_jfif
    }

    /// Whether the JPEG chroma is 4:4:4 (see [`Self::set_nv12_chroma`]).
    pub fn nv12_full_chroma(&self) -> bool {
        self.nv12_full_chroma
    }

    /// The NV12 pass size last requested (`None` = the canvas).
    pub fn nv12_size(&self) -> Option<(u32, u32)> {
        self.nv12_size
    }

    /// Size of the GPU's NV12 planes when it differs from the canvas: the fused output scale
    /// (P1-1). The Y/UV passes still run once each, but over the encoder's input size, and the
    /// canvas is sampled with [`Self::set_nv12_filter`]. `None` (the default) converts at the
    /// canvas size exactly as before. No effect on the CPU path.
    pub fn set_nv12_size(&mut self, size: Option<(u32, u32)>) {
        if self.nv12_size != size {
            self.nv12_size = size;
            // A memoised picture carries the NV12 of the size it was made at.
            self.force_draw = true;
        }
    }

    /// Filter for that fused scale (the output-scale setting, once `VideoSettings` carries one; the
    /// engine passes `Auto` today). `Auto`, `Bilinear` and `Area` keep the single bilinear tap, so
    /// the default output is unchanged; `Bicubic`/`Lanczos` ask for the kernel.
    ///
    /// Bicubic/Lanczos are not the default on purpose: on the kernel's fixed footprint
    /// (`gpu.rs` `Nv12Filter`) bicubic raises SSIM at a fixed bitrate (0.9589 -> 0.9924 on a 4K ->
    /// 1080p text scene) but lowers VMAF slightly (99.14 -> 97.61), because Catmull-Rom rings at a
    /// fixed kernel size. The footprint must scale with the ratio first (P1-8).
    pub fn set_nv12_filter(&mut self, filter: ferrous_core::ScaleFilter) {
        if self.nv12_filter != filter {
            self.nv12_filter = filter;
            self.force_draw = true;
        }
    }

    /// GPU path: with the next compositions, also draw an RGBA copy at most `width` wide for the UI
    /// preview and read back only that (see [`Renderer::take_preview`]). `None` stops it.
    pub fn set_preview_width(&mut self, width: Option<u32>) {
        self.preview = width;
    }

    /// On the window's own device (see [`share_window_device`]): the texture the last composition drew
    /// the preview into, and its generation (a new one for each new size).
    pub fn window_preview(&self) -> Option<(wgpu::Texture, u64)> {
        match &self.backend {
            Backend::Gpu(g) => g.window_preview(),
            Backend::Cpu(_) => None,
        }
    }

    /// Whether the GPU compositor can export a shareable D3D12 canvas.
    pub fn shared_preview_supported(&self) -> Result<(), String> {
        match &self.backend {
            Backend::Gpu(g) => g.shared_preview_supported(),
            Backend::Cpu(_) => Err("the CPU compositor cannot share a GPU texture".into()),
        }
    }

    /// Enables the 3-slot shared preview ring on the GPU compositor. No effect path on the CPU
    /// compositor; the error says why.
    pub fn enable_shared_preview(&mut self, format: SharedPreviewFormat) -> anyhow::Result<()> {
        self.enable_shared_target(CanvasTarget::Program, format)
    }

    /// Enables `target`'s 3-slot ring at the compositor's canvas size. The CPU backend says why it
    /// cannot (it has no shareable texture).
    pub fn enable_shared_target(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
    ) -> anyhow::Result<()> {
        match &mut self.backend {
            Backend::Gpu(g) => g.enable_shared_target(target, format),
            Backend::Cpu(_) => anyhow::bail!("the CPU compositor cannot share a GPU texture"),
        }
    }

    /// [`Self::enable_shared_target`] with a consumer count (`1..=4`); one consumer is today's
    /// protocol exactly.
    pub fn enable_shared_target_for(
        &mut self,
        target: CanvasTarget,
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        match &mut self.backend {
            Backend::Gpu(g) => g.enable_shared_target_for(target, format, consumers),
            Backend::Cpu(_) => anyhow::bail!("the CPU compositor cannot share a GPU texture"),
        }
    }

    /// Stops publishing the shared preview; the private canvas path is unchanged.
    pub fn disable_shared_preview(&mut self) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.disable_shared_target(CanvasTarget::Program);
        }
    }

    /// Stops publishing `target`; a ring a consumer still holds stays alive.
    pub fn disable_shared_target(&mut self, target: CanvasTarget) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.disable_shared_target(target);
        }
    }

    /// Whether the next composition is the program picture for the shared ring.
    pub fn set_shared_preview_live(&mut self, on: bool) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_shared_target_live(on.then_some(CanvasTarget::Program));
        }
    }

    /// Chooses the target the next composition goes to (or `None` for the private canvas).
    pub fn set_shared_target_live(&mut self, target: Option<CanvasTarget>) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_shared_target_live(target);
        }
    }

    /// Check if the shared preview is currently live.
    ///
    /// Returns true if the GPU compositor is publishing the program picture
    /// to a shared ring for other consumers.
    pub fn shared_preview_live(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.shared_preview_live())
    }

    /// Whether the next composition is destined for `target`'s ring.
    pub fn shared_target_live(&self, target: CanvasTarget) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.shared_target_live(target))
    }

    /// Metadata of the last slot submitted to the shared ring.
    pub fn shared_preview(&self) -> Option<SharedPreview> {
        self.shared_target(CanvasTarget::Program)
    }

    /// Metadata of the last slot submitted to `target`'s ring.
    pub fn shared_target(&self, target: CanvasTarget) -> Option<SharedPreview> {
        match &self.backend {
            Backend::Gpu(g) => g.shared_target(target),
            Backend::Cpu(_) => None,
        }
    }

    /// VRAM held by the shared ring, if enabled.
    pub fn shared_preview_vram(&self) -> Option<u64> {
        self.shared_target_vram(CanvasTarget::Program)
    }

    /// VRAM held by `target`'s ring, if enabled.
    pub fn shared_target_vram(&self, target: CanvasTarget) -> Option<u64> {
        match &self.backend {
            Backend::Gpu(g) => g.shared_target_vram(target),
            Backend::Cpu(_) => None,
        }
    }

    /// Consumers `target`'s ring serves per generation (0 when it has no ring).
    pub fn shared_target_consumers(&self, target: CanvasTarget) -> usize {
        match &self.backend {
            Backend::Gpu(g) => g.shared_target_consumers(target),
            Backend::Cpu(_) => 0,
        }
    }

    /// Whether a window currently holds `target`'s ring (the engine's publication hold does not
    /// count).
    pub fn shared_target_held(&self, target: CanvasTarget) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.shared_target_held(target))
    }

    /// Composes `layers` into `target`'s ring as a side render and publishes it: no read-back, no
    /// damage tiles, no prefix cache, no encoder slots. [`CanvasTarget::Preview`] additionally keeps
    /// a memo of the layers it last drew, so an unchanged staging scene reuses its published slot
    /// (B4); the programme and vertical targets are never memoised. `Ok(None)` when the target has no
    /// live ring (CPU backend, ring not enabled, or a ring that failed and fell back), so the
    /// caller keeps whatever path it had.
    /// This is the studio pane's call; it composes with serial `0`. A caller whose picture can
    /// change while every layer input stays equal (the filters pane's A/B after a LUT was rewritten
    /// in place) uses [`Self::compose_to_target_serial`] instead.
    pub fn compose_to_target(
        &mut self,
        target: CanvasTarget,
        layers: &[Layer<'_>],
    ) -> anyhow::Result<Option<SharedPreview>> {
        self.compose_to_target_serial(target, layers, 0)
    }

    /// [`Self::compose_to_target`] with the caller's chain serial, which is part of the preview
    /// target's memo key: a new serial redraws even when the layers and their filter plans compare
    /// equal (FILTERS-AB's finding 4 - a `.cube` rewritten in place at the same path yields an equal
    /// plan and a stale picture otherwise).
    pub fn compose_to_target_serial(
        &mut self,
        target: CanvasTarget,
        layers: &[Layer<'_>],
        serial: u64,
    ) -> anyhow::Result<Option<SharedPreview>> {
        match &mut self.backend {
            Backend::Gpu(g) => Ok(g.compose_side_serial(target, layers, serial)),
            Backend::Cpu(_) => Ok(None),
        }
    }

    /// Whether side pictures ([`Self::compose_aside`]) can be drawn.
    pub fn draws_asides(&self) -> bool {
        matches!(self.backend, Backend::Gpu(_))
    }

    /// Draws a picture beside the program without touching it; see [`GpuCompositor::compose_aside`].
    pub fn compose_aside(
        &mut self,
        kind: AsideKind,
        tag: u64,
        layers: &[Layer<'_>],
        sprites: &[Sprite],
        size: AsideSize,
    ) -> Option<(wgpu::Texture, u64)> {
        match &mut self.backend {
            Backend::Gpu(g) => g.compose_aside(kind, tag, layers, sprites, size),
            Backend::Cpu(_) => None,
        }
    }

    /// See [`GpuCompositor::take_asides`].
    pub fn take_asides(&mut self) -> Vec<AsidePixels> {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_asides(),
            Backend::Cpu(_) => Vec::new(),
        }
    }

    /// See [`GpuCompositor::keep_asides`].
    pub fn keep_asides(&mut self, keep: impl Fn(AsideKind) -> bool) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.keep_asides(keep);
        }
    }

    /// GPU time of the most recent preview side render, when timestamps are collected (program and
    /// preview passes are measured separately so the pane's cost is not folded into the picture's).
    pub fn last_side_gpu_ms(&self) -> Option<f32> {
        match &self.backend {
            Backend::Gpu(g) => g.last_side_gpu_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// Enables the multiview grid's tile sheet at `size`: **one** ring at the tile-grid size, in
    /// which every tile is composed into its own cell (tier (b) of
    /// `docs/archive/wip/perf/MULTIVIEW-DESIGN.md` §10).
    ///
    /// It is not a [`CanvasTarget`]: nothing requests it through `shared_preview_cfg`, so it cannot
    /// put the programme compose back at the base size (`force_base`), and it never publishes into
    /// the programme's ring.
    pub fn enable_multiview_sheet(
        &mut self,
        size: (u32, u32),
        format: SharedPreviewFormat,
        consumers: usize,
    ) -> anyhow::Result<()> {
        match &mut self.backend {
            Backend::Gpu(g) => g.enable_multiview_sheet(size, format, consumers),
            Backend::Cpu(_) => anyhow::bail!("the CPU compositor cannot share a GPU texture"),
        }
    }

    /// Stops composing the multiview sheet; a ring a consumer still holds stays alive.
    pub fn disable_multiview_sheet(&mut self) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.disable_multiview_sheet();
        }
    }

    /// The sheet size the grid's ring is allocated at (`None` when it has no ring).
    pub fn multiview_sheet_size(&self) -> Option<(u32, u32)> {
        match &self.backend {
            Backend::Gpu(g) => g.multiview_sheet_size(),
            Backend::Cpu(_) => None,
        }
    }

    /// Metadata of the last slot published into the multiview sheet ring.
    pub fn multiview_sheet(&self) -> Option<SharedPreview> {
        match &self.backend {
            Backend::Gpu(g) => g.multiview_sheet(),
            Backend::Cpu(_) => None,
        }
    }

    /// On the window's own device (see [`share_window_device`]): the slot the multiview sheet last
    /// published, as a texture the window samples directly, and its generation. `None` on a
    /// compositor with its own device, before the first sheet and after the grid is withdrawn.
    pub fn window_multiview_sheet(&self) -> Option<(wgpu::Texture, u64)> {
        match &self.backend {
            Backend::Gpu(g) => g.window_multiview_sheet(),
            Backend::Cpu(_) => None,
        }
    }

    /// Whether a window holds the multiview sheet ring.
    pub fn multiview_sheet_held(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.multiview_sheet_held())
    }

    /// Consumers the sheet ring serves per generation (0 when it has no ring).
    pub fn multiview_sheet_consumers(&self) -> usize {
        match &self.backend {
            Backend::Gpu(g) => g.multiview_sheet_consumers(),
            Backend::Cpu(_) => 0,
        }
    }

    /// VRAM held by the sheet ring (three canvases at the sheet size).
    pub fn multiview_sheet_vram(&self) -> Option<u64> {
        match &self.backend {
            Backend::Gpu(g) => g.multiview_sheet_vram(),
            Backend::Cpu(_) => None,
        }
    }

    /// GPU time of the last multiview sheet pass that could be read (milliseconds), and how many
    /// cells it drew. The per-tile cost is that time divided by the cell count.
    pub fn last_multiview_sheet_gpu_ms(&self) -> Option<f32> {
        match &self.backend {
            Backend::Gpu(g) => g.last_multiview_sheet_gpu_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// How many cells the last sheet compose drew.
    pub fn multiview_sheet_drawn(&self) -> u32 {
        match &self.backend {
            Backend::Gpu(g) => g.multiview_sheet_drawn(),
            Backend::Cpu(_) => 0,
        }
    }

    /// Composes `tiles` into the multiview sheet and publishes it (no read-back, nothing on the
    /// programme's path). A cell whose layers and serial still describe what it holds keeps its
    /// pixels and costs nothing; every other cell is redrawn in one scissored pass.
    pub fn compose_multiview_sheet(
        &mut self,
        tiles: &[MultiviewTile<'_>],
    ) -> Option<SharedPreview> {
        match &mut self.backend {
            Backend::Gpu(g) => g.compose_multiview_sheet(tiles),
            Backend::Cpu(_) => None,
        }
    }

    /// Whether the compositor draws on the window's own device.
    pub fn on_window_device(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.on_window_device())
    }

    /// Whether the last composition was served from the memo (nothing was drawn).
    pub fn last_was_memoized(&self) -> bool {
        self.memoized
    }

    /// Draw the next composition even if the memo matches (a scene change or the end of a
    /// transition must reach the preview texture).
    pub fn force_next_draw(&mut self) {
        self.force_draw = true;
    }

    /// The GPU-made preview of the frame last returned, if one was drawn: (width, height, RGBA).
    pub fn take_preview(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_preview(),
            Backend::Cpu(_) => None,
        }
    }

    /// Composes and reports per-layer cost: measured CPU milliseconds on the
    /// CPU path; on the GPU path, the pass's measured GPU time split across
    /// layers by covered area (an estimate, flagged as such). A memo hit
    /// reports zero cost, because nothing was drawn.
    pub fn compose_timed(&mut self, layers: &[Layer<'_>]) -> Composed {
        self.compose_timed_sprites(layers, &[])
    }

    /// [`Renderer::compose_timed`] with sprites drawn over their layers at compose time (the
    /// cursor overlay). Sprites move independently of the layer set, so a composition with any
    /// sprite never uses the memo: the memo key is the layer set alone.
    pub fn compose_timed_sprites(&mut self, layers: &[Layer<'_>], sprites: &[Sprite]) -> Composed {
        // A memoised frame only counts if it has what this frame needs.
        let gpu = matches!(self.backend, Backend::Gpu(_));
        self.memoized = false;
        let canvas = self.size();
        // Drop layers that cannot paint a pixel, and layers a provably opaque layer above covers
        // completely, before the backend sees them: no upload, no filter pass, no draw, and a
        // hidden live source no longer defeats the memo (`occludes` has the proof; anything it
        // cannot prove is kept). `drawn` is a subsequence of `layers`, so the picture (and its
        // z-order) is unchanged, and every input that can change the cull is part of the key used
        // everywhere below.
        //
        // Not while sprites are drawn: a `Sprite::after` is an index into this list, so dropping a
        // layer would move the cursor to another layer's z-order (and a sprite whose index no
        // longer exists is dropped by the backend). A sprite-bearing picture never hits the memo
        // anyway, so there is nothing for the cull to win there.
        let culled = (layer_cull_enabled()
            && sprites.is_empty()
            && anything_culled(layers, canvas, &mut self.opaque))
        .then(|| cull_layers(layers, canvas, &mut self.opaque));
        let keep = culled.as_ref().map(|(_, keep)| keep.as_slice());
        let drawn = culled
            .as_ref()
            .map(|(drawn, _)| drawn.as_slice())
            .unwrap_or(layers);
        // A preview on the window's own device is the texture drawn by the last real composition:
        // an unchanged scene can reuse it as-is, so a memo hit is allowed once one exists. A
        // read-back preview needs the picture itself, hence the BGRA requirement below.
        let need_bgra = self.bgra || !gpu || (self.preview.is_some() && !self.on_window_device());
        let need_nv12 = self.nv12 && gpu;
        let preview_ready = self.preview.is_none()
            || !gpu
            || matches!(&self.backend, Backend::Gpu(g) if g.has_preview_width(self.preview.unwrap_or(0)));
        let window_preview = self.preview.is_some() && self.on_window_device();
        // A memo hit may only skip drawing if the window preview texture already holds this exact
        // layer set. Otherwise the preview would keep an older scene/layout.
        let preview_matches = !window_preview
            || self
                .preview_inputs
                .as_ref()
                .is_some_and(|p| same_inputs(p, drawn));
        let forced = std::mem::take(&mut self.force_draw);
        // A live shared preview must draw every composition: a memo hit would skip the queue submit
        // the Qt consumer waits on (and the first frame would never reach the ring).
        let shared_live = matches!(&self.backend, Backend::Gpu(g) if g.shared_preview_live());
        if sprites.is_empty() && !forced && !shared_live {
            if let Some(frame) = self
                .memo
                .get(false, drawn)
                .filter(|_| preview_ready && preview_matches)
                .filter(|f| {
                    (!need_bgra || !f.data.is_empty())
                        && (!need_nv12
                            || f.nv12.as_ref().is_some_and(|n| {
                                f.nv12_jfif == self.nv12_jfif
                                    && n.len()
                                        == nv12_bytes(
                                            self.nv12_size.unwrap_or(self.base),
                                            self.nv12_full_chroma,
                                        )
                            }))
                })
            {
                self.memoized = true;
                return Composed {
                    frame,
                    cpu_ms: vec![0.0; layers.len()],
                    gpu_ms: Vec::new(),
                    gpu_total_ms: None,
                };
            }
        }
        let out = match &mut self.backend {
            Backend::Cpu(c) => {
                let baked = bake_filters(drawn);
                let plain = baked_layers(drawn, &baked);
                let (frame, cpu_ms) = c.compose_timed_with_sprites(&plain, sprites, &mut self.pool);
                Composed {
                    frame,
                    cpu_ms: expand_ms(keep, cpu_ms),
                    gpu_ms: Vec::new(),
                    gpu_total_ms: None,
                }
            }
            Backend::Gpu(g) => {
                let t = std::time::Instant::now();
                let (w, h) = g.size();
                g.set_want_bgra(self.bgra);
                g.set_nv12_jfif(self.nv12_jfif);
                g.set_nv12_chroma(self.nv12_full_chroma);
                g.set_nv12_size(self.nv12_size);
                g.set_nv12_filter(self.nv12_filter);
                g.set_preview_width(self.preview);
                let (buf, _) = if self.bgra {
                    self.pool.take((w * h * 4) as usize)
                } else {
                    (Vec::new(), false)
                };
                let frame = if self.pipelined {
                    let (frame, is_current) =
                        g.compose_pipelined_sprites(drawn, sprites, buf, self.nv12);
                    // The frame that came back belongs to the inputs it was
                    // submitted with; remember it under those. A sprite-bearing
                    // picture is never memoised: the cursor moved since it was
                    // drawn.
                    if sprites.is_empty() {
                        let owner = if is_current {
                            Some(inputs_of(drawn))
                        } else {
                            self.in_flight.take()
                        };
                        if let Some(inputs) = owner {
                            self.memo.put_inputs(false, inputs, &frame);
                        }
                        self.in_flight = Some(inputs_of(drawn));
                    } else {
                        self.in_flight = None;
                    }
                    frame
                } else {
                    // R13: a synchronous composition keeps the frame the pipeline has in flight —
                    // it lives in a read-back slot this call will not use (`compose_into_sprites`
                    // picks the other one), and its canvas pixels are already captured by the copy
                    // enqueued with its own submit. The Renderer no longer knows which inputs that
                    // frame belongs to, so it is handed back without being memoised (the memo is a
                    // cache, not a correctness path).
                    self.in_flight = None;
                    g.compose_into_sprites(drawn, sprites, buf, self.nv12)
                };
                let wall = t.elapsed().as_secs_f32() * 1000.0;
                let areas: Vec<f32> = drawn
                    .iter()
                    .map(|l| {
                        let (w, h) = l.transform.output_size(l.frame.width, l.frame.height);
                        (w * h).max(0.0)
                    })
                    .collect();
                let total_area: f32 = areas.iter().sum::<f32>().max(1.0);
                let gpu_total = g.last_gpu_ms();
                let share = |a: &f32| a / total_area;
                let cpu_ms = expand_ms(keep, areas.iter().map(|a| wall * share(a)).collect());
                let gpu_ms = gpu_total
                    .map(|g| expand_ms(keep, areas.iter().map(|a| g * share(a)).collect()))
                    .unwrap_or_default();
                Composed {
                    frame,
                    // Upload + submit + readback CPU time, shared the same way.
                    cpu_ms,
                    gpu_ms,
                    gpu_total_ms: gpu_total,
                }
            }
        };
        if sprites.is_empty() && (!self.pipelined || matches!(self.backend, Backend::Cpu(_))) {
            self.memo.put(false, drawn, &out.frame);
        }
        // A passed-through source frame isn't ours to recycle.
        if !drawn
            .iter()
            .any(|l| std::sync::Arc::ptr_eq(&l.frame.data, &out.frame.data))
        {
            self.pool.track(&out.frame);
        }
        if window_preview {
            self.preview_inputs = Some(inputs_of(drawn));
        }
        out
    }

    /// The canvas a nested scene is laid out on, when it is not this renderer's own: a scene inside
    /// the vertical canvas is still the wide picture.
    pub fn set_nested_size(&mut self, size: (u32, u32)) {
        if self.nested != Some(size) {
            self.nested = Some(size);
            self.memo = Memo::default();
        }
    }

    /// See [`Self::set_nested_size`]; the base canvas by default.
    pub fn nested_size(&self) -> (u32, u32) {
        self.nested.unwrap_or(self.base)
    }

    /// Composes onto a transparent canvas (for nested scenes, which must
    /// let what's beneath show through). Always on the CPU path.
    pub fn compose_transparent(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        // Same cull as `compose_timed_sprites`: nothing that cannot paint a pixel on this canvas, or
        // that a provably opaque layer above covers, reaches the compositor, and the memo is keyed
        // on exactly the layers that are drawn.
        // Scaled as this canvas is, since the layers were (see `scale_transform`).
        let (size, base) = (self.size(), self.base);
        let (w, h) = self.nested.map_or(size, |(w, h)| {
            let by = |v: u32, to: u32, of: u32| {
                (u64::from(v) * u64::from(to) / u64::from(of.max(1))).max(2) as u32
            };
            (by(w, size.0, base.0), by(h, size.1, base.1))
        });
        let culled = (layer_cull_enabled() && anything_culled(layers, (w, h), &mut self.opaque))
            .then(|| cull_layers(layers, (w, h), &mut self.opaque));
        let layers = culled
            .as_ref()
            .map(|(drawn, _)| drawn.as_slice())
            .unwrap_or(layers);
        if let Some(frame) = self.memo.get(true, layers) {
            return frame;
        }
        let mut c = Compositor::new(w, h);
        c.background = [0, 0, 0, 0];
        let baked = bake_filters(layers);
        let (frame, _) = c.compose_timed_with(&baked_layers(layers, &baked), &mut self.pool);
        self.memo.put(true, layers, &frame);
        if !layers
            .iter()
            .any(|l| std::sync::Arc::ptr_eq(&l.frame.data, &frame.data))
        {
            self.pool.track(&frame);
        }
        frame
    }

    /// The last GPU pass time, when on the GPU path with timestamp queries.
    pub fn last_gpu_ms(&self) -> Option<f32> {
        match &self.backend {
            Backend::Gpu(g) => g.last_gpu_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// GPU milliseconds of the last composite pass and of the NV12 conversion passes, once each (for the perf log).
    pub fn take_perf_ms(&mut self) -> (Option<f32>, Option<f32>) {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_perf_ms(),
            Backend::Cpu(_) => (None, None),
        }
    }

    /// GPU milliseconds of the whole last compose submission (its passes, the copies between them
    /// and the encoder feed), once (for the perf log's `other` bucket). `None` if the device cannot
    /// timestamp an encoder or collection is off.
    pub fn take_perf_total_ms(&mut self) -> Option<f32> {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_perf_total_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// The last submission's segment spans in milliseconds, once:
    /// `[copy+restore, read-back copy, preview, encoder feed]`.
    ///
    /// `take_perf_total_ms` spans the whole submission; these say where that time went, so the perf
    /// log's `other` bucket stops being a residual.
    pub fn take_perf_segments_ms(&mut self) -> Option<[f32; gpu::SEGMENTS]> {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_perf_segments_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// GPU milliseconds of the preview pass's own render pass, once (for the perf log). `None` when
    /// the pass did not run, collection is off, or the adapter has no timestamps.
    pub fn take_preview_perf_ms(&mut self) -> Option<f32> {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_preview_perf_ms(),
            Backend::Cpu(_) => None,
        }
    }

    /// Turns GPU pass timestamp collection on or off (a stats consumer is watching). A no-op on the
    /// CPU path. Off by default: see [`GpuCompositor::set_timestamp_collection`].
    pub fn set_timestamp_collection(&mut self, on: bool) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_timestamp_collection(on);
        }
    }

    /// Whether GPU pass timestamps are being collected (always false on the CPU path).
    pub fn timestamp_collection(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.timestamp_collection())
    }

    /// The live allocations by label, largest total first (see [`Self::device_memory`]).
    pub fn device_memory_by_label(&self) -> Vec<(String, usize, u64)> {
        let Backend::Gpu(g) = &self.backend else {
            return Vec::new();
        };
        let mut by: std::collections::HashMap<String, (usize, u64)> = Default::default();
        for a in g
            .device
            .generate_allocator_report()
            .into_iter()
            .flat_map(|r| r.allocations)
        {
            let e = by.entry(a.name).or_default();
            e.0 += 1;
            e.1 += a.size;
        }
        let mut list: Vec<_> = by.into_iter().map(|(l, (n, b))| (l, n, b)).collect();
        list.sort_by_key(|x| std::cmp::Reverse(x.2));
        list
    }

    /// What the GPU device holds right now: live allocations and their bytes, everything on it
    /// included (canvases, caches, rings, the window's own textures when it shares the device).
    /// `None` on the CPU path or a backend that cannot tell. It walks every allocation: for tests
    /// and diagnostics, never per frame.
    pub fn device_memory(&self) -> Option<(usize, u64)> {
        match &self.backend {
            Backend::Gpu(g) => {
                let r = g.device.generate_allocator_report()?;
                Some((r.allocations.len(), r.total_allocated_bytes))
            }
            Backend::Cpu(_) => None,
        }
    }

    /// Pipeline work since the last call (compose/filter/NV12 passes, canvas copies, read-backs,
    /// encoder submits and VRAM gauges). Zero on the CPU path, which allocates nothing per frame.
    pub fn take_pipeline_counters(&mut self) -> PipelineCounters {
        match &mut self.backend {
            Backend::Gpu(g) => g.take_pipeline_counters(),
            Backend::Cpu(_) => PipelineCounters::default(),
        }
    }

    /// The counters the last [`Self::take_pipeline_counters`] call handed out.
    pub fn pipeline_counters(&self) -> PipelineCounters {
        match &self.backend {
            Backend::Gpu(g) => g.pipeline_counters(),
            Backend::Cpu(_) => PipelineCounters::default(),
        }
    }

    /// Milliseconds the last GPU read-back blocked waiting for the GPU (0 on the CPU path).
    pub fn gpu_wait_ms(&self) -> f32 {
        match &self.backend {
            Backend::Gpu(g) => g.last_wait_ms(),
            Backend::Cpu(_) => 0.0,
        }
    }

    /// The GPU device's loss record; `None` on the CPU path (nothing to lose).
    pub fn device_health(&self) -> Option<std::sync::Arc<DeviceHealth>> {
        match &self.backend {
            Backend::Gpu(g) => Some(g.device_health().clone()),
            Backend::Cpu(_) => None,
        }
    }

    /// True when the GPU compositor draws on the window device the shell lent (see
    /// [`share_window_device`]); false on its own device and on the CPU path.
    pub fn uses_window_device(&self) -> bool {
        matches!(&self.backend, Backend::Gpu(g) if g.uses_window_device())
    }

    /// Releases a lost GPU device's resources before the renderer is dropped (see
    /// [`GpuCompositor::teardown_after_loss`]); `None` on the CPU path.
    pub fn teardown_after_loss(&self) -> Option<DeviceTeardown> {
        match &self.backend {
            Backend::Gpu(g) => Some(g.teardown_after_loss()),
            Backend::Cpu(_) => None,
        }
    }

    /// Debug hook: destroys the GPU device on purpose (no effect on the CPU path).
    pub fn force_device_loss(&self) {
        if let Backend::Gpu(g) = &self.backend {
            g.force_device_loss();
        }
    }

    /// (GPU waits that gave up in a row, in total); (0, 0) on the CPU path.
    pub fn gpu_stalls(&self) -> (u32, u64) {
        match &self.backend {
            Backend::Gpu(g) => g.stalls(),
            Backend::Cpu(_) => (0, 0),
        }
    }

    /// Get a human-readable description of the backend.
    ///
    /// Returns a string describing whether the compositor is using CPU or GPU,
    /// including adapter details for GPU.
    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::Cpu(_) => "CPU".into(),
            Backend::Gpu(g) => format!("GPU: {}", g.adapter_name()),
        }
    }
}

/// Recent compositions keyed by their inputs. Entries hold the input
/// buffers, so a key's pointers can't be reused by new frames while it
/// lives; the oldest entry goes first once full.
#[derive(Default)]
struct Memo {
    entries: Vec<MemoEntry>,
    tick: u64,
}

struct MemoEntry {
    transparent: bool,
    inputs: Inputs,
    output: VideoFrame,
    used: u64,
}

const MEMO_ENTRIES: usize = 8;

impl Memo {
    fn matches(e: &MemoEntry, transparent: bool, layers: &[Layer<'_>]) -> bool {
        e.transparent == transparent
            && e.inputs.len() == layers.len()
            && e.inputs.iter().zip(layers).all(|((d, w, h, t, f), l)| {
                std::sync::Arc::ptr_eq(d, l.frame.identity())
                    && *w == l.frame.width
                    && *h == l.frame.height
                    && *t == l.transform
                    && f.as_slice() == l.filters
            })
    }

    fn get(&mut self, transparent: bool, layers: &[Layer<'_>]) -> Option<VideoFrame> {
        self.tick += 1;
        let tick = self.tick;
        let e = self
            .entries
            .iter_mut()
            .find(|e| Self::matches(e, transparent, layers))?;
        e.used = tick;
        Some(e.output.clone())
    }

    fn put(&mut self, transparent: bool, layers: &[Layer<'_>], output: &VideoFrame) {
        self.put_inputs(transparent, inputs_of(layers), output);
    }

    fn put_inputs(&mut self, transparent: bool, inputs: Inputs, output: &VideoFrame) {
        let entry = MemoEntry {
            transparent,
            inputs,
            output: output.clone(),
            used: self.tick,
        };
        // Same layout with fresher buffers (a live source moved on):
        // replace that entry, so live scenes hold one slot, not eight.
        let same_layout = |e: &MemoEntry| {
            e.transparent == transparent
                && e.inputs.len() == entry.inputs.len()
                && e.inputs.iter().zip(&entry.inputs).all(
                    |((_, w, h, t, f), (_, w2, h2, t2, f2))| {
                        (w, h, t) == (w2, h2, t2) && f.len() == f2.len()
                    },
                )
        };
        if let Some(e) = self.entries.iter_mut().find(|e| same_layout(e)) {
            *e = entry;
            return;
        }
        if self.entries.len() >= MEMO_ENTRIES {
            if let Some(i) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)
            {
                self.entries.swap_remove(i);
            }
        }
        self.entries.push(entry);
    }
}

/// One layer to compose: a frame, its placement and its filters.
#[derive(Clone, Copy)]
pub struct Layer<'a> {
    pub frame: &'a VideoFrame,
    pub transform: Transform,
    /// Video filters to run on `frame` before it is drawn: on the GPU as passes over the texture, on
    /// the CPU through the matching CPU filters. Empty for an unfiltered layer.
    pub filters: &'a [filters::GpuFilter],
}

/// A small picture drawn over a layer at compose time, after that layer and before the next one.
///
/// The display capture uses it for the mouse pointer: the capture hands over the cursor image and
/// position, and the compositor draws it, so a cursor moving over a desktop that stopped presenting
/// still moves. `transform` is already in canvas pixels (the caller applies the source's own scale,
/// crop and rotation), so a sprite is just another quad.
#[derive(Clone)]
pub struct Sprite {
    /// Index of the layer it belongs to: it draws right after that layer, under every later one.
    pub after: usize,
    /// The sprite's picture, in BGRA (a cursor image is a few kilobytes).
    pub frame: VideoFrame,
    /// Placement and scale on the canvas.
    pub transform: Transform,
    /// Monochrome cursor: draw with the destination-inverting blend (`src * (1 - dst) + dst * (1 -
    /// srcA)`), which turns its white pixels into an inversion of the desktop.
    pub invert: bool,
}

/// CPU compositor.
pub struct Compositor {
    width: u32,
    height: u32,
    background: [u8; 4],
}

impl Compositor {
    /// Create a new CPU compositor with the given dimensions.
    ///
    /// # Arguments
    /// * `width` - Canvas width in pixels
    /// * `height` - Canvas height in pixels
    ///
    /// # Returns
    /// A new `Compositor` instance ready to compose frames.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            background: [0, 0, 0, 255],
        }
    }

    /// Get the compositor's canvas dimensions.
    ///
    /// Returns the (width, height) of the canvas this compositor produces.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Composes at a new size. The pixels are rebuilt from the transforms on the next composition;
    /// only the canvas dimensions live here.
    pub fn set_size(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    /// Compose the given layers into a video frame.
    ///
    /// # Arguments
    /// * `layers` - The scene layers to compose, in back-to-front order
    ///
    /// # Returns
    /// The composed video frame
    pub fn compose(&self, layers: &[Layer<'_>]) -> VideoFrame {
        self.compose_timed(layers).0
    }

    /// Also returns the milliseconds spent drawing each layer.
    pub fn compose_timed(&self, layers: &[Layer<'_>]) -> (VideoFrame, Vec<f32>) {
        self.compose_timed_with(layers, &mut FramePool::default())
    }

    /// [`Compositor::compose_timed`], drawing into a buffer from `pool`.
    pub fn compose_timed_with(
        &self,
        layers: &[Layer<'_>],
        pool: &mut FramePool,
    ) -> (VideoFrame, Vec<f32>) {
        self.compose_timed_with_sprites(layers, &[], pool)
    }

    /// [`Compositor::compose_timed_with`] plus sprites drawn over their layers (the cursor overlay).
    pub fn compose_timed_with_sprites(
        &self,
        layers: &[Layer<'_>],
        sprites: &[Sprite],
        pool: &mut FramePool,
    ) -> (VideoFrame, Vec<f32>) {
        let (cw, ch) = (self.width as usize, self.height as usize);
        // An opaque, unscaled, full-canvas bottom layer (a camera or display
        // capture at canvas size) hides the background completely: start
        // from it instead of painting and then overdrawing every pixel, and
        // when it's the only layer, pass its buffer through untouched. A
        // sprite drawn over it rules both shortcuts out.
        if sprites.is_empty() {
            if let Some(first) = layers.first() {
                let t0 = std::time::Instant::now();
                if self.covers_opaquely(first) {
                    let mut times = vec![0.0; layers.len()];
                    if layers.len() == 1 {
                        times[0] = t0.elapsed().as_secs_f32() * 1000.0;
                        return (first.frame.clone(), times);
                    }
                    let (mut canvas, _) = pool.take(cw * ch * 4);
                    canvas.copy_from_slice(&first.frame.data);
                    times[0] = t0.elapsed().as_secs_f32() * 1000.0;
                    for (layer, ms) in layers.iter().zip(times.iter_mut()).skip(1) {
                        let t = std::time::Instant::now();
                        self.draw(&mut canvas, layer);
                        *ms = t.elapsed().as_secs_f32() * 1000.0;
                    }
                    return (VideoFrame::new(self.width, self.height, canvas), times);
                }
            }
        }
        // A fresh buffer is already zeroed (transparent); a recycled one, or
        // any other background colour, needs painting.
        let (mut canvas, fresh) = pool.take(cw * ch * 4);
        if !(fresh && self.background == [0, 0, 0, 0]) {
            canvas.par_chunks_exact_mut(cw * 4).for_each(|row| {
                for px in row.as_chunks_mut::<4>().0.iter_mut() {
                    px.copy_from_slice(&self.background);
                }
            });
        }
        let mut times = Vec::with_capacity(layers.len());
        for (i, layer) in layers.iter().enumerate() {
            let t = std::time::Instant::now();
            self.draw(&mut canvas, layer);
            for sprite in sprites.iter().filter(|s| s.after == i) {
                self.draw_sprite(&mut canvas, sprite);
            }
            times.push(t.elapsed().as_secs_f32() * 1000.0);
        }
        (VideoFrame::new(self.width, self.height, canvas), times)
    }

    /// True when `layer` paints every canvas pixel at full opacity with
    /// its pixels unchanged: same size, no crop/scale/offset/rotation,
    /// and every source pixel opaque.
    fn covers_opaquely(&self, layer: &Layer<'_>) -> bool {
        let (f, t) = (layer.frame, &layer.transform);
        // Only a Normal, unfiltered, full BGRA buffer may pass through untouched: a blend
        // mode would change the pixels against the background, and a GPU-only/NV12-only
        // frame has no BGRA data (its alpha scan would be vacuously true).
        t.blend == ferrous_core::BlendMode::Normal
            && layer.filters.is_empty()
            && f.data.len() == f.width as usize * f.height as usize * 4
            && (f.width, f.height) == (self.width, self.height)
            && t.crop == [0; 4]
            && t.x == 0.0
            && t.y == 0.0
            && !(t.flip_x || t.flip_y)
            && t.scale_x == 1.0
            && t.scale_y == 1.0
            && t.opacity >= 1.0
            && !t.is_rotated()
            && f.data
                .par_chunks(1 << 16)
                .all(|c| c.as_chunks::<4>().0.iter().all(|p| p[3] == 255))
    }

    fn draw(&self, canvas: &mut [u8], layer: &Layer<'_>) {
        let f = layer.frame;
        let t = &layer.transform;
        let [cl, ct, cr, cb] = t.crop;
        let src_w = f.width.saturating_sub(cl + cr);
        let src_h = f.height.saturating_sub(ct + cb);
        if src_w == 0 || src_h == 0 || t.scale_x <= 0.0 || t.scale_y <= 0.0 || t.opacity <= 0.0 {
            return;
        }
        // GPU-only and NV12-only frames carry no BGRA data; drawing them would index an
        // empty/short buffer. The caller refetches a CPU frame for those.
        if f.data.len() != f.width as usize * f.height as usize * 4 {
            return;
        }
        if t.is_rotated() {
            return self.draw_rotated(canvas, layer);
        }
        let dst_w = src_w as f32 * t.scale_x;
        let dst_h = src_h as f32 * t.scale_y;
        let x0 = t.x.max(0.0).floor() as i64;
        let y0 = t.y.max(0.0).floor() as i64;
        let x1 = ((t.x + dst_w).ceil() as i64).min(self.width as i64);
        let y1 = ((t.y + dst_h).ceil() as i64).min(self.height as i64);
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        let cw = self.width as usize;
        let sw = f.width as usize;
        let src = f.data.as_slice();
        let opacity = (t.opacity.clamp(0.0, 1.0) * 256.0) as u32;
        let mode = t.blend;
        let point = t.scale_filter == ferrous_core::ScaleFilter::Point;
        let identity = (t.scale_x - 1.0).abs() < 1e-6
            && (t.scale_y - 1.0).abs() < 1e-6
            && t.x.fract() == 0.0
            && t.y.fract() == 0.0;

        // A canvas pixel's place in the drawn box, from the side the picture starts on.
        let along_x = |x: f32| if t.flip_x { t.x + dst_w - x } else { x - t.x };
        let along_y = |y: f32| if t.flip_y { t.y + dst_h - y } else { y - t.y };

        // Per-column source coordinates in 16.8 fixed point, shared by all rows.
        let inv_sx = 1.0 / t.scale_x;
        let inv_sy = 1.0 / t.scale_y;
        let cols: Vec<(usize, usize, u32)> = (x0..x1)
            .map(|x| {
                let mut sx =
                    (along_x(x as f32 + 0.5) * inv_sx - 0.5).clamp(0.0, (src_w - 1) as f32);
                if point {
                    sx = sx.round();
                }
                let i = sx.floor() as usize;
                let frac = ((sx - i as f32) * 256.0) as u32;
                (
                    cl as usize + i,
                    cl as usize + (i + 1).min(src_w as usize - 1),
                    frac,
                )
            })
            .collect();

        // Shrunk layers average an n x n grid of bilinear taps over each pixel's footprint (as the GPU
        // path does), instead of skipping texels.
        let shrink_n: Option<usize> = {
            let r = inv_sx.max(inv_sy);
            let single_tap = matches!(
                t.scale_filter,
                ferrous_core::ScaleFilter::Point | ferrous_core::ScaleFilter::Bilinear
            );
            (r > 1.25 && !single_tap).then(|| (r.ceil() as usize).min(8))
        };

        canvas
            .par_chunks_exact_mut(cw * 4)
            .enumerate()
            .skip(y0 as usize)
            .take((y1 - y0) as usize)
            .for_each(|(y, row)| {
                let mut sy =
                    (along_y(y as f32 + 0.5) * inv_sy - 0.5).clamp(0.0, (src_h - 1) as f32);
                if point {
                    sy = sy.round();
                }
                let iy = sy.floor() as usize;
                let fy = ((sy - iy as f32) * 256.0) as u32;
                let r0 = (ct as usize + iy) * sw * 4;
                let r1 = (ct as usize + (iy + 1).min(src_h as usize - 1)) * sw * 4;
                // Unscaled, fully opaque row: a straight copy gives the same
                // pixels as the blend below, an order of magnitude faster.
                if identity
                    && !t.flip_x
                    && opacity >= 256
                    && !cols.is_empty()
                    && mode == ferrous_core::BlendMode::Normal
                {
                    let (a0, n) = (cols[0].0, cols.len());
                    let s = &src[r0 + a0 * 4..r0 + (a0 + n) * 4];
                    if s.as_chunks::<4>().0.iter().all(|p| p[3] == 255) {
                        row[x0 as usize * 4..(x0 as usize + n) * 4].copy_from_slice(s);
                        return;
                    }
                }
                let (s0, s1) = (&src[r0..r0 + sw * 4], &src[r1..r1 + sw * 4]);
                let pixel =
                    |s: &[u8], i: usize| -> [u8; 4] { s[i * 4..i * 4 + 4].try_into().unwrap() };
                for (k, &(a, b, fx)) in cols.iter().enumerate() {
                    let d = (x0 as usize + k) * 4;
                    let mut px = [0u32; 4];
                    if let Some(n) = shrink_n {
                        let x = x0 as usize + k;
                        let step = 1.0 / n as f32;
                        let mut acc = [0f32; 4];
                        for j in 0..n {
                            let ty = along_y(y as f32 + 0.5) * inv_sy - 0.5
                                + ((j as f32 + 0.5) * step - 0.5) * inv_sy;
                            for i in 0..n {
                                let tx = along_x(x as f32 + 0.5) * inv_sx - 0.5
                                    + ((i as f32 + 0.5) * step - 0.5) * inv_sx;
                                let s = bilerp(
                                    src,
                                    sw,
                                    (cl as usize, ct as usize),
                                    (src_w as usize, src_h as usize),
                                    tx,
                                    ty,
                                );
                                for c in 0..3 {
                                    acc[c] += s[c] * s[3];
                                }
                                acc[3] += s[3];
                            }
                        }
                        let a = acc[3] * step * step;
                        if acc[3] > 0.0 {
                            for c in 0..3 {
                                px[c] = (acc[c] / acc[3]).round().clamp(0.0, 255.0) as u32;
                            }
                        }
                        px[3] = a.round().clamp(0.0, 255.0) as u32;
                    } else if identity {
                        let p = pixel(s0, a);
                        for c in 0..4 {
                            px[c] = p[c] as u32;
                        }
                    } else {
                        // One bounds check per source pixel, not per channel.
                        let (p00, p01, p10, p11) =
                            (pixel(s0, a), pixel(s0, b), pixel(s1, a), pixel(s1, b));
                        for c in 0..4 {
                            let top = p00[c] as u32 * (256 - fx) + p01[c] as u32 * fx;
                            let bot = p10[c] as u32 * (256 - fx) + p11[c] as u32 * fx;
                            px[c] = (top * (256 - fy) + bot * fy) >> 16;
                        }
                    }
                    let alpha = (px[3] * opacity) >> 8;
                    let out = &mut row[d..d + 4];
                    if mode != ferrous_core::BlendMode::Normal {
                        blend_mode(out, px, alpha.min(255), mode);
                    } else if alpha >= 255 {
                        out[0] = px[0] as u8;
                        out[1] = px[1] as u8;
                        out[2] = px[2] as u8;
                        out[3] = 255;
                    } else if alpha > 0 && out[3] == 255 {
                        let inv = 255 - alpha;
                        for c in 0..3 {
                            out[c] = ((px[c] * alpha + out[c] as u32 * inv) / 255) as u8;
                        }
                    } else if alpha > 0 {
                        // Straight-alpha "over" onto a translucent canvas.
                        let da = out[3] as u32;
                        let oa = alpha * 255 + da * (255 - alpha); // scaled by 255
                        for c in 0..3 {
                            out[c] = ((px[c] * alpha * 255 + out[c] as u32 * da * (255 - alpha))
                                / oa.max(1)) as u8;
                        }
                        out[3] = (oa / 255) as u8;
                    }
                }
            });
    }
}

/// Bilinear sample of the cropped source region at (`sx`, `sy`) in region pixels, clamped to its edge.
fn bilerp(
    src: &[u8],
    stride_px: usize,
    origin: (usize, usize),
    size: (usize, usize),
    sx: f32,
    sy: f32,
) -> [f32; 4] {
    let sx = sx.clamp(0.0, (size.0 - 1) as f32);
    let sy = sy.clamp(0.0, (size.1 - 1) as f32);
    let (ix, iy) = (sx.floor() as usize, sy.floor() as usize);
    let (fx, fy) = (sx - ix as f32, sy - iy as f32);
    let (jx, jy) = ((ix + 1).min(size.0 - 1), (iy + 1).min(size.1 - 1));
    let at = |x: usize, y: usize| -> &[u8] {
        let i = ((origin.1 + y) * stride_px + origin.0 + x) * 4;
        &src[i..i + 4]
    };
    let (p00, p01, p10, p11) = (at(ix, iy), at(jx, iy), at(ix, jy), at(jx, jy));
    let mut out = [0f32; 4];
    for c in 0..4 {
        let top = p00[c] as f32 * (1.0 - fx) + p01[c] as f32 * fx;
        let bot = p10[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
        out[c] = top * (1.0 - fy) + bot * fy;
    }
    out
}

impl Compositor {
    /// Draws one sprite over the canvas: the normal layer path for a colour cursor, the
    /// destination-inverting path for a monochrome one.
    fn draw_sprite(&self, canvas: &mut [u8], sprite: &Sprite) {
        if sprite.invert {
            self.draw_sprite_inverted(canvas, sprite);
            return;
        }
        self.draw(
            canvas,
            &Layer {
                frame: &sprite.frame,
                transform: sprite.transform,
                filters: &[],
            },
        );
    }

    /// A monochrome cursor under the destination-inverting blend. The mapping is the rotated-layer
    /// one (which reduces to the axis-aligned case when `rotation` is zero), sampled bilinearly;
    /// only the blend differs.
    fn draw_sprite_inverted(&self, canvas: &mut [u8], sprite: &Sprite) {
        let f = &sprite.frame;
        let t = &sprite.transform;
        let src_w = f.width as usize;
        let src_h = f.height as usize;
        if src_w == 0
            || src_h == 0
            || f.data.len() != src_w * src_h * 4
            || t.scale_x <= 0.0
            || t.scale_y <= 0.0
            || t.opacity <= 0.0
        {
            return;
        }
        let (w, h) = t.output_size(f.width, f.height);
        let (bx0, by0, bx1, by1) = t.bounds(f.width, f.height);
        let x0 = (bx0.floor() as i64 - 1).max(0) as usize;
        let y0 = (by0.floor() as i64 - 1).max(0) as usize;
        let x1 = ((bx1.ceil() as i64 + 1).min(self.width as i64)).max(0) as usize;
        let y1 = ((by1.ceil() as i64 + 1).min(self.height as i64)).max(0) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (cx, cy) = (t.x + w / 2.0, t.y + h / 2.0);
        let (c, s) = t.rotation_cs();
        let (hw, hh) = (w / 2.0, h / 2.0);
        let (inv_sx, inv_sy) = (1.0 / t.scale_x, 1.0 / t.scale_y);
        let cw = self.width as usize;
        let src = f.data.as_slice();
        let opacity = t.opacity.clamp(0.0, 1.0);
        canvas
            .par_chunks_exact_mut(cw * 4)
            .enumerate()
            .skip(y0)
            .take(y1 - y0)
            .for_each(|(y, row)| {
                let dy = y as f32 + 0.5 - cy;
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - cx;
                    // Inverse rotation into the sprite's own frame (origin at its centre).
                    let lx = dx * c + dy * s;
                    let ly = -dx * s + dy * c;
                    let cover = ((hw - lx.abs()).min(hh - ly.abs()) + 0.5).clamp(0.0, 1.0);
                    if cover <= 0.0 {
                        continue;
                    }
                    let sx = ((lx + hw) * inv_sx - 0.5).clamp(0.0, (src_w - 1) as f32);
                    let sy = ((ly + hh) * inv_sy - 0.5).clamp(0.0, (src_h - 1) as f32);
                    let (ix, iy) = (sx.floor() as usize, sy.floor() as usize);
                    let (fx, fy) = (
                        ((sx - ix as f32) * 256.0) as u32,
                        ((sy - iy as f32) * 256.0) as u32,
                    );
                    let jx = (ix + 1).min(src_w - 1);
                    let jy = (iy + 1).min(src_h - 1);
                    let r0 = iy * src_w * 4;
                    let r1 = jy * src_w * 4;
                    let mut px = [0u32; 4];
                    for ch in 0..4 {
                        let top = src[r0 + ix * 4 + ch] as u32 * (256 - fx)
                            + src[r0 + jx * 4 + ch] as u32 * fx;
                        let bot = src[r1 + ix * 4 + ch] as u32 * (256 - fx)
                            + src[r1 + jx * 4 + ch] as u32 * fx;
                        px[ch] = (top * (256 - fy) + bot * fy) >> 16;
                    }
                    let alpha = ((px[3] as f32) * opacity * cover).round() as u32;
                    blend_invert(&mut row[x * 4..x * 4 + 4], px, alpha.min(255));
                }
            });
    }
}

/// The hardware cursor's "invert the desktop" blend: `src * (1 - dst) + dst * (1 - srcA)`.
///
/// With the monochrome encoding in `ferrous_capture::cursor`, opaque white becomes `1 - dst`
/// (inversion), black stays black, and zero-alpha white leaves the destination alone.
fn blend_invert(out: &mut [u8], px: [u32; 4], alpha: u32) {
    if alpha == 0 {
        return;
    }
    let a = alpha as f32 / 255.0;
    for c in 0..3 {
        let s = px[c] as f32 / 255.0;
        let d = out[c] as f32 / 255.0;
        let v = s * (1.0 - d) + d * (1.0 - a);
        out[c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    let oa = a + (out[3] as f32 / 255.0) * (1.0 - a);
    out[3] = (oa.clamp(0.0, 1.0) * 255.0).round() as u8;
}

impl Compositor {
    /// Rotated layers: every canvas pixel in the rotated box's bounds is
    /// mapped back into the box, sampled bilinearly, and its alpha scaled by
    /// how much of the pixel the box covers, so edges are antialiased.
    fn draw_rotated(&self, canvas: &mut [u8], layer: &Layer<'_>) {
        let f = layer.frame;
        let t = &layer.transform;
        let [cl, ct, cr, cb] = t.crop;
        let src_w = f.width.saturating_sub(cl + cr) as usize;
        let src_h = f.height.saturating_sub(ct + cb) as usize;
        let (w, h) = t.output_size(f.width, f.height);
        let (bx0, by0, bx1, by1) = t.bounds(f.width, f.height);
        let x0 = (bx0.floor() as i64 - 1).max(0) as usize;
        let y0 = (by0.floor() as i64 - 1).max(0) as usize;
        let x1 = ((bx1.ceil() as i64 + 1).min(self.width as i64)).max(0) as usize;
        let y1 = ((by1.ceil() as i64 + 1).min(self.height as i64)).max(0) as usize;
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (cx, cy) = (t.x + w / 2.0, t.y + h / 2.0);
        let (c, s) = t.rotation_cs();
        let (hw, hh) = (w / 2.0, h / 2.0);
        let (inv_sx, inv_sy) = (1.0 / t.scale_x, 1.0 / t.scale_y);
        let cw = self.width as usize;
        let sw = f.width as usize;
        let src = f.data.as_slice();
        let opacity = t.opacity.clamp(0.0, 1.0);
        let mode = t.blend;
        canvas
            .par_chunks_exact_mut(cw * 4)
            .enumerate()
            .skip(y0)
            .take(y1 - y0)
            .for_each(|(y, row)| {
                let dy = y as f32 + 0.5 - cy;
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - cx;
                    // Inverse rotation into the box's frame (origin at its centre).
                    let lx = dx * c + dy * s;
                    let ly = -dx * s + dy * c;
                    let cover = ((hw - lx.abs()).min(hh - ly.abs()) + 0.5).clamp(0.0, 1.0);
                    if cover <= 0.0 {
                        continue;
                    }
                    let (lx, ly) = (
                        if t.flip_x { -lx } else { lx },
                        if t.flip_y { -ly } else { ly },
                    );
                    let sx = ((lx + hw) * inv_sx - 0.5).clamp(0.0, (src_w - 1) as f32);
                    let sy = ((ly + hh) * inv_sy - 0.5).clamp(0.0, (src_h - 1) as f32);
                    let (ix, iy) = (sx.floor() as usize, sy.floor() as usize);
                    let (fx, fy) = (
                        ((sx - ix as f32) * 256.0) as u32,
                        ((sy - iy as f32) * 256.0) as u32,
                    );
                    let (a, b) = (cl as usize + ix, cl as usize + (ix + 1).min(src_w - 1));
                    let r0 = (ct as usize + iy) * sw * 4;
                    let r1 = (ct as usize + (iy + 1).min(src_h - 1)) * sw * 4;
                    let mut px = [0u32; 4];
                    for ch in 0..4 {
                        let top = src[r0 + a * 4 + ch] as u32 * (256 - fx)
                            + src[r0 + b * 4 + ch] as u32 * fx;
                        let bot = src[r1 + a * 4 + ch] as u32 * (256 - fx)
                            + src[r1 + b * 4 + ch] as u32 * fx;
                        px[ch] = (top * (256 - fy) + bot * fy) >> 16;
                    }
                    let alpha = ((px[3] as f32) * opacity * cover).round() as u32;
                    blend_mode(&mut row[x * 4..x * 4 + 4], px, alpha.min(255), mode);
                }
            });
    }
}

/// `px` (alpha given separately) combined onto `out` by `mode`, matching the GPU compositor.
fn blend_mode(out: &mut [u8], px: [u32; 4], alpha: u32, mode: ferrous_core::BlendMode) {
    use ferrous_core::BlendMode as M;
    if mode == M::Normal {
        return blend(out, px, alpha);
    }
    if alpha == 0 {
        return;
    }
    let a = alpha as f32 / 255.0;
    for c in 0..3 {
        let (s, d) = (px[c] as f32 / 255.0, out[c] as f32 / 255.0);
        let v = match mode {
            M::Normal => unreachable!(),
            M::Additive => d + s * a,
            M::Subtract => d - s * a,
            M::Screen => d + s * a * (1.0 - d),
            M::Multiply => d * (1.0 + (s - 1.0) * a),
            M::Lighten => d.max(s * a),
            M::Darken => d.min(1.0 + (s - 1.0) * a),
        };
        out[c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

/// Straight-alpha "over" of `px` (BGRA, alpha given separately) onto `out`.
fn blend(out: &mut [u8], px: [u32; 4], alpha: u32) {
    if alpha >= 255 {
        out[0] = px[0] as u8;
        out[1] = px[1] as u8;
        out[2] = px[2] as u8;
        out[3] = 255;
    } else if alpha > 0 && out[3] == 255 {
        let inv = 255 - alpha;
        for c in 0..3 {
            out[c] = ((px[c] * alpha + out[c] as u32 * inv) / 255) as u8;
        }
    } else if alpha > 0 {
        let da = out[3] as u32;
        let oa = alpha * 255 + da * (255 - alpha);
        for c in 0..3 {
            out[c] = ((px[c] * alpha * 255 + out[c] as u32 * da * (255 - alpha)) / oa.max(1)) as u8;
        }
        out[3] = (oa / 255) as u8;
    }
}

/// Downscales a BGRA frame for the UI preview and converts it to RGBA.
/// Returns `(width, height, rgba)`.
///
/// Each output pixel averages the source pixels under it (up to 4x4
/// samples). Picking one source pixel instead made fine detail shimmer and
/// crawl as it moved, which reads as a choppy preview.
pub fn preview_rgba(frame: &VideoFrame, max_width: u32) -> (u32, u32, Vec<u8>) {
    let scale = (max_width.max(1) as f32 / frame.width as f32).min(1.0);
    let w = ((frame.width as f32 * scale).round() as u32).max(1);
    let h = ((frame.height as f32 * scale).round() as u32).max(1);
    let (sw, sh) = (frame.width as usize, frame.height as usize);
    let src = frame.data.as_slice();
    let mut out = vec![0u8; (w * h * 4) as usize];
    let ratio = 1.0 / scale;
    let taps = (ratio.ceil() as usize).clamp(1, 4);
    // Sample positions inside each output pixel's footprint, per axis.
    let positions = |n: usize, limit: usize| -> Vec<[usize; 4]> {
        (0..n)
            .map(|o| {
                let mut p = [0usize; 4];
                for (t, slot) in p.iter_mut().enumerate().take(taps) {
                    let f = (o as f32 + (t as f32 + 0.5) / taps as f32) * ratio;
                    *slot = (f as usize).min(limit - 1);
                }
                p
            })
            .collect()
    };
    let xs = positions(w as usize, sw);
    let ys = positions(h as usize, sh);
    let n = (taps * taps) as u32;
    out.par_chunks_exact_mut(w as usize * 4)
        .zip(ys.par_iter())
        .for_each(|(row, sy)| {
            for (x, sx) in xs.iter().enumerate() {
                let mut acc = [0u32; 3];
                for &yy in &sy[..taps] {
                    let base = yy * sw;
                    for &xx in &sx[..taps] {
                        let i = (base + xx) * 4;
                        acc[0] += src[i + 2] as u32;
                        acc[1] += src[i + 1] as u32;
                        acc[2] += src[i] as u32;
                    }
                }
                let d = &mut row[x * 4..x * 4 + 4];
                d[0] = ((acc[0] + n / 2) / n) as u8;
                d[1] = ((acc[1] + n / 2) / n) as u8;
                d[2] = ((acc[2] + n / 2) / n) as u8;
                d[3] = 255;
            }
        });
    (w, h, out)
}

#[cfg(test)]
mod tests {
    /// The opaque shortcut must not pass a blended layer through untouched: Multiply of
    /// white over the opaque-black background is black, not the raw white source.
    #[test]
    fn covers_opaquely_respects_blend_mode() {
        let frame = crate::VideoFrame::solid(4, 4, [255, 255, 255, 255]);
        let layer = [crate::Layer {
            frame: &frame,
            transform: crate::Transform {
                blend: ferrous_core::BlendMode::Multiply,
                ..Default::default()
            },
            filters: &[],
        }];
        let out = crate::Compositor::new(4, 4).compose(&layer);
        assert_eq!(&out.data[..4], &[0, 0, 0, 255]);
    }

    /// A GPU-only/NV12-only frame has no BGRA data: it must be skipped, not passed
    /// through as an empty canvas or indexed into.
    #[test]
    fn gpu_only_frames_do_not_panic_the_cpu_compositor() {
        let nv12 = crate::VideoFrame::from_nv12(4, 4, std::sync::Arc::new(vec![16u8; 16 + 8]));
        let layer = [crate::Layer {
            frame: &nv12,
            transform: crate::Transform::default(),
            filters: &[],
        }];
        let out = crate::Compositor::new(4, 4).compose(&layer);
        assert_eq!(out.data.len(), 4 * 4 * 4);
        assert_eq!(&out.data[..4], &[0, 0, 0, 255]);

        let red = crate::VideoFrame::solid(4, 4, [0, 0, 255, 255]);
        let layers = [
            crate::Layer {
                frame: &red,
                transform: crate::Transform::default(),
                filters: &[],
            },
            crate::Layer {
                frame: &nv12,
                transform: crate::Transform::default(),
                filters: &[],
            },
        ];
        let out = crate::Compositor::new(4, 4).compose(&layers);
        assert_eq!(&out.data[..4], &[0, 0, 255, 255]);
    }

    /// R7 of `docs/archive/wip/perf/AUDIT-RENDER-PIPELINE.md`: a settings re-init that only needs new
    /// textures keeps the GPU device (same serial, new size); a change that wants a different
    /// device — here a fresh start, which is what an adapter-level change does — creates one.
    #[test]
    fn a_reinitialised_renderer_keeps_its_device_and_a_fresh_start_does_not() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (r, err) = crate::Renderer::new(64, 48, true);
        if err.is_some() || !r.is_gpu() {
            eprintln!("no GPU; skipping");
            return;
        }
        let serial = r.device_serial();
        assert_ne!(serial, 0, "a compositor's own device has a serial");
        let handoff = r.device_handoff().expect("own device, not lost");
        let (mut r2, err2) = crate::Renderer::new_with_handoff(Some(handoff), 96, 64, true);
        assert!(
            err2.is_none(),
            "re-init on the handed-over device: {err2:?}"
        );
        assert!(r2.is_gpu());
        assert_eq!(
            r2.device_serial(),
            serial,
            "a size-only re-init must reuse the device"
        );
        assert_eq!(r2.size(), (96, 64), "and run at the new size");
        // Pixels are composed as usual on the reused device.
        let frame = crate::VideoFrame::solid(32, 32, [1, 2, 3, 255]);
        let layer = [crate::Layer {
            frame: &frame,
            transform: crate::Transform::default(),
            filters: &[],
        }];
        assert_eq!(&r2.compose(&layer).data[..4], &[1, 2, 3, 255]);
        // A fresh start (an adapter-level change) creates a new device.
        let (r3, _) = crate::Renderer::new(96, 64, true);
        assert!(r3.is_gpu());
        assert_ne!(
            r3.device_serial(),
            serial,
            "a fresh start must create a new device"
        );
    }

    /// R7 follow-up: a base-canvas change is applied in place on the same device, and a canvas a
    /// ring (or an in-process encoder) owns is refused without moving anything — the render loop
    /// reads that as "defer", not "error".
    #[test]
    fn a_base_size_change_moves_in_place_and_a_ring_defers_it() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = crate::Renderer::new(64, 48, true);
        if err.is_some() || !r.is_gpu() {
            eprintln!("no GPU; skipping");
            return;
        }
        let serial = r.device_serial();
        // No consumer: the base moves now, on the same device, and the canvas follows it.
        r.set_base_size(96, 64).expect("an idle canvas resizes");
        assert_eq!(r.base_size(), (96, 64));
        assert_eq!(r.size(), (96, 64));
        assert_eq!(
            r.device_serial(),
            serial,
            "an in-place resize must not touch the device"
        );
        // The transform space moved with it: a full-base layer still covers the canvas.
        let frame = crate::VideoFrame::solid(32, 32, [9, 8, 7, 255]);
        let composed = r.compose(&[crate::Layer {
            frame: &frame,
            transform: crate::Transform::default(),
            filters: &[],
        }]);
        assert_eq!((composed.width, composed.height), (96, 64));
        assert_eq!(&composed.data[..4], &[9, 8, 7, 255]);

        // A shared ring owns surfaces at the old size: the resize is refused and nothing moves, so
        // the loop can keep its applied snapshot and retry later.
        if let Err(reason) = r.shared_preview_supported() {
            eprintln!("no shared rings on this device ({reason}); skipping the refusal half");
            return;
        }
        r.enable_shared_target(
            crate::CanvasTarget::Program,
            crate::SharedPreviewFormat::Bgra8,
        )
        .expect("shared ring");
        let err = r
            .set_base_size(128, 96)
            .expect_err("a ring pins the canvas size");
        assert!(
            err.to_string().contains("shared preview ring"),
            "the refusal names the ring: {err:#}"
        );
        assert_eq!(r.base_size(), (96, 64), "the base did not move");
        assert_eq!(r.size(), (96, 64), "and neither did the canvas");
        assert_eq!(r.device_serial(), serial);
    }

    #[test]
    fn pipelined_renderer_settles_on_the_current_scene_and_memoises_it() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(32, 32, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        r.set_pipelined(true);
        let (a, b) = (
            VideoFrame::solid(32, 32, [255, 0, 0, 255]),
            VideoFrame::solid(32, 32, [0, 0, 255, 255]),
        );
        fn l(f: &VideoFrame) -> [Layer<'_>; 1] {
            [Layer {
                frame: f,
                transform: Transform::default(),
                filters: &[],
            }]
        }
        for _ in 0..3 {
            assert_eq!(&r.compose(&l(&a)).data[..4], &[255, 0, 0, 255]);
        }
        // Switching scenes shows at most one stale frame, then the new one
        // for good, even though identical layers are memoised.
        let outs: Vec<[u8; 4]> = (0..4)
            .map(|_| r.compose(&l(&b)).data[..4].try_into().unwrap())
            .collect();
        assert!(outs[0] == [255, 0, 0, 255] || outs[0] == [0, 0, 255, 255]);
        assert_eq!(outs[2], [0, 0, 255, 255], "{outs:?}");
        assert_eq!(outs[3], [0, 0, 255, 255], "{outs:?}");
        // Back to synchronous: exact and immediate.
        r.set_pipelined(false);
        assert_eq!(&r.compose(&l(&a)).data[..4], &[255, 0, 0, 255]);
    }

    /// Only the visible part of an NV12 picture is uploaded and converted, and the result is the same picture
    /// as drawing the whole of it: every filter, scale, offset (hanging off any edge) and crop.
    #[test]
    fn a_partly_visible_nv12_picture_draws_exactly_like_the_whole_of_it() {
        use ferrous_core::ScaleFilter::*;
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (cw, ch) = (96u32, 72u32);
        let (mut r, err) = Renderer::new(cw, ch, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let (w, h) = (320u32, 180u32);
        let luma = (w * h) as usize;
        let mut saw_smaller = false;
        let mut n = 0;
        for (i, (x, y, sx, sy, crop)) in [
            (-100.0f32, -20.0f32, 0.83f32, 0.83f32, [0u32, 0, 0, 0]),
            (-150.5, 3.25, 1.0, 1.0, [0, 0, 0, 0]),
            (10.0, -90.0, 0.47, 0.77, [0, 0, 0, 0]),
            (-30.0, -30.0, 0.31, 0.31, [10, 6, 4, 2]),
            (40.0, 20.0, 1.93, 1.93, [100, 40, 120, 60]),
            (-200.3, 0.1, 1.37, 1.37, [0, 0, 0, 0]),
            (0.0, 0.0, 0.21, 0.21, [0, 0, 0, 0]),
            (-60.4, -45.2, 2.9, 2.9, [0, 0, 0, 0]),
        ]
        .into_iter()
        .enumerate()
        {
            for filter in [Auto, Point, Bilinear, Bicubic, Lanczos, Area] {
                let nv12 = noise(40 + i as u64, luma * 3 / 2);
                let mut bgra = vec![0u8; luma * 4];
                ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut bgra);
                let whole = VideoFrame::new(w, h, bgra);
                let part = VideoFrame::from_nv12(w, h, std::sync::Arc::new(nv12));
                let tf = Transform {
                    x,
                    y,
                    scale_x: sx,
                    scale_y: sy,
                    crop,
                    scale_filter: filter,
                    ..Transform::default()
                };
                let a = r.compose(&[Layer {
                    frame: &whole,
                    transform: tf,
                    filters: &[],
                }]);
                let a = a.data.to_vec();
                let b = r.compose(&[Layer {
                    frame: &part,
                    transform: tf,
                    filters: &[],
                }]);
                let worst = b
                    .data
                    .iter()
                    .zip(&a)
                    .map(|(p, q)| p.abs_diff(*q))
                    .max()
                    .unwrap_or(0);
                let count = b.data.iter().zip(&a).filter(|(p, q)| p != q).count();
                eprintln!("case {i} {filter:?}: worst {worst}, {count} bytes differ");
                if count > 0 {
                    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
                    for (k, (p, q)) in b.data.chunks(4).zip(a.chunks(4)).enumerate() {
                        if p != q {
                            let (px, py) = (k as u32 % cw, k as u32 / cw);
                            x0 = x0.min(px);
                            x1 = x1.max(px);
                            y0 = y0.min(py);
                            y1 = y1.max(py);
                        }
                    }
                    eprintln!(
                        "   differing box x {x0}..={x1} y {y0}..={y1}; region {:?}",
                        crate::gpu::nv12_region_for_test(
                            &Layer {
                                frame: &part,
                                transform: tf,
                                filters: &[]
                            },
                            cw as f32,
                            ch as f32
                        )
                    );
                }
                // Nearest-pixel sampling flips to the neighbouring pixel where a sample lands on a texel boundary,
                // and float rounding differs between the two textures there: a few rows or columns at most.
                if filter == Point {
                    assert!(
                        count * 100 <= b.data.len() * 12,
                        "case {i} {filter:?}: {count} bytes differ"
                    );
                } else {
                    assert!(
                        worst <= 1,
                        "case {i} {filter:?}: worst difference {worst} in {count} bytes"
                    );
                }
                let Backend::Gpu(g) = &r.backend else {
                    unreachable!()
                };
                let _ = g;
                n += 1;
            }
            // Whether a smaller part was really used for this transform.
            let tf = Transform {
                x,
                y,
                scale_x: sx,
                scale_y: sy,
                crop,
                ..Transform::default()
            };
            let f = VideoFrame::from_nv12(w, h, std::sync::Arc::new(vec![0; luma * 3 / 2]));
            saw_smaller |= crate::gpu::nv12_region_for_test(
                &Layer {
                    frame: &f,
                    transform: tf,
                    filters: &[],
                },
                cw as f32,
                ch as f32,
            )
            .is_some();
        }
        assert!(
            n > 40 && saw_smaller,
            "the test must exercise the partial path"
        );
    }

    /// Layers that can't put a pixel on the canvas (invisible, or entirely outside it) cost nothing: no
    /// texture is made for them, and the picture is exactly what the visible layers alone give.
    #[test]
    fn layers_that_draw_nothing_are_not_uploaded() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (w, h) = (64u32, 48u32);
        let (mut r, err) = Renderer::new(w, h, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let pic = |seed: u64| VideoFrame::new(32, 24, noise(seed, 32 * 24 * 4));
        let (a, off, hidden, rotated_off, edge) = (pic(1), pic(2), pic(3), pic(4), pic(5));
        let tf = |x: f32, y: f32| Transform {
            x,
            y,
            ..Transform::default()
        };
        let base = [Layer {
            frame: &a,
            transform: tf(10.0, 10.0),
            filters: &[],
        }];
        let expected = r.compose(&base).data.to_vec();
        let layers = [
            Layer {
                frame: &a,
                transform: tf(10.0, 10.0),
                filters: &[],
            },
            Layer {
                frame: &off,
                transform: tf(500.0, 10.0),
                filters: &[],
            },
            Layer {
                frame: &hidden,
                transform: Transform {
                    opacity: 0.0,
                    ..tf(5.0, 5.0)
                },
                filters: &[],
            },
            Layer {
                frame: &rotated_off,
                transform: Transform {
                    rotation: 33.0,
                    ..tf(-400.0, -400.0)
                },
                filters: &[],
            },
        ];
        let out = r.compose(&layers);
        assert_eq!(
            out.data.as_slice(),
            expected.as_slice(),
            "the picture is only what the visible layer draws"
        );
        let Backend::Gpu(g) = &r.backend else {
            unreachable!()
        };
        assert_eq!(
            g.cached_textures(),
            1,
            "only the visible layer got a texture"
        );
        // One that just touches the canvas edge is still drawn.
        let with_edge = [
            Layer {
                frame: &a,
                transform: tf(10.0, 10.0),
                filters: &[],
            },
            Layer {
                frame: &edge,
                transform: tf(60.0, 40.0),
                filters: &[],
            },
        ];
        let out = r.compose(&with_edge);
        assert_ne!(
            out.data.as_slice(),
            expected.as_slice(),
            "a layer overlapping the canvas edge must still draw"
        );
        let Backend::Gpu(g) = &r.backend else {
            unreachable!()
        };
        assert_eq!(g.cached_textures(), 2);
    }

    /// The cull keeps exactly the layers that can paint: invisible and fully offscreen unrotated
    /// layers go, while anything on the edge, filtered, or rotated stays (a filter can bleed past its
    /// box and a rotated box turns outside the unrotated one). Order is preserved.
    #[test]
    fn cull_layers_keeps_exactly_what_can_paint() {
        use crate::filters::GpuFilter;
        let canvas = (64u32, 48u32);
        let f = VideoFrame::solid(32, 24, [255, 0, 0, 255]);
        let mut opaque = OpaqueMemo::default();
        let one = |x: f32, y: f32, t: Transform| Layer {
            frame: &f,
            transform: Transform { x, y, ..t },
            filters: &[],
        };

        // Entirely right of, left of, below and above the canvas: not a pixel.
        for (x, y) in [
            (64.0, 0.0),
            (-32.0, 0.0),
            (0.0, 48.0),
            (0.0, -24.0),
            (500.0, 500.0),
        ] {
            let l = one(x, y, Transform::default());
            assert!(!layer_contributes(&l, canvas), "offscreen at {x},{y}");
            assert!(
                cull_layers(std::slice::from_ref(&l), canvas, &mut opaque)
                    .0
                    .is_empty(),
                "culled at {x},{y}"
            );
        }

        // Partly on the canvas (a fraction of an edge pixel still rounds into one): kept.
        for (x, y) in [(63.0, 10.0), (10.0, 47.0), (-31.5, 10.0), (10.0, -23.5)] {
            let l = one(x, y, Transform::default());
            assert!(layer_contributes(&l, canvas), "partly visible at {x},{y}");
        }

        // Zero opacity paints nothing, even with a filter plan.
        let scroll = GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        for filters in [&[][..], std::slice::from_ref(&scroll)] {
            let l = Layer {
                frame: &f,
                transform: Transform {
                    opacity: 0.0,
                    ..Default::default()
                },
                filters,
            };
            assert!(!layer_contributes(&l, canvas), "zero opacity");
        }

        // A crop that eats the whole picture, or a zero scale, has no area.
        let cropped = Layer {
            frame: &f,
            transform: Transform {
                crop: [32, 0, 0, 0],
                ..Default::default()
            },
            filters: &[],
        };
        assert!(!layer_contributes(&cropped, canvas), "empty crop");
        let flat = Layer {
            frame: &f,
            transform: Transform {
                scale_y: 0.0,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(!layer_contributes(&flat, canvas), "zero height");

        // A filtered layer offscreen is kept: filter bleed is not modelled by the box.
        let filtered = Layer {
            frame: &f,
            transform: Transform {
                x: 500.0,
                ..Default::default()
            },
            filters: std::slice::from_ref(&scroll),
        };
        assert!(layer_contributes(&filtered, canvas), "filtered stays");

        // A rotated layer offscreen is kept: its box turns outside the unrotated one.
        let rotated = one(
            500.0,
            500.0,
            Transform {
                rotation: 33.0,
                ..Default::default()
            },
        );
        assert!(layer_contributes(&rotated, canvas), "rotated stays");

        // Mixed list: only the droppable ones go, and the rest keep their z-order.
        let off = one(500.0, 0.0, Transform::default());
        let a = one(1.0, 2.0, Transform::default());
        let hidden = one(
            3.0,
            4.0,
            Transform {
                opacity: 0.0,
                ..Default::default()
            },
        );
        let b = one(5.0, 6.0, Transform::default());
        let mixed = [off, a, hidden, filtered, rotated, b];
        let kept = cull_layers(&mixed, canvas, &mut opaque).0;
        let order: Vec<(f32, f32)> = kept
            .iter()
            .map(|l| (l.transform.x, l.transform.y))
            .collect();
        assert_eq!(
            order,
            vec![(1.0, 2.0), (500.0, 0.0), (500.0, 500.0), (5.0, 6.0)],
            "kept layers stay in order"
        );
    }

    /// Culling is invisible: a scene with offscreen and zero-opacity layers composes exactly like
    /// the same scene without them, on the CPU, and GPU and CPU still agree with them present.
    #[test]
    fn offscreen_layers_do_not_change_the_picture() {
        let (w, h) = (96u32, 72u32);
        let base = VideoFrame::solid(w, h, [30, 60, 90, 255]);
        let red = VideoFrame::solid(20, 16, [0, 0, 255, 255]);
        let blue = VideoFrame::solid(24, 18, [255, 0, 0, 255]);
        let off = VideoFrame::solid(20, 16, [0, 255, 0, 255]);
        let visible = [
            Layer {
                frame: &base,
                transform: Transform::default(),
                filters: &[],
            },
            Layer {
                frame: &red,
                transform: Transform {
                    x: 10.0,
                    y: 8.0,
                    opacity: 0.6,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &blue,
                transform: Transform {
                    x: 40.0,
                    y: 30.0,
                    rotation: 30.0,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        let mut with_offscreen = visible.to_vec();
        with_offscreen.extend([
            Layer {
                frame: &off,
                transform: Transform {
                    x: 500.0,
                    y: 10.0,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &off,
                transform: Transform {
                    opacity: 0.0,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &off,
                transform: Transform {
                    x: -40.0,
                    y: -40.0,
                    rotation: 45.0,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &off,
                transform: Transform {
                    x: 0.0,
                    y: 72.0,
                    ..Default::default()
                },
                filters: &[],
            },
        ]);

        let (mut cpu, _) = Renderer::new(w, h, false);
        let reference = cpu.compose(&visible).data.to_vec();
        let culled = cpu.compose(&with_offscreen).data.to_vec();
        assert_eq!(
            culled, reference,
            "the offscreen layers must not change the CPU picture"
        );
        // The memo is keyed on the visible layers, so an offscreen layer coming and going between
        // otherwise identical scenes still hits it (a hidden live source no longer forces redraws).
        let mut with_culled = visible.to_vec();
        with_culled.extend([
            Layer {
                frame: &off,
                transform: Transform {
                    x: 500.0,
                    y: 10.0,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &off,
                transform: Transform {
                    opacity: 0.0,
                    ..Default::default()
                },
                filters: &[],
            },
        ]);
        // The memo is keyed on the visible layers, so an offscreen layer coming and going between
        // otherwise identical scenes still hits it (a hidden live source no longer forces redraws).
        let first = cpu.compose(&visible);
        let second = cpu.compose(&with_culled);
        assert_eq!(first.data.as_slice(), second.data.as_slice());
        assert!(
            cpu.last_was_memoized(),
            "the visible scene was not memoised"
        );
        assert!(
            std::sync::Arc::ptr_eq(&first.data, &second.data),
            "a culled layer must not defeat the memo"
        );

        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut gpu, err) = Renderer::new(w, h, true);
        if err.is_some() || !matches!(gpu.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping the GPU half");
            return;
        }
        let on_gpu = gpu.compose(&with_offscreen).data.to_vec();
        let diffs: Vec<i32> = reference
            .iter()
            .zip(&on_gpu)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .collect();
        let mean = diffs.iter().sum::<i32>() as f32 / diffs.len() as f32;
        let max = *diffs.iter().max().unwrap();
        assert!(mean < 0.5, "GPU vs CPU mean diff {mean}");
        assert!(max <= 8, "GPU vs CPU max diff {max}");
    }

    /// The parity contract for every layer shape the cull can meet: composed through the renderer
    /// (which culls) and through the bare compositor (what builds before the cull did), byte for
    /// byte. The partly offscreen and rotated layers must survive the cull; the entirely offscreen
    /// and zero-opacity ones must not.
    #[test]
    fn the_cull_is_invisible_for_every_layer_shape() {
        let (w, h) = (160u32, 120u32);
        let backdrop = VideoFrame::solid(w, h, [30, 60, 90, 255]);
        let red = VideoFrame::solid(24, 18, [0, 0, 255, 255]);
        let blue = VideoFrame::solid(20, 16, [255, 0, 0, 255]);
        let mut opaque = OpaqueMemo::default();

        let plain = |layers: &[Layer<'_>]| Compositor::new(w, h).compose(layers).data.to_vec();
        let through = |layers: &[Layer<'_>]| {
            let (mut r, _) = Renderer::new(w, h, false);
            r.compose(layers).data.to_vec()
        };
        fn layer<'a>(frame: &'a VideoFrame, transform: Transform) -> Layer<'a> {
            Layer {
                frame,
                transform,
                filters: &[],
            }
        }
        let base = layer(&backdrop, Transform::default());

        // (a) entirely off the canvas: dropped, and the picture is the backdrop alone.
        let offscreen = layer(
            &red,
            Transform {
                x: 900.0,
                y: 40.0,
                ..Default::default()
            },
        );
        assert!(!layer_contributes(&offscreen, (w, h)));
        let scene = [base, offscreen];
        assert_eq!(
            through(&scene),
            plain(&scene),
            "an offscreen layer changed the picture"
        );

        // (b) zero opacity, on the canvas: paints nothing, dropped.
        let clear = layer(
            &red,
            Transform {
                x: 8.0,
                y: 8.0,
                opacity: 0.0,
                ..Default::default()
            },
        );
        assert!(!layer_contributes(&clear, (w, h)));
        let scene = [base, clear];
        assert_eq!(
            through(&scene),
            plain(&scene),
            "a transparent layer changed the picture"
        );

        // (c) partly offscreen: kept, and drawn exactly as before.
        let partly = layer(
            &blue,
            Transform {
                x: -10.0,
                y: 20.0,
                ..Default::default()
            },
        );
        assert!(
            layer_contributes(&partly, (w, h)),
            "a partly visible layer was culled"
        );
        let scene = [base, partly];
        assert_eq!(
            through(&scene),
            plain(&scene),
            "a partly offscreen layer changed the picture"
        );

        // (d) rotated: one wholly off the unrotated box, one partly on the canvas. Both kept - the
        // box turns outside the unrotated one, and the rotated rasteriser softens a pixel past it.
        let spun_off = layer(
            &blue,
            Transform {
                x: 170.0,
                y: 130.0,
                rotation: 45.0,
                ..Default::default()
            },
        );
        let spun_on = layer(
            &blue,
            Transform {
                x: 140.0,
                y: 100.0,
                rotation: 33.0,
                ..Default::default()
            },
        );
        assert!(
            layer_contributes(&spun_off, (w, h)),
            "a rotated layer was culled"
        );
        assert!(
            layer_contributes(&spun_on, (w, h)),
            "a rotated layer was culled"
        );
        let scene = [base, spun_off, spun_on];
        assert_eq!(
            through(&scene),
            plain(&scene),
            "a rotated layer changed the picture"
        );

        // (e) a nested scene, composed transparently: its own offscreen and transparent items go,
        // the child picture is byte-identical to the pre-cull one, and the parent is unchanged.
        let child = [
            layer(&backdrop, Transform::default()),
            layer(
                &red,
                Transform {
                    x: 400.0,
                    ..Default::default()
                },
            ),
            layer(
                &blue,
                Transform {
                    opacity: 0.0,
                    ..Default::default()
                },
            ),
        ];
        let mut reference = Compositor::new(w, h);
        reference.background = [0, 0, 0, 0];
        let reference_child = reference.compose(&child);
        let (mut nested, _) = Renderer::new(w, h, false);
        let child_frame = nested.compose_transparent(&child);
        assert_eq!(
            child_frame.data.as_slice(),
            reference_child.data.as_slice(),
            "a nested scene's child picture changed"
        );
        let nested_layer = layer(
            &child_frame,
            Transform {
                x: 50.0,
                y: 30.0,
                ..Default::default()
            },
        );
        let scene = [base, nested_layer];
        assert_eq!(
            through(&scene),
            plain(&scene),
            "a nested scene changed the parent picture"
        );

        // The same contract on the device: the full list and the culled list must produce the same
        // bytes. (A missing GPU is a skip, like every other device test here.)
        let Ok(mut gpu) = GpuCompositor::new(w, h) else {
            eprintln!("no GPU; skipping the device half");
            return;
        };
        let mixed = [base, offscreen, clear, partly, spun_off, spun_on];
        let visible = cull_layers(&mixed, (w, h), &mut opaque).0;
        assert_eq!(
            visible.len(),
            4,
            "base, partly and both rotated layers stay"
        );
        let full = gpu.compose(&mixed);
        let culled = gpu.compose(&visible);
        assert_eq!(
            full.data.as_slice(),
            culled.data.as_slice(),
            "the cull changed the GPU picture"
        );
    }

    /// Measure for the cull: 20 layers at 1440p, half of them entirely offscreen. "before" draws
    /// all 20 through a bare `Compositor` (what the renderer did before the pre-pass); "after" is
    /// `Renderer::compose_timed`, which drops the offscreen half. Median of 50 draws after warmup.
    /// Run with:
    /// `cargo test -p ferrous-render --lib measure_cull_offscreen_layers -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_cull_offscreen_layers() {
        use std::time::Instant;

        fn picture(seed: u32, w: u32, h: u32) -> VideoFrame {
            let mut d = vec![255u8; (w * h * 4) as usize];
            for (i, p) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i as u32 % w, i as u32 / w);
                p[0] = ((x + seed * 37) % 256) as u8;
                p[1] = ((y + seed * 53) % 256) as u8;
                p[2] = ((x + y + seed * 71) % 256) as u8;
            }
            VideoFrame::new(w, h, d)
        }

        let (w, h) = (2560u32, 1440u32);
        let frames: Vec<VideoFrame> = (0..20).map(|i| picture(i, 640, 360)).collect();
        let layers: Vec<Layer<'_>> = frames
            .iter()
            .enumerate()
            .map(|(i, frame)| Layer {
                frame,
                transform: if i % 2 == 0 {
                    Transform {
                        x: 3000.0 + (i as f32) * 60.0,
                        y: 1900.0 + (i as f32) * 40.0,
                        ..Default::default()
                    }
                } else {
                    Transform {
                        x: ((i as f32) * 233.0) % 1800.0,
                        y: ((i as f32) * 157.0) % 1000.0,
                        ..Default::default()
                    }
                },
                filters: &[],
            })
            .collect();
        assert_eq!(
            cull_layers(&layers, (w, h), &mut OpaqueMemo::default())
                .0
                .len(),
            10,
            "half the layers must be culled"
        );

        fn median(mut v: Vec<f32>) -> f32 {
            v.sort_by(f32::total_cmp);
            v[v.len() / 2]
        }

        // Before: the compositor sees all 20.
        let plain = Compositor::new(w, h);
        let mut pool = FramePool::default();
        let mut before = Vec::with_capacity(50);
        for i in 0..60 {
            let t = Instant::now();
            let (f, _) = plain.compose_timed_with(&layers, &mut pool);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            pool.track(&f);
            if i >= 10 {
                before.push(ms);
            }
        }

        // After: the renderer culls the offscreen half. Forced draws keep the memo out of it.
        let (mut r, _) = Renderer::new(w, h, false);
        let mut after = Vec::with_capacity(50);
        for i in 0..60 {
            r.force_next_draw();
            let t = Instant::now();
            let out = r.compose_timed(&layers);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            drop(out);
            if i >= 10 {
                after.push(ms);
            }
        }
        let (b, a) = (median(before), median(after));
        println!(
            "20 layers at 1440p, 10 offscreen: before {b:.2} ms, after {a:.2} ms ({:.2}x)",
            b / a
        );

        // The other payoff: the memo is keyed on the visible layers, so a hidden *live* source
        // changing every tick no longer forces a recomposition. `before` is the same scene through
        // the bare compositor (which never memoises); `after` is the renderer, which hits the memo
        // from the second frame on because the visible layer did not change.
        let visible = Layer {
            frame: &frames[1],
            transform: layers[1].transform,
            filters: &[],
        };
        let off = Transform {
            x: 3000.0,
            y: 1900.0,
            ..Default::default()
        };
        let live: Vec<VideoFrame> = (0..60).map(|i| picture(200 + i, 640, 360)).collect();
        let mut live_before = Vec::with_capacity(50);
        for (i, hidden) in live.iter().enumerate() {
            let scene = [
                visible,
                Layer {
                    frame: hidden,
                    transform: off,
                    filters: &[],
                },
            ];
            let t = Instant::now();
            let (f, _) = plain.compose_timed_with(&scene, &mut pool);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            pool.track(&f);
            if i >= 10 {
                live_before.push(ms);
            }
        }
        let mut live_after = Vec::with_capacity(50);
        for (i, hidden) in live.iter().enumerate() {
            let scene = [
                visible,
                Layer {
                    frame: hidden,
                    transform: off,
                    filters: &[],
                },
            ];
            let t = Instant::now();
            let out = r.compose_timed(&scene);
            let ms = t.elapsed().as_secs_f32() * 1000.0;
            drop(out);
            if i >= 10 {
                live_after.push(ms);
            }
        }
        let (lb, la) = (median(live_before), median(live_after));
        println!(
            "hidden live source (its buffer changes every tick): before {lb:.2} ms, after {la:.3} ms ({:.2}x)",
            lb / la
        );
    }

    fn noise(seed: u64, n: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    /// A picture that arrives as NV12 is converted on the GPU with exactly the CPU function's result, for
    /// every kind of value (random bytes cover the full ranges and the clamping at both ends).
    #[test]
    fn nv12_sources_convert_on_the_gpu_byte_for_byte_like_the_cpu() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (w, h) = (192u32, 108u32);
        let (mut r, err) = Renderer::new(w, h, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        assert!(r.takes_nv12_frames());
        // This test checks the pass times at the end, so turn the (default-off) collection on.
        r.set_timestamp_collection(true);
        let luma = (w * h) as usize;
        let mut cases: Vec<Vec<u8>> = (1..=6).map(|seed| noise(seed, luma * 3 / 2)).collect();
        // Every luma value against every chroma corner, and flat extremes.
        let mut ramp = vec![0u8; luma * 3 / 2];
        for (i, v) in ramp[..luma].iter_mut().enumerate() {
            *v = (i % 256) as u8;
        }
        for (i, v) in ramp[luma..].iter_mut().enumerate() {
            *v = [0, 255, 16, 240, 128, 1, 254, 127][(i / 7) % 8];
        }
        cases.push(ramp);
        cases.push(vec![0; luma * 3 / 2]);
        cases.push(vec![255; luma * 3 / 2]);
        for (n, nv12) in cases.into_iter().enumerate() {
            let mut expected = vec![0u8; luma * 4];
            ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut expected);
            let frame = VideoFrame::from_nv12(w, h, std::sync::Arc::new(nv12));
            assert!(frame.data.is_empty() && frame.is_gpu_only());
            let layers = [Layer {
                frame: &frame,
                transform: Transform::default(),
                filters: &[],
            }];
            let out = r.compose(&layers);
            let bad = out.data.iter().zip(&expected).position(|(a, b)| a != b);
            assert!(
                bad.is_none(),
                "case {n}: first difference at byte {:?}: gpu {:?} cpu {:?}",
                bad,
                bad.map(|i| out.data[i]),
                bad.map(|i| expected[i])
            );
            // The CPU fallback for the same frame is the same picture.
            assert_eq!(frame.to_bgra().data.as_slice(), expected.as_slice());
            // Drawn again unchanged (memoised) it stays the same; a new frame is a new picture.
            assert_eq!(r.compose(&layers).data, out.data);
        }
        // Where the adapter can time passes, both the composite pass and the conversion are reported (once).
        let frame = VideoFrame::from_nv12(w, h, std::sync::Arc::new(noise(99, luma * 3 / 2)));
        let _ = r.compose(&[Layer {
            frame: &frame,
            transform: Transform::default(),
            filters: &[],
        }]);
        let (pass, yuv) = r.take_perf_ms();
        if pass.is_some() {
            assert!(yuv.is_some(), "the conversion pass was timed too");
            assert_eq!(r.take_perf_ms(), (None, None), "handed out once");
        }
        // The CPU compositor can't draw such a frame: the engine must use the BGRA one.
        let (mut cpu, _) = Renderer::new(w, h, false);
        assert!(!cpu.accepts_gpu_frame(&VideoFrame::from_nv12(
            w,
            h,
            std::sync::Arc::new(vec![0; luma * 3 / 2])
        )));
    }

    /// Without the BGRA read-back the frame carries only NV12, and a memoised frame without BGRA is
    /// never handed out when BGRA is wanted again.
    #[test]
    fn gpu_skips_the_bgra_readback_when_asked() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(32, 32, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let a = VideoFrame::solid(32, 32, [255, 0, 0, 255]);
        let l = [Layer {
            frame: &a,
            transform: Transform::default(),
            filters: &[],
        }];
        r.set_nv12(true);
        r.set_bgra(false);
        let f = r.compose(&l);
        assert!(f.data.is_empty(), "no BGRA");
        let nv12 = f.nv12.as_ref().expect("NV12 still produced");
        assert_eq!(nv12.len(), 32 * 32 * 3 / 2);
        // Same layers, BGRA wanted again: must not come back empty from the memo.
        r.set_bgra(true);
        let g = r.compose(&l);
        assert_eq!(&g.data[..4], &[255, 0, 0, 255]);
        // JPEG's YCbCr: the test colour (BGRA 255,0,0 = pure blue) is Y 29, Cb 255, Cr 107 in JFIF,
        // not video's 32/240/118.
        r.set_nv12_jfif(true);
        r.set_bgra(false);
        let j = r.compose(&l);
        let nv = j.nv12.as_ref().expect("JFIF planes");
        assert!(j.nv12_jfif);
        let (y, cb, cr) = (nv[0], nv[32 * 32], nv[32 * 32 + 1]);
        assert!(
            (i32::from(y) - 29).abs() <= 2
                && (i32::from(cb) - 255).abs() <= 2
                && (i32::from(cr) - 107).abs() <= 2,
            "{y} {cb} {cr}"
        );
        r.set_nv12_jfif(false);
        let v = r.compose(&l);
        assert!(
            !v.nv12_jfif,
            "a video consumer never gets JPEG's YCbCr from the memo"
        );
        r.set_bgra(true);
        // A GPU-made preview: half size, RGBA order, the frame's colour (BGRA 255,0,0 = blue).
        r.set_bgra(false);
        r.set_preview_width(Some(16));
        let _ = r.compose(&[Layer {
            frame: &VideoFrame::solid(32, 32, [255, 0, 0, 255]),
            transform: Transform::default(),
            filters: &[],
        }]);
        let (pw, ph, rgba) = r.take_preview().expect("a preview copy");
        assert_eq!((pw, ph, rgba.len()), (16, 16, 16 * 16 * 4));
        assert_eq!(&rgba[..4], &[0, 0, 255, 255]);
        r.set_preview_width(None);
        r.set_bgra(true);
        // Pipelined, alternating (a preview every other frame): every BGRA frame is real.
        r.set_pipelined(true);
        for i in 0..6 {
            r.set_bgra(i % 2 == 0);
            let f = r.compose(&l);
            if !f.data.is_empty() {
                assert_eq!(&f.data[..4], &[255, 0, 0, 255]);
            }
        }
    }

    use super::*;

    fn px(f: &VideoFrame, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * f.width + x) * 4) as usize;
        f.data[i..i + 4].try_into().unwrap()
    }

    /// A layer shrunk 4:1 averages its source: 1-pixel lines every 4th pixel come out ~25% grey on
    /// both compositors, and they agree with each other.
    #[test]
    fn shrunk_layers_average_on_cpu_and_gpu() {
        let mut src = vec![0u8; 256 * 256 * 4];
        for (i, px) in src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = if (i % 256) % 4 == 0 { 255 } else { 0 };
            px.copy_from_slice(&[v, v, v, 255]);
        }
        let f = ferrous_core::VideoFrame::new(256, 256, src);
        let tf = ferrous_core::Transform {
            scale_x: 0.25,
            scale_y: 0.25,
            ..Default::default()
        };
        let layers = [Layer {
            frame: &f,
            transform: tf,
            filters: &[],
        }];
        let cpu = Compositor::new(64, 64).compose(&layers);
        let inner = |v: &ferrous_core::VideoFrame| -> Vec<f32> {
            v.data
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(i, _)| (4..60).contains(&(i % 64)) && (4..60).contains(&(i / 64)))
                .map(|(_, p)| p[0] as f32)
                .collect()
        };
        let c = inner(&cpu);
        let mean = c.iter().sum::<f32>() / c.len() as f32;
        assert!((mean - 64.0).abs() < 8.0, "cpu mean {mean}");
        assert!(
            c.iter().all(|v| (v - 64.0).abs() < 24.0),
            "cpu skipped lines"
        );
        if let Ok(mut g) = gpu::GpuCompositor::new(64, 64) {
            let gp = inner(&g.compose_into(&layers, Vec::new(), false));
            let worst = c
                .iter()
                .zip(&gp)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(worst < 24.0, "cpu and gpu differ by {worst}");
        }
    }

    /// On the CPU path the same filter plan is baked in first, and the memo sees filter changes.
    #[test]
    fn cpu_renderer_runs_filter_plans_and_memo_notices_changes() {
        use crate::filters::GpuFilter;
        let (mut r, _) = Renderer::new(8, 1, false);
        let mut px = vec![0u8; 8 * 4];
        px[0] = 200; // pixel 0 is blue
        px[3] = 255;
        let f = ferrous_core::VideoFrame::new(8, 1, px);
        let at = |dx: f32| [GpuFilter::Scroll { dx, dy: 0.0 }];
        let one = at(1.0);
        let a = r.compose(&[Layer {
            frame: &f,
            transform: Default::default(),
            filters: &one,
        }]);
        assert_eq!((a.data[0], a.data[4]), (0, 200), "scrolled one pixel right");
        // Same frame buffer, different offset: must not come back from the memo.
        let three = at(3.0);
        let b = r.compose(&[Layer {
            frame: &f,
            transform: Default::default(),
            filters: &three,
        }]);
        assert_eq!(b.data[12], 200, "scrolled three pixels right");
        // Same plan again is the memoised result.
        let again = r.compose(&[Layer {
            frame: &f,
            transform: Default::default(),
            filters: &three,
        }]);
        assert!(std::sync::Arc::ptr_eq(&b.data, &again.data));
    }

    #[test]
    fn draws_scaled_layer_with_position() {
        let red = VideoFrame::solid(10, 10, [0, 0, 255, 255]);
        let c = Compositor::new(100, 50);
        let out = c.compose(&[Layer {
            frame: &red,
            transform: Transform {
                x: 20.0,
                y: 10.0,
                scale_x: 2.0,
                scale_y: 2.0,
                ..Default::default()
            },
            filters: &[],
        }]);
        assert_eq!(px(&out, 25, 15), [0, 0, 255, 255]);
        assert_eq!(px(&out, 39, 29), [0, 0, 255, 255]);
        assert_eq!(px(&out, 41, 15), [0, 0, 0, 255]);
        assert_eq!(px(&out, 10, 15), [0, 0, 0, 255]);
    }

    #[test]
    fn a_flipped_layer_is_the_mirrored_picture() {
        // Every pixel its own colour, so any slip shows.
        let mut f = VideoFrame::solid(12, 8, [0, 0, 0, 255]);
        let data = std::sync::Arc::make_mut(&mut f.data);
        for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[0] = (i % 12 * 20) as u8;
            p[1] = (i / 12 * 30) as u8;
        }
        let draw = |frame: &VideoFrame, flip_x, flip_y, scale: f32, rotation| {
            Compositor::new(40, 30).compose(&[Layer {
                frame,
                transform: Transform {
                    x: 3.0,
                    y: 2.0,
                    scale_x: scale,
                    scale_y: scale,
                    crop: [2, 1, 2, 3],
                    rotation,
                    flip_x,
                    flip_y,
                    ..Default::default()
                },
                filters: &[],
            }])
        };
        for scale in [1.0, 2.0, 0.5] {
            // The box: 8 x 4 source pixels.
            let (w, h) = ((8.0 * scale) as u32, (4.0 * scale) as u32);
            let plain = draw(&f, false, false, scale, 0.0);
            let both = draw(&f, true, true, scale, 0.0);
            let across = draw(&f, true, false, scale, 0.0);
            for y in 0..h {
                for x in 0..w {
                    let want =
                        |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
                    let here = px(&plain, 3 + x, 2 + y);
                    assert!(
                        want(here, px(&across, 3 + w - 1 - x, 2 + y)),
                        "{scale} {x},{y}"
                    );
                    assert!(want(here, px(&both, 3 + w - 1 - x, 2 + h - 1 - y)));
                }
            }
        }
        // Flipped both ways is half a turn.
        let turned = draw(&f, false, false, 2.0, 180.0);
        let both = draw(&f, true, true, 2.0, 0.0);
        for (x, y) in [(8, 5), (15, 7), (19, 8)] {
            let (a, b) = (px(&turned, x, y), px(&both, x, y));
            assert!(
                a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2),
                "{a:?} {b:?}"
            );
        }
    }

    #[test]
    fn blends_opacity_and_crops() {
        let white = VideoFrame::solid(4, 4, [255, 255, 255, 255]);
        let c = Compositor::new(4, 4);
        let out = c.compose(&[Layer {
            frame: &white,
            transform: Transform {
                opacity: 0.5,
                crop: [0, 0, 2, 0],
                ..Default::default()
            },
            filters: &[],
        }]);
        let p = px(&out, 0, 0);
        assert!((120..=135).contains(&p[0]), "{p:?}");
        assert_eq!(px(&out, 3, 0), [0, 0, 0, 255]);
    }

    #[test]
    fn offscreen_layer_is_safe() {
        let f = VideoFrame::solid(8, 8, [1, 2, 3, 255]);
        let c = Compositor::new(16, 16);
        for (x, y) in [(-100.0, 0.0), (100.0, 0.0), (-4.0, -4.0), (12.0, 12.0)] {
            c.compose(&[Layer {
                frame: &f,
                transform: Transform {
                    x,
                    y,
                    ..Default::default()
                },
                filters: &[],
            }]);
        }
    }

    /// The GPU path must match the CPU reference within rounding.
    #[test]
    fn gpu_matches_cpu() {
        let Ok(mut gpu) = GpuCompositor::new(320, 180) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        // This test checks the pass time at the end, so turn the (default-off) collection on.
        gpu.set_timestamp_collection(true);
        let mut data = vec![0u8; 64 * 48 * 4];
        for (i, px) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 64, i / 64);
            px.copy_from_slice(&[(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8, 255]);
        }
        let grad = VideoFrame::new(64, 48, data);
        let red = VideoFrame::solid(10, 10, [0, 0, 255, 255]);
        let half = VideoFrame::solid(40, 40, [255, 255, 255, 128]);
        let layers = [
            Layer {
                frame: &grad,
                transform: Transform {
                    x: 10.0,
                    y: 5.0,
                    scale_x: 3.0,
                    scale_y: 2.5,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &red,
                transform: Transform {
                    x: 200.0,
                    y: 100.0,
                    ..Default::default()
                },
                filters: &[],
            },
            Layer {
                frame: &half,
                transform: Transform {
                    x: 150.0,
                    y: 60.0,
                    opacity: 0.8,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        let a = Compositor::new(320, 180).compose(&layers);
        let b = gpu.compose(&layers);
        let diffs: Vec<i32> = a
            .data
            .iter()
            .zip(b.data.iter())
            .map(|(x, y)| (*x as i32 - *y as i32).abs())
            .collect();
        let mean = diffs.iter().sum::<i32>() as f32 / diffs.len() as f32;
        let max = *diffs.iter().max().unwrap();
        assert!(mean < 0.5, "mean diff {mean}");
        assert!(max <= 8, "max diff {max}");
        // Static frames are uploaded once and reused.
        let _ = gpu.compose(&layers);
        assert_eq!(gpu.cached_textures(), 3);
        match gpu.last_gpu_ms() {
            Some(ms) => {
                println!("GPU pass time {ms:.3} ms");
                assert!(ms > 0.0 && ms < 1000.0);
            }
            None => println!("adapter has no timestamp queries"),
        }
    }

    #[test]
    fn rotated_layer_lands_rotated_with_soft_edges() {
        // A 40x10 white bar rotated 90° about its centre (50,50) becomes a
        // 10x40 bar.
        let bar = VideoFrame::solid(40, 10, [255, 255, 255, 255]);
        let c = Compositor::new(100, 100);
        let out = c.compose(&[Layer {
            frame: &bar,
            transform: Transform {
                x: 30.0,
                y: 45.0,
                rotation: 90.0,
                ..Default::default()
            },
            filters: &[],
        }]);
        assert_eq!(
            px(&out, 50, 32),
            [255, 255, 255, 255],
            "inside, vertical extent"
        );
        assert_eq!(
            px(&out, 35, 50),
            [0, 0, 0, 255],
            "outside, old horizontal extent"
        );
        // 45°: an edge pixel is partly covered.
        let out = c.compose(&[Layer {
            frame: &bar,
            transform: Transform {
                x: 30.0,
                y: 45.0,
                rotation: 45.0,
                ..Default::default()
            },
            filters: &[],
        }]);
        let partial = (0..100)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let v = px(&out, x, y)[0];
                v > 20 && v < 235
            })
            .count();
        assert!(partial > 20, "antialiased edge pixels: {partial}");
        assert_eq!(px(&out, 50, 50), [255, 255, 255, 255]);
    }

    #[test]
    fn rotated_gpu_matches_cpu_inside_edges() {
        let Ok(mut gpu) = GpuCompositor::new(160, 120) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let mut data = vec![0u8; 32 * 24 * 4];
        for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 32, i / 32);
            p.copy_from_slice(&[(x * 8) as u8, (y * 10) as u8, 128, 255]);
        }
        let grad = VideoFrame::new(32, 24, data);
        let layers = [Layer {
            frame: &grad,
            transform: Transform {
                x: 40.0,
                y: 30.0,
                scale_x: 2.0,
                scale_y: 2.0,
                rotation: 30.0,
                ..Default::default()
            },
            filters: &[],
        }];
        let a = Compositor::new(160, 120).compose(&layers);
        let b = gpu.compose(&layers);
        // Compare pixels well inside the box (edges differ only by AA rounding).
        let t = layers[0].transform;
        let mut n = 0;
        let mut worst = 0;
        for y in 0..120u32 {
            for x in 0..160u32 {
                let (lx, ly) = t.to_local(32, 24, x as f32 + 0.5, y as f32 + 0.5);
                if lx > 2.0 && ly > 2.0 && lx < 62.0 && ly < 46.0 {
                    n += 1;
                    for ch in 0..3 {
                        worst =
                            worst.max((px(&a, x, y)[ch] as i32 - px(&b, x, y)[ch] as i32).abs());
                    }
                }
            }
        }
        assert!(n > 2000);
        assert!(worst <= 8, "max interior diff {worst}");
    }

    /// P0-6 parity: composing at the output size must match composing at base and downscaling.
    /// Smooth content keeps resampling differences small; a flat-colour/edge scene would put the
    /// whole error on a handful of edge pixels, which is why this uses gradients and a soft overlay.
    #[test]
    fn output_size_compose_matches_base_then_downscale() {
        use ferrous_core::ScaleFilter;
        let (bw, bh) = (3840u32, 2160u32);
        let (ow, oh) = (1920u32, 1080u32);
        let bg = {
            let mut d = vec![0u8; (bw * bh * 4) as usize];
            for y in 0..bh {
                for x in 0..bw {
                    let i = ((y * bw + x) * 4) as usize;
                    d[i] = ((x + y) * 255 / (bw + bh - 2)) as u8;
                    d[i + 1] = (y * 255 / (bh - 1)) as u8;
                    d[i + 2] = (x * 255 / (bw - 1)) as u8;
                    d[i + 3] = 255;
                }
            }
            VideoFrame::new(bw, bh, d)
        };
        let overlay = {
            let (w, h) = (1280u32, 720u32);
            let mut d = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let dx = (x as f32 / (w - 1) as f32 - 0.5) * 2.0;
                    let dy = (y as f32 / (h - 1) as f32 - 0.5) * 2.0;
                    let a = (1.0 - (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    let i = ((y * w + x) * 4) as usize;
                    d[i] = 40;
                    d[i + 1] = 90;
                    d[i + 2] = 220;
                    d[i + 3] = (a * 220.0) as u8;
                }
            }
            VideoFrame::new(w, h, d)
        };
        let base_t = |filter| Transform {
            x: 640.0,
            y: 360.0,
            scale_filter: filter,
            ..Default::default()
        };
        let compare = |filter: ScaleFilter| {
            let old_layers = [
                Layer {
                    frame: &bg,
                    transform: Transform::default(),
                    filters: &[],
                },
                Layer {
                    frame: &overlay,
                    transform: base_t(filter),
                    filters: &[],
                },
            ];
            let base = Compositor::new(bw, bh).compose(&old_layers);
            let old = Compositor::new(ow, oh).compose(&[Layer {
                frame: &base,
                transform: Transform {
                    scale_x: ow as f32 / bw as f32,
                    scale_y: oh as f32 / bh as f32,
                    scale_filter: filter,
                    ..Default::default()
                },
                filters: &[],
            }]);
            let scaled = |t: Transform| t.scaled((bw, bh), (ow, oh));
            let new = Compositor::new(ow, oh).compose(&[
                Layer {
                    frame: &bg,
                    transform: scaled(Transform::default()),
                    filters: &[],
                },
                Layer {
                    frame: &overlay,
                    transform: scaled(base_t(filter)),
                    filters: &[],
                },
            ]);
            assert_eq!((old.width, old.height), (new.width, new.height));
            let mut diffs: Vec<u8> = Vec::with_capacity((ow * oh * 3) as usize);
            let (mut sa, mut sb) = (0f64, 0f64);
            for (a, b) in old
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new.data.as_chunks::<4>().0.iter())
            {
                for c in 0..3 {
                    let d = (i32::from(a[c]) - i32::from(b[c])).unsigned_abs() as u8;
                    diffs.push(d);
                    // Luma for the global SSIM below.
                }
                let la = 0.0722 * a[0] as f64 + 0.7152 * a[1] as f64 + 0.2126 * a[2] as f64;
                let lb = 0.0722 * b[0] as f64 + 0.7152 * b[1] as f64 + 0.2126 * b[2] as f64;
                sa += la;
                sb += lb;
            }
            let n = (ow * oh) as f64;
            let (ma, mb) = (sa / n, sb / n);
            let (mut va, mut vb, mut cov) = (0f64, 0f64, 0f64);
            for (a, b) in old
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .zip(new.data.as_chunks::<4>().0.iter())
            {
                let la = 0.0722 * a[0] as f64 + 0.7152 * a[1] as f64 + 0.2126 * a[2] as f64;
                let lb = 0.0722 * b[0] as f64 + 0.7152 * b[1] as f64 + 0.2126 * b[2] as f64;
                va += (la - ma) * (la - ma);
                vb += (lb - mb) * (lb - mb);
                cov += (la - ma) * (lb - mb);
            }
            let (va, vb, cov) = (va / n, vb / n, cov / n);
            let c1 = (0.01 * 255.0f64).powi(2);
            let c2 = (0.03 * 255.0f64).powi(2);
            let ssim = ((2.0 * ma * mb + c1) * (2.0 * cov + c2))
                / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            diffs.sort_unstable();
            let mean = diffs.iter().map(|d| *d as f64).sum::<f64>() / diffs.len() as f64;
            let p99 = diffs[(diffs.len() as f64 * 0.99) as usize];
            let max = *diffs.last().unwrap();
            (mean, p99, max, ssim)
        };
        for filter in [ScaleFilter::Auto, ScaleFilter::Area] {
            let (mean, _, max, ssim) = compare(filter);
            eprintln!("P0-6 parity {filter:?}: mean {mean:.3}/255 max {max}/255 SSIM {ssim:.5}");
            assert!(mean <= 0.5, "{filter:?}: mean {mean:.3}/255");
            assert!(max <= 2, "{filter:?}: max {max}/255");
            assert!(ssim >= 0.995, "{filter:?}: SSIM {ssim:.5}");
        }
        for filter in [ScaleFilter::Point, ScaleFilter::Bilinear] {
            let (mean, p99, max, _) = compare(filter);
            eprintln!("P0-6 parity {filter:?}: mean {mean:.3}/255 p99 {p99}/255 max {max}/255");
            assert!(
                p99 <= 4,
                "{filter:?}: p99 {p99}/255, max {max}, mean {mean:.3}"
            );
        }
    }

    #[test]
    fn preview_swizzles() {
        let f = VideoFrame::solid(200, 100, [10, 20, 30, 255]);
        let (w, h, rgba) = preview_rgba(&f, 100);
        assert_eq!((w, h), (100, 50));
        assert_eq!(&rgba[..4], &[30, 20, 10, 255]);
    }

    #[test]
    fn recycled_buffers_never_show_the_previous_frame() {
        let (w, h) = (64u32, 32u32);
        let red = VideoFrame::solid(32, 32, [0, 0, 255, 255]);
        let blue = VideoFrame::solid(32, 32, [255, 0, 0, 255]);
        let left = Transform::default();
        let right = Transform {
            x: 32.0,
            ..Default::default()
        };
        let (mut r, _) = Renderer::new(w, h, false);
        for transparent in [false, true] {
            for round in 0..4 {
                // Alternate sides so a stale buffer would show the old half.
                let (f, t) = if round % 2 == 0 {
                    (&red, left)
                } else {
                    (&blue, right)
                };
                let layers = [Layer {
                    frame: f,
                    transform: t,
                    filters: &[],
                }];
                let out = if transparent {
                    r.compose_transparent(&layers)
                } else {
                    r.compose(&layers)
                };
                let other_x = if round % 2 == 0 { 48 } else { 16 };
                let px = &out.data[((16 * w + other_x) * 4) as usize..][..4];
                let expect: [u8; 4] = if transparent {
                    [0, 0, 0, 0]
                } else {
                    [0, 0, 0, 255]
                };
                assert_eq!(
                    px, expect,
                    "transparent={transparent} round {round}: the uncovered half must be background"
                );
                drop(out); // let the pool have it back
            }
        }
    }

    /// The cursor overlay: a sprite drawn over a static layer changes the picture at the cursor and
    /// nowhere else, and its position moves between compositions. This is the CPU half of the
    /// "static desktop, moving cursor" fix (the capture-side pointer-only test lives in
    /// `ferrous-capture`).
    #[test]
    fn a_moving_cursor_sprite_repaints_only_the_cursor() {
        let base = VideoFrame::solid(64, 64, [20, 20, 20, 255]);
        let cursor = VideoFrame::solid(4, 4, [0, 0, 255, 255]);
        let layers = [Layer {
            frame: &base,
            transform: Transform::default(),
            filters: &[],
        }];
        let at = |x: f32| {
            vec![Sprite {
                after: 0,
                frame: cursor.clone(),
                transform: Transform {
                    x,
                    y: 10.0,
                    ..Transform::default()
                },
                invert: false,
            }]
        };
        let c = Compositor::new(64, 64);
        let a = c
            .compose_timed_with_sprites(&layers, &at(10.0), &mut FramePool::default())
            .0;
        let b = c
            .compose_timed_with_sprites(&layers, &at(40.0), &mut FramePool::default())
            .0;
        let px = |f: &VideoFrame, x: usize, y: usize| -> [u8; 4] {
            f.data[(y * 64 + x) * 4..][..4].try_into().unwrap()
        };
        // The pointer is visible at its new place in each picture…
        assert_eq!(px(&a, 11, 11), [0, 0, 255, 255]);
        assert_eq!(px(&b, 41, 11), [0, 0, 255, 255]);
        // …and the other picture has the desktop there, so a compose really changed.
        assert_eq!(px(&a, 41, 11), [20, 20, 20, 255]);
        assert_eq!(px(&b, 11, 11), [20, 20, 20, 255]);
    }

    /// A monochrome cursor's white pixels invert the desktop under them (the hardware cursor's
    /// blend), which the ordinary alpha "over" would get wrong.
    #[test]
    fn a_monochrome_cursor_inverts_the_desktop_under_it() {
        let base = VideoFrame::solid(16, 16, [60, 120, 200, 255]); // B, G, R
        let cursor = VideoFrame::solid(4, 4, [255, 255, 255, 255]);
        let layers = [Layer {
            frame: &base,
            transform: Transform::default(),
            filters: &[],
        }];
        let sprites = [Sprite {
            after: 0,
            frame: cursor,
            transform: Transform {
                x: 5.0,
                y: 5.0,
                ..Transform::default()
            },
            invert: true,
        }];
        let out = Compositor::new(16, 16)
            .compose_timed_with_sprites(&layers, &sprites, &mut FramePool::default())
            .0;
        let at = |x: usize, y: usize| -> [u8; 4] {
            out.data[(y * 16 + x) * 4..][..4].try_into().unwrap()
        };
        // 255 - 60, 255 - 120, 255 - 200 (with the invert blend's rounding).
        let p = at(6, 6);
        assert!((p[0] as i32 - 195).abs() <= 1, "{p:?}");
        assert!((p[1] as i32 - 135).abs() <= 1, "{p:?}");
        assert!((p[2] as i32 - 55).abs() <= 1, "{p:?}");
        // Outside the cursor the desktop is untouched.
        assert_eq!(at(0, 0), [60, 120, 200, 255]);
    }

    /// The occlusion predicate accepts only what is provable from the code, and each refusal below
    /// is a shape that would show a missing layer if it were dropped.
    #[test]
    fn occlusion_keeps_exactly_what_a_provable_cover_hides() {
        use crate::filters::GpuFilter;
        let canvas = (160u32, 120u32);
        let cover = VideoFrame::solid(160, 120, [10, 20, 30, 255]);
        let small = VideoFrame::solid(40, 30, [0, 0, 255, 255]);
        fn full<'a>(frame: &'a VideoFrame) -> Layer<'a> {
            Layer {
                frame,
                transform: Transform::default(),
                filters: &[],
            }
        }
        fn at<'a>(frame: &'a VideoFrame, x: f32, y: f32) -> Layer<'a> {
            Layer {
                frame,
                transform: Transform {
                    x,
                    y,
                    ..Default::default()
                },
                filters: &[],
            }
        }
        let mut opaque = OpaqueMemo::default();
        let keep =
            |layers: &[Layer<'_>], opaque: &mut OpaqueMemo| cull_layers(layers, canvas, opaque).1;

        // A full-canvas opaque `Normal` cover: the layer under it is invisible, so it goes.
        let below = at(&small, 10.0, 10.0);
        assert!(occludes(&full(&cover), &below, canvas, &mut opaque));
        assert_eq!(keep(&[below, full(&cover)], &mut opaque), vec![false, true]);

        // A cover that only reaches over part of the layer: kept.
        let partial_cover = VideoFrame::solid(100, 80, [10, 20, 30, 255]);
        let stuck_out = at(&small, 90.0, 10.0);
        assert!(!occludes(
            &full(&partial_cover),
            &stuck_out,
            canvas,
            &mut opaque
        ));
        assert_eq!(
            keep(&[stuck_out, full(&partial_cover)], &mut opaque),
            vec![true, true]
        );
        // ... and the same layer under a cover sized to its own box is hidden, no full canvas needed.
        let tight_cover = VideoFrame::solid(130, 50, [1, 2, 3, 255]);
        assert!(occludes(
            &at(&tight_cover, 0.0, 0.0),
            &stuck_out,
            canvas,
            &mut opaque
        ));
        // One pixel short of its right edge is not.
        let narrow_cover = VideoFrame::solid(129, 50, [1, 2, 3, 255]);
        assert!(!occludes(
            &at(&narrow_cover, 0.0, 0.0),
            &stuck_out,
            canvas,
            &mut opaque
        ));

        // One non-opaque pixel anywhere in the cover: not provable, kept.
        let mut translucent = vec![0u8; 160 * 120 * 4];
        for p in translucent.as_chunks_mut::<4>().0.iter_mut() {
            p.copy_from_slice(&[10, 20, 30, 255]);
        }
        translucent[(119 * 160 + 159) * 4 + 3] = 254;
        let alpha_cover = VideoFrame::new(160, 120, translucent);
        assert!(!occludes(&full(&alpha_cover), &below, canvas, &mut opaque));
        assert_eq!(
            keep(&[below, full(&alpha_cover)], &mut opaque),
            vec![true, true]
        );

        // A filtered cover can emit its own alpha (a chroma key, a matte): kept.
        let scroll = GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        let filtered_cover = Layer {
            frame: &cover,
            transform: Transform::default(),
            filters: std::slice::from_ref(&scroll),
        };
        assert!(!occludes(&filtered_cover, &below, canvas, &mut opaque));

        // Blend modes other than `Normal` mix with what is under them: kept.
        for blend in [
            ferrous_core::BlendMode::Multiply,
            ferrous_core::BlendMode::Darken,
            ferrous_core::BlendMode::Screen,
            ferrous_core::BlendMode::Additive,
            ferrous_core::BlendMode::Subtract,
            ferrous_core::BlendMode::Lighten,
        ] {
            let blend_cover = Layer {
                frame: &cover,
                transform: Transform {
                    blend,
                    ..Default::default()
                },
                filters: &[],
            };
            assert!(
                !occludes(&blend_cover, &below, canvas, &mut opaque),
                "{blend:?}"
            );
        }
        // ... and a cover that is not fully opaque.
        let faint = Layer {
            frame: &cover,
            transform: Transform {
                opacity: 0.999,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(!occludes(&faint, &below, canvas, &mut opaque));

        // A rotated cover (whose quad turns outside its box) or a rotated covered layer (whose quad
        // is not its box either): kept.
        let spun_cover = Layer {
            frame: &cover,
            transform: Transform {
                rotation: 1.0,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(!occludes(&spun_cover, &below, canvas, &mut opaque));
        let spun_below = Layer {
            frame: &small,
            transform: Transform {
                x: 10.0,
                y: 10.0,
                rotation: 90.0,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(!occludes(&full(&cover), &spun_below, canvas, &mut opaque));

        // Sub-pixel edges: the cover must reach past the covered layer's edge rounded *outward*.
        // Flush at the same fractional x, the cover only half-covers the boundary pixel.
        let flush = at(&small, 10.5, 10.0);
        let same_edge = Layer {
            frame: &cover,
            transform: Transform {
                x: 10.5,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(
            !occludes(&same_edge, &flush, canvas, &mut opaque),
            "flush is not a cover"
        );
        // One canvas pixel further out (the covered layer's floor), it is.
        let one_pixel_out = Layer {
            frame: &cover,
            transform: Transform {
                x: 10.0,
                ..Default::default()
            },
            filters: &[],
        };
        assert!(occludes(&one_pixel_out, &flush, canvas, &mut opaque));

        // A covered layer with a filter plan *is* culled: every pass writes a target of the layer's
        // own size, so the plan changes the pixels in the box, never the box.
        let filtered_below = Layer {
            frame: &small,
            transform: Transform {
                x: 10.0,
                y: 10.0,
                ..Default::default()
            },
            filters: std::slice::from_ref(&scroll),
        };
        assert!(occludes(
            &full(&cover),
            &filtered_below,
            canvas,
            &mut opaque
        ));
        assert_eq!(
            keep(&[filtered_below, full(&cover)], &mut opaque),
            vec![false, true]
        );

        // An NV12-only picture has no alpha channel at all, so it is opaque by construction.
        let nv12 = VideoFrame::from_nv12(
            160,
            120,
            std::sync::Arc::new(vec![128u8; 160 * 120 * 3 / 2]),
        );
        assert!(occludes(&full(&nv12), &below, canvas, &mut opaque));
        // A shared GPU texture has no CPU pixels to prove, so it is never an occluder.
        let shared = VideoFrame::from_gpu(
            160,
            120,
            ferrous_core::frame::SharedFrame {
                id: 1,
                seq: 1,
                handle: 0,
                luid: 0,
                guard: std::sync::Arc::new(()),
                fence: None,
            },
        );
        assert!(!occludes(&full(&shared), &below, canvas, &mut opaque));

        // Three layers: the cover two above hides the bottom one, and the middle one stays.
        let middle = at(&small, 12.0, 12.0);
        let bottom = at(&small, 14.0, 14.0);
        assert_eq!(
            keep(&[bottom, middle, full(&cover)], &mut opaque),
            vec![false, false, true],
            "both small layers are under the cover"
        );
    }

    /// The parity contract for the occlusion cull: every shape is composed twice, once with the
    /// layers the cull keeps and once with the full list (what builds before this did), byte for
    /// byte - on the CPU through the renderer and on the device.
    #[test]
    fn the_occlusion_cull_is_invisible_for_every_case() {
        use crate::filters::GpuFilter;
        let (w, h) = (160u32, 120u32);
        let backdrop = VideoFrame::solid(w, h, [30, 60, 90, 255]);
        let cover = VideoFrame::solid(w, h, [10, 20, 30, 255]);
        let small = VideoFrame::solid(40, 30, [0, 0, 255, 255]);
        let mut translucent = vec![0u8; (w * h * 4) as usize];
        for p in translucent.as_chunks_mut::<4>().0.iter_mut() {
            p.copy_from_slice(&[10, 20, 30, 255]);
        }
        translucent[3] = 0; // one transparent pixel in the corner
        let alpha_cover = VideoFrame::new(w, h, translucent);
        let partial_cover = VideoFrame::solid(100, 80, [10, 20, 30, 255]);
        let scroll = GpuFilter::Scroll { dx: 1.0, dy: 0.0 };

        fn layer<'a>(frame: &'a VideoFrame, transform: Transform) -> Layer<'a> {
            Layer {
                frame,
                transform,
                filters: &[],
            }
        }
        let base = layer(&backdrop, Transform::default());
        fn at<'a>(frame: &'a VideoFrame, x: f32, y: f32) -> Layer<'a> {
            layer(
                frame,
                Transform {
                    x,
                    y,
                    ..Default::default()
                },
            )
        }
        // The five shapes the cull must meet. `culled` counts what must go.
        let cases: Vec<(&str, Vec<Layer<'_>>, usize)> = vec![
            // (a) fully covered: the layer *and* the backdrop under it go, and the picture is the
            // cover's.
            (
                "fully covered",
                vec![
                    base,
                    at(&small, 10.0, 10.0),
                    layer(&cover, Transform::default()),
                ],
                2,
            ),
            // (b) partly covered: the layer sticks out of the cover, so it must stay.
            (
                "partly covered",
                vec![
                    base,
                    at(&small, 90.0, 10.0),
                    layer(&partial_cover, Transform::default()),
                ],
                0,
            ),
            // (c) a cover with a transparent pixel: nothing is provably hidden.
            (
                "alpha cover",
                vec![
                    base,
                    at(&small, 10.0, 10.0),
                    layer(&alpha_cover, Transform::default()),
                ],
                0,
            ),
            // (d) a filtered cover: it can change the alpha it emits.
            (
                "filtered cover",
                vec![
                    base,
                    at(&small, 10.0, 10.0),
                    Layer {
                        frame: &cover,
                        transform: Transform::default(),
                        filters: std::slice::from_ref(&scroll),
                    },
                ],
                0,
            ),
            // (e) fully covered flush at a fractional edge: the cover reaches the outward-rounded
            // box, so the boundary pixel really is replaced.
            (
                "covered, fractional edge",
                vec![
                    base,
                    at(&small, 10.5, 10.0),
                    layer(
                        &cover,
                        Transform {
                            x: 10.0,
                            ..Default::default()
                        },
                    ),
                ],
                1,
            ),
        ];

        let mut opaque = OpaqueMemo::default();
        let plain = |layers: &[Layer<'_>]| Compositor::new(w, h).compose(layers).data.to_vec();
        for (name, layers, expected_culls) in &cases {
            let keep = cull_layers(layers, (w, h), &mut opaque).1;
            assert_eq!(
                keep.iter().filter(|&&k| !k).count(),
                *expected_culls,
                "{name}: cull decision"
            );
            let drawn: Vec<Layer<'_>> = layers
                .iter()
                .zip(&keep)
                .filter(|(_, &drawn)| drawn)
                .map(|(l, _)| Layer {
                    frame: l.frame,
                    transform: l.transform,
                    filters: l.filters,
                })
                .collect();
            let (mut r, _) = Renderer::new(w, h, false);
            assert_eq!(
                r.compose(&drawn).data.as_slice(),
                plain(layers).as_slice(),
                "{name}: the cull changed the CPU picture"
            );
        }

        // (f) a covered layer with a sprite: a `Sprite::after` indexes the layer list, so a
        // sprite-bearing composition is never culled - and its picture is unchanged.
        let sprite_frame = VideoFrame::solid(8, 8, [255, 255, 255, 255]);
        let sprites = [Sprite {
            after: 1,
            frame: sprite_frame,
            transform: Transform {
                x: 40.0,
                y: 40.0,
                ..Default::default()
            },
            invert: false,
        }];
        let sprite_scene = [
            base,
            at(&small, 10.0, 10.0),
            layer(&cover, Transform::default()),
        ];
        let (mut r, _) = Renderer::new(w, h, false);
        let with_cull = r.compose_timed_sprites(&sprite_scene, &sprites).frame;
        let reference = Compositor::new(w, h)
            .compose_timed_with_sprites(&sprite_scene, &sprites, &mut FramePool::default())
            .0;
        assert_eq!(
            with_cull.data.as_slice(),
            reference.data.as_slice(),
            "a sprite composition changed"
        );

        // The device: the full list and the culled list must produce the same bytes (a missing GPU
        // is a skip, like every other device test here).
        let Ok(mut gpu) = GpuCompositor::new(w, h) else {
            eprintln!("no GPU; skipping the device half");
            return;
        };
        for (name, layers, expected_culls) in &cases {
            if *expected_culls == 0 {
                continue;
            }
            let keep = cull_layers(layers, (w, h), &mut opaque).1;
            let drawn: Vec<Layer<'_>> = layers
                .iter()
                .zip(&keep)
                .filter(|(_, &drawn)| drawn)
                .map(|(l, _)| Layer {
                    frame: l.frame,
                    transform: l.transform,
                    filters: l.filters,
                })
                .collect();
            assert_eq!(
                gpu.compose(layers).data.as_slice(),
                gpu.compose(&drawn).data.as_slice(),
                "{name}: the cull changed the GPU picture"
            );
        }
    }

    /// A covered live source no longer defeats the memo: its picture cannot reach the canvas, so
    /// the composition key is the cover alone and a still scene is not redrawn for it.
    #[test]
    fn a_covered_live_source_no_longer_defeats_the_memo() {
        let (w, h) = (64u32, 48u32);
        let cover = VideoFrame::solid(w, h, [10, 20, 30, 255]);
        let red = VideoFrame::solid(32, 24, [0, 0, 255, 255]);
        let green = VideoFrame::solid(32, 24, [0, 255, 0, 255]);
        let place = Transform {
            x: 8.0,
            y: 8.0,
            ..Default::default()
        };
        let lid = Transform::default();
        let (mut r, _) = Renderer::new(w, h, false);
        let first = r.compose(&[
            Layer {
                frame: &red,
                transform: place,
                filters: &[],
            },
            Layer {
                frame: &cover,
                transform: lid,
                filters: &[],
            },
        ]);
        let second = r.compose(&[
            Layer {
                frame: &green,
                transform: place,
                filters: &[],
            },
            Layer {
                frame: &cover,
                transform: lid,
                filters: &[],
            },
        ]);
        assert!(
            r.last_was_memoized(),
            "the covered live frame forced a redraw"
        );
        assert!(
            std::sync::Arc::ptr_eq(&first.data, &second.data),
            "the picture is the cover's, unchanged"
        );
    }

    /// Evidence for the cull's proof cost: the alpha scan a cover pays, cold (a new picture, as a
    /// live capture hands over) and cached (a still one). Run with:
    /// `cargo test -p ferrous-render --lib -- --ignored --nocapture occluded_cover_proof_cost`
    #[test]
    #[ignore = "timing evidence; run explicitly with --ignored --nocapture"]
    fn occluded_cover_proof_cost() {
        fn picture(w: u32, h: u32, opaque: bool) -> VideoFrame {
            let mut d = vec![0u8; (w * h * 4) as usize];
            for p in d.as_chunks_mut::<4>().0.iter_mut() {
                p.copy_from_slice(&[9, 9, 9, 255]);
            }
            if !opaque {
                d[3] = 0;
            }
            VideoFrame::new(w, h, d)
        }
        let (w, h) = (1920u32, 1080u32);
        let frames: Vec<VideoFrame> = (0..30).map(|_| picture(w, h, true)).collect();
        let mut memo = OpaqueMemo::default();
        let mut cold = Vec::new();
        let mut opaque_hits = 0;
        for f in &frames {
            // A fresh buffer every time: the memo cannot help, which is a live capture's case.
            let mut fresh = OpaqueMemo::default();
            let t = std::time::Instant::now();
            opaque_hits += usize::from(fresh.is_opaque(f));
            cold.push(t.elapsed().as_secs_f32() * 1000.0);
            memo.is_opaque(f);
        }
        assert_eq!(opaque_hits, frames.len());
        let t = std::time::Instant::now();
        for _ in 0..frames.len() {
            let _ = memo.is_opaque(&frames[0]);
        }
        let cached = t.elapsed().as_secs_f32() * 1000.0 / frames.len() as f32;
        cold.sort_by(f32::total_cmp);
        eprintln!(
            "1080p cover alpha proof: cold {:.3} ms/picture (median {:.3}), cached {:.4} ms/picture",
            cold.iter().sum::<f32>() / cold.len() as f32,
            cold[cold.len() / 2],
            cached
        );
        // A transparent cover is rejected early: the one pixel that fails is the first.
        let clear = picture(w, h, false);
        let mut fresh = OpaqueMemo::default();
        let t = std::time::Instant::now();
        assert!(!fresh.is_opaque(&clear));
        eprintln!(
            "1080p cover alpha proof: rejected (first pixel transparent) {:.4} ms",
            t.elapsed().as_secs_f32() * 1000.0
        );
    }
}
