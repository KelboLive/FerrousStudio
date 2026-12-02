//! CPU scene compositor.
//!
//! Layers are cropped, bilinearly scaled, alpha blended and drawn bottom-up
//! onto a BGRA canvas, parallelised across rows with rayon. This is the
//! portable reference path; a wgpu (D3D12/Vulkan) compositor is the planned
//! fast path and must produce the same output.

pub mod filters;
mod gpu;
mod gpufx;
pub mod matte;
pub mod transitions;

use ferrous_core::{BlendMode, Transform, VideoFrame};
use rayon::prelude::*;

pub use ferrous_core::frame::FramePool;
pub use ferrous_nvenc;
pub use gpu::{share_window_device, FrameCounters, GpuCompositor, Nv12View};
pub use wgpu;

pub struct Composed {
    pub frame: VideoFrame,
    /// Per layer, same order as the input.
    pub cpu_ms: Vec<f32>,
    /// Per layer; empty when GPU timing isn't available.
    pub gpu_ms: Vec<f32>,
    pub gpu_total_ms: Option<f32>,
    /// What this composition moved and issued (read-back bytes, read-backs, copies, submits). Integer
    /// counters only, so they are reported whether or not pass timings are on; zero on the CPU path
    /// and on a memo hit (nothing was composed or read back).
    pub counters: FrameCounters,
}

/// What a nested scene composed into its parent: the picture, the transform the parent draws it
/// with, and whether it was a single item passed straight through.
pub struct NestedComposition {
    pub frame: VideoFrame,
    /// Already carries the parent item's placement; the caller draws `frame` with this instead of
    /// the item's own transform (whose scale/crop were folded in).
    pub transform: Transform,
    /// True when `frame` is the nested scene's one item (no canvas was allocated).
    pub passed_through: bool,
}

/// How a nested scene should reach its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NestedPlan {
    /// One item: draw its frame with this transform, no transparent canvas at all.
    PassThrough(Transform),
    /// Compose the items on a canvas of `size`, with each layer's transform scaled by `scale` and
    /// moved by `offset`, then draw the result with `transform`.
    Compose {
        size: (u32, u32),
        scale: (f32, f32),
        offset: (f32, f32),
        transform: Transform,
    },
    /// Compose on the full canvas and draw it with this transform (nothing could be bounded).
    Full(Transform),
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
    memo: Memo,
    pool: FramePool,
    /// Read the GPU result a frame late instead of waiting for it.
    pipelined: bool,
    /// Compose on the slot the pipelined program frame isn't in (an auxiliary picture: multiview,
    /// a source projector, studio or a Link's scene), so the program frame stays in flight.
    auxiliary: bool,
    /// Have the GPU also produce the NV12 picture for encoders.
    nv12: bool,
    /// See [`Renderer::set_bgra`].
    bgra: bool,
    /// See [`Renderer::set_nv12_jfif`].
    nv12_jfif: bool,
    /// See [`Renderer::set_nv12_size`]: the size the GPU converts NV12 to instead of the canvas.
    nv12_size: Option<(u32, u32)>,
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

/// Each filtered layer's frame with its filters run on the CPU (`None` for an unfiltered layer), for
/// compositors that can't run them as GPU passes.
///
/// Steps that `GpuFilter::is_identity` proves cannot change a pixel are dropped first, exactly as
/// the GPU compositor drops their passes. A chain of only identity steps is therefore `None`, so the
/// layer draws its own source frame: bit-identical to running the steps and to no filters at all,
/// without a full-frame copy.
fn bake_filters(layers: &[Layer<'_>]) -> Vec<Option<VideoFrame>> {
    layers
        .iter()
        .map(|l| {
            let mut out: Option<VideoFrame> = None;
            for op in l.filters.iter().filter(|op| !op.is_identity()) {
                out = Some(op.apply_cpu(out.as_ref().unwrap_or(l.frame)));
            }
            out
        })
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

/// An even pixel count for a bounded canvas (2 is the smallest useful texture).
fn even_pixels(v: f32) -> u32 {
    let n = v.round().max(2.0) as u32;
    n + (n & 1)
}

/// True when a layer paints exactly the whole nested canvas: same size, no crop/scale/offset/
/// rotation, full opacity and normal blending.
fn fills_canvas(layer: &Layer<'_>, canvas: (u32, u32)) -> bool {
    let (f, t) = (layer.frame, &layer.transform);
    layer.filters.is_empty()
        && (f.width, f.height) == canvas
        && t.crop == [0; 4]
        && t.x == 0.0
        && t.y == 0.0
        && (t.scale_x - 1.0).abs() < 1e-6
        && (t.scale_y - 1.0).abs() < 1e-6
        && t.opacity >= 1.0
        && !t.is_rotated()
        && t.blend == BlendMode::Normal
}

/// A single item can stand in for its nested scene directly, drawn with the parent's own transform.
///
/// Only the exact case is allowed: the item is the whole canvas, pixel for pixel. A smaller item
/// would be resampled once instead of twice and the canvas around it would clamp instead of being
/// transparent, which changes its edges, so that goes through the bounded/whole composition.
fn passthrough_transform(
    layers: &[Layer<'_>],
    canvas: (u32, u32),
    outer: &Transform,
) -> Option<Transform> {
    let [layer] = layers else { return None };
    fills_canvas(layer, canvas).then_some(*outer)
}

/// Whether the bounded composition is worth using for this scene.
///
/// Measured on a 1920x1080 realistic scene (see `measure_nested_quality_and_speed`): a single,
/// unrotated item is 3.7-5.1x faster and stays at PSNR >= 53 dB / SSIM >= 0.9987 at fractional
/// scales (0.5 and 0.25 are exact). Multi-item scenes were not faster on the CPU (0.9-1.1x) and
/// dropped below PSNR 50 / SSIM 0.995; a rotated parent was slower and below PSNR 45 / SSIM 0.995
/// even for a single item. Those keep the full-canvas composition.
fn use_bounded(layers: &[Layer<'_>], outer: &Transform) -> bool {
    layers.len() == 1 && !outer.is_rotated()
}

/// The geometric plan for a nested scene: pass a lone item through, compose only the area the
/// parent's transform shows, or (when that would be larger than the canvas) compose it whole.
///
/// [`Renderer::compose_nested`] also applies `use_bounded` to the compose plan, because the
/// measurement rejects multi-item and rotated-parent cases even when the geometry could be bounded.
pub fn plan_nested(layers: &[Layer<'_>], canvas: (u32, u32), outer: &Transform) -> NestedPlan {
    let (w, h) = canvas;
    if w == 0
        || h == 0
        || !outer.scale_x.is_finite()
        || !outer.scale_y.is_finite()
        || outer.scale_x <= 0.0
        || outer.scale_y <= 0.0
    {
        return NestedPlan::Full(*outer);
    }
    let [cl, ct, cr, cb] = outer.crop;
    let cw = w.saturating_sub(cl.saturating_add(cr));
    let ch = h.saturating_sub(ct.saturating_add(cb));
    if cw == 0 || ch == 0 {
        return NestedPlan::Full(*outer);
    }
    let (ow, oh) = outer.output_size(w, h);
    if !(ow >= 1.0 && oh >= 1.0) {
        return NestedPlan::Full(*outer);
    }
    if let Some(t) = passthrough_transform(layers, canvas, outer) {
        return NestedPlan::PassThrough(t);
    }
    let size = (even_pixels(ow), even_pixels(oh));
    // Zooming in is cheaper (and no worse) by composing at canvas size and letting the parent
    // scale up, so only bound when the visible area is actually smaller.
    if size.0 as u64 * size.1 as u64 >= w as u64 * h as u64 {
        return NestedPlan::Full(*outer);
    }
    // Layer transforms are folded into this canvas, then the parent scales the (rounded) result
    // back to exactly the output size, so total geometry stays identical.
    let sx = size.0 as f32 / cw as f32;
    let sy = size.1 as f32 / ch as f32;
    let transform = Transform {
        x: outer.x,
        y: outer.y,
        scale_x: ow / size.0 as f32,
        scale_y: oh / size.1 as f32,
        crop: [0; 4],
        opacity: outer.opacity,
        rotation: outer.rotation,
        scale_filter: outer.scale_filter,
        blend: outer.blend,
    };
    NestedPlan::Compose {
        size,
        scale: (sx, sy),
        offset: (cl as f32, ct as f32),
        transform,
    }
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
/// - a **`Scroll`-filtered** layer: it is the one filter that wraps picture content back into the
///   layer, so the box is not treated as the whole story.
///
/// Any other filter (chroma key, colour correction, LUT, matte) only shapes the layer's own
/// texture: it runs as a same-size pass and the layer is drawn as the same quad, so a layer whose
/// box is entirely off the canvas still cannot paint a pixel. Those are culled, which lets a live
/// offscreen webcam/browser layer stop defeating the memo.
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
    if t.is_rotated()
        || layer
            .filters
            .iter()
            .any(|f| matches!(f, crate::filters::GpuFilter::Scroll { .. }))
    {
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

/// The layers of `layers` that can paint a pixel on `canvas`, in order (see [`layer_contributes`]).
///
/// The result is a subsequence of the input, so the picture is unchanged: the dropped layers would
/// have drawn nothing over it. Callers keep their own z-order and memo keys: the kept list depends
/// only on the frames' sizes, the transforms, whether a layer has filters, and the canvas, all of
/// which are part of the memo key.
fn cull_layers<'a>(layers: &[Layer<'a>], canvas: (u32, u32)) -> Vec<Layer<'a>> {
    layers
        .iter()
        .filter(|l| layer_contributes(l, canvas))
        .map(|l| Layer {
            frame: l.frame,
            transform: l.transform,
            filters: l.filters,
        })
        .collect()
}

/// Expands timings measured for the culled (drawn) layers back to one entry per input layer, zero
/// for the culled ones, so `Composed`'s vectors stay aligned with the caller's layers.
fn expand_ms(all: &[Layer<'_>], canvas: (u32, u32), ms: Vec<f32>) -> Vec<f32> {
    if ms.len() == all.len() {
        return ms;
    }
    let mut ms = ms.into_iter();
    all.iter()
        .map(|l| {
            if layer_contributes(l, canvas) {
                ms.next().unwrap_or(0.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// A nested layer's transform on the bounded canvas: the parent's crop moves the origin and its
/// scale multiplies positions and sizes.
fn fold_transform(t: &Transform, scale: (f32, f32), offset: (f32, f32)) -> Transform {
    Transform {
        x: (t.x - offset.0) * scale.0,
        y: (t.y - offset.1) * scale.1,
        scale_x: t.scale_x * scale.0,
        scale_y: t.scale_y * scale.1,
        crop: t.crop,
        opacity: t.opacity,
        rotation: t.rotation,
        scale_filter: t.scale_filter,
        blend: t.blend,
    }
}

/// Bytes in an NV12 picture at `size`, with 4:2:0's even sides (what the GPU's conversion produces
/// for [`Renderer::set_nv12_size`], which rounds down like [`GpuCompositor::set_nv12_size`]).
fn nv12_bytes(size: (u32, u32)) -> usize {
    let (w, h) = ((size.0 & !1).max(2), (size.1 & !1).max(2));
    (w * h + 2 * (w / 2) * (h / 2)) as usize
}

pub enum Backend {
    Cpu(Compositor),
    Gpu(Box<GpuCompositor>),
}

impl Renderer {
    /// `prefer_gpu = false` forces the CPU path.
    pub fn new(width: u32, height: u32, prefer_gpu: bool) -> (Self, Option<String>) {
        let (backend, err) = Self::backend(width, height, prefer_gpu);
        (
            Self {
                backend,
                memo: Memo::default(),
                pool: FramePool::default(),
                pipelined: false,
                auxiliary: false,
                nv12: false,
                bgra: true,
                nv12_jfif: false,
                nv12_size: None,
                preview: None,
                memoized: false,
                force_draw: false,
                preview_inputs: None,
                in_flight: None,
            },
            err,
        )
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

    pub fn compose(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        self.compose_timed(layers).frame
    }

    /// Composes `layers` for an auxiliary picture (a multiview thumbnail, a source projector) and
    /// returns only an RGBA preview at `out_size`: `(rgba, (width, height))`.
    ///
    /// On the GPU this uses the auxiliary slot and the auxiliary preview pass
    /// ([`GpuCompositor::compose_auxiliary_preview`]): only the preview is read back, and the
    /// program frame in flight, the memo, the frame pool and the program preview are all left
    /// untouched. On the CPU it composes on the CPU canvas and scales (and crops) the result with
    /// [`preview_rgba`].
    ///
    /// `crop` is `(x, y, width, height)` in canvas pixels, sampled into the whole output; `None`
    /// scales the whole canvas and adds no letterbox. Layers that cannot paint a pixel are culled
    /// exactly as in [`Renderer::compose_timed`].
    pub fn compose_auxiliary_preview(
        &mut self,
        layers: &[Layer<'_>],
        out_size: (u32, u32),
        crop: Option<(u32, u32, u32, u32)>,
    ) -> Option<(Vec<u8>, (u32, u32))> {
        let canvas = self.size();
        let culled = layers
            .iter()
            .any(|l| !layer_contributes(l, canvas))
            .then(|| cull_layers(layers, canvas));
        let drawn = culled.as_deref().unwrap_or(layers);
        match &mut self.backend {
            Backend::Gpu(g) => {
                // The frame only names the canvas size; its pixels are for the preview.
                let (_frame, rgba, dims) = g.compose_auxiliary_preview(drawn, out_size, crop);
                Some((rgba, dims))
            }
            Backend::Cpu(c) => {
                // No preview pass on the CPU: compose the canvas, then scale (and crop) it.
                let baked = bake_filters(drawn);
                let plain = baked_layers(drawn, &baked);
                let (frame, _) = c.compose_timed(&plain);
                Some(preview_rgba_region(&frame, crop, out_size))
            }
        }
    }

    /// The non-blocking form of [`Renderer::compose_auxiliary_preview`] for a widget that updates
    /// every tick: it submits this call's picture and returns the **previous** call's for the same
    /// `key`, one call late (exactly like the pipelined program picture), so the render thread never
    /// waits for the auxiliary read-back.
    ///
    /// `key` identifies the caller (a multiview thumb id, a source projector id); pictures are never
    /// handed between keys. `None` is returned until the second call with a key, and after that
    /// key's `out_size`/`crop` changes. On the CPU path the picture is composed and scaled
    /// synchronously, so the current result is returned every call.
    ///
    /// This is the exact signature the engine should call instead of `compose_auxiliary_preview`:
    /// ```text
    /// compose_auxiliary_preview_deferred(
    ///     key: u64,
    ///     layers: &[Layer<'_>],
    ///     out_size: (u32, u32),
    ///     crop: Option<(u32, u32, u32, u32)>,
    /// ) -> Option<(Vec<u8>, (u32, u32))>
    /// ```
    pub fn compose_auxiliary_preview_deferred(
        &mut self,
        key: u64,
        layers: &[Layer<'_>],
        out_size: (u32, u32),
        crop: Option<(u32, u32, u32, u32)>,
    ) -> Option<(Vec<u8>, (u32, u32))> {
        let canvas = self.size();
        let culled = layers
            .iter()
            .any(|l| !layer_contributes(l, canvas))
            .then(|| cull_layers(layers, canvas));
        let drawn = culled.as_deref().unwrap_or(layers);
        match &mut self.backend {
            Backend::Gpu(g) => g.compose_auxiliary_preview_deferred(key, drawn, out_size, crop),
            Backend::Cpu(c) => {
                // No GPU pipeline to fill while the CPU reads: compose and scale now.
                let baked = bake_filters(drawn);
                let plain = baked_layers(drawn, &baked);
                let (frame, _) = c.compose_timed(&plain);
                Some(preview_rgba_region(&frame, crop, out_size))
            }
        }
    }

    /// True when compositing on the GPU.
    pub fn is_gpu(&self) -> bool {
        matches!(self.backend, Backend::Gpu(_))
    }

    /// True when frames that live only in a shared GPU texture can be drawn: the GPU compositor on
    /// the same adapter as the capture. Turns false for good if opening one fails.
    /// Marks the next composition as the program picture for output frame `pts` (GPU encoders copy it).
    pub fn set_encode_pts(&mut self, pts: Option<u64>) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_encode_pts(pts);
        }
    }

    /// Starts an in-process hardware encoder fed straight from the canvas texture (see
    /// [`GpuCompositor::add_encoder`]).
    pub fn add_gpu_encoder(
        &mut self,
        config: ferrous_nvenc::Config,
        sink: ferrous_nvenc::Sink,
    ) -> anyhow::Result<std::sync::Arc<ferrous_nvenc::Stats>> {
        let r = match &mut self.backend {
            Backend::Gpu(g) => g.add_encoder(config, sink),
            Backend::Cpu(_) => anyhow::bail!("the CPU compositor can't feed a GPU encoder"),
        };
        // A memoised (static) scene would never be drawn again, so the new encoder would never get
        // its first picture and FFmpeg would wait for video forever: draw the next frame for real.
        self.memo.entries.clear();
        r
    }

    /// Applies `config` to the attached GPU encoder for `tag` (`None` for an output) in place (see
    /// [`GpuCompositor::reconfigure_encoder`]). `None` on the CPU path or when no such encoder is
    /// attached.
    pub fn reconfigure_encoder(
        &mut self,
        tag: Option<u64>,
        config: ferrous_nvenc::Config,
    ) -> Option<anyhow::Result<ferrous_nvenc::Reconfigured>> {
        match &mut self.backend {
            Backend::Gpu(g) => g.reconfigure_encoder(tag, config),
            Backend::Cpu(_) => None,
        }
    }

    /// The configs of the GPU encoders attached to outputs (see
    /// [`GpuCompositor::output_encoder_configs`]).
    pub fn output_encoder_configs(&self) -> Vec<ferrous_nvenc::Config> {
        match &self.backend {
            Backend::Gpu(g) => g.output_encoder_configs(),
            Backend::Cpu(_) => Vec::new(),
        }
    }

    /// Once per output frame, after the program picture (see [`GpuCompositor::encoders_tick`]).
    pub fn encoders_tick(&mut self, pts: u64) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.encoders_tick(pts);
        }
    }

    pub fn gpu_encoder_count(&self) -> usize {
        match &self.backend {
            Backend::Gpu(g) => g.encoder_count(),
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

    /// Compose pictures that are not the program (a multiview thumb, a source projector, a studio
    /// preview, a Link's scene) without draining the program frame the pipelined read-back holds: they
    /// use the other read-back slot, so the next program call returns its frame a frame late as usual
    /// instead of re-priming. Turn it off before composing the program again. No effect on the CPU path.
    pub fn set_auxiliary(&mut self, on: bool) {
        self.auxiliary = on;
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

    /// Convert the NV12 picture to this size instead of the canvas (see
    /// [`GpuCompositor::set_nv12_size`]): the composed canvas is scaled to the output size as part of
    /// the GPU conversion, so an encoder takes a 1440p -> 1080p stream without a full BGRA read-back
    /// and a CPU scale. `None` (or the canvas size) converts directly at the canvas size, bit for
    /// bit. No effect on the CPU path: there the output converter scales from BGRA as before.
    pub fn set_nv12_size(&mut self, size: Option<(u32, u32)>) {
        self.nv12_size = size;
        if let Backend::Gpu(g) = &mut self.backend {
            match size {
                Some((w, h)) => g.set_nv12_size(w, h),
                None => g.clear_nv12_size(),
            }
        }
    }

    /// GPU path: the NV12 picture of the composition just submitted at `size` (a scaled conversion
    /// when it is not the canvas), shared by every consumer of that geometry this frame (see
    /// [`GpuCompositor::convert_nv12_for`]). `None` on the CPU path, before anything was composed,
    /// or for an impossible size.
    ///
    /// It belongs to the canvas as it is now. With the pipelined read-back that is one frame newer
    /// than the BGRA the last composition returned, so call it right after composing the program
    /// picture (before any auxiliary composition draws over the canvas) and pair it with that
    /// picture's timestamp. Callers that need both pictures of one frame should compose without
    /// [`Renderer::set_pipelined`] for that frame.
    pub fn convert_nv12_for(&mut self, size: (u32, u32), jfif: bool) -> Option<Nv12View> {
        match &mut self.backend {
            Backend::Gpu(g) => g.convert_nv12_for(size, jfif),
            Backend::Cpu(_) => None,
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
        // A memoised frame only counts if it has what this frame needs.
        let gpu = matches!(self.backend, Backend::Gpu(_));
        let pipelined = self.pipelined && !self.auxiliary;
        let canvas = self.size();
        self.memoized = false;
        // Drop layers that cannot paint a pixel before the backend sees them: no upload, no filter
        // pass, no draw, and a hidden live source no longer defeats the memo. `drawn` is a
        // subsequence of `layers`, so the picture (and its z-order) is unchanged, and every input
        // that can change the cull is part of the key used everywhere below.
        let culled = layers
            .iter()
            .any(|l| !layer_contributes(l, canvas))
            .then(|| cull_layers(layers, canvas));
        let drawn = culled.as_deref().unwrap_or(layers);
        // A preview on the window's own device is the texture drawn by the last real composition:
        // an unchanged scene can reuse it as-is, so a memo hit is allowed once one exists. A
        // read-back preview needs the picture itself, hence the BGRA requirement below.
        let need_bgra = self.bgra || !gpu || (self.preview.is_some() && !self.on_window_device());
        let need_nv12 = self.nv12 && gpu;
        // The NV12 a memo hit must carry: at the requested output size when one was set (a scaled
        // conversion), otherwise at the canvas. A frame made for a different size is redrawn rather
        // than handed out (its length wouldn't match the encoder's expectation).
        let nv12_len = nv12_bytes(self.nv12_size.unwrap_or(canvas));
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
        if !forced {
            if let Some(frame) = self
                .memo
                .get(false, canvas, drawn)
                .filter(|_| preview_ready && preview_matches)
                .filter(|f| {
                    (!need_bgra || !f.data.is_empty())
                        && (!need_nv12
                            || (f.nv12.as_ref().is_some_and(|n| n.len() == nv12_len)
                                && f.nv12_jfif == self.nv12_jfif))
                })
            {
                self.memoized = true;
                return Composed {
                    frame,
                    cpu_ms: vec![0.0; layers.len()],
                    gpu_ms: Vec::new(),
                    gpu_total_ms: None,
                    counters: FrameCounters::default(),
                };
            }
        }
        let out = match &mut self.backend {
            Backend::Cpu(c) => {
                let baked = bake_filters(drawn);
                let plain = baked_layers(drawn, &baked);
                let (frame, cpu_ms) = c.compose_timed_with(&plain, &mut self.pool);
                Composed {
                    frame,
                    cpu_ms: expand_ms(layers, canvas, cpu_ms),
                    gpu_ms: Vec::new(),
                    gpu_total_ms: None,
                    counters: FrameCounters::default(),
                }
            }
            Backend::Gpu(g) => {
                let t = std::time::Instant::now();
                let (w, h) = g.size();
                g.set_want_bgra(self.bgra);
                g.set_nv12_jfif(self.nv12_jfif);
                if let Some((nw, nh)) = self.nv12_size {
                    g.set_nv12_size(nw, nh);
                } else {
                    g.clear_nv12_size();
                }
                g.set_preview_width(self.preview);
                let (buf, _) = if self.bgra {
                    self.pool.take((w * h * 4) as usize)
                } else {
                    (Vec::new(), false)
                };
                let frame = if pipelined {
                    let (frame, is_current) = g.compose_pipelined(drawn, buf, self.nv12);
                    // The frame that came back belongs to the inputs it was
                    // submitted with; remember it under those.
                    let owner = if is_current {
                        Some(inputs_of(drawn))
                    } else {
                        self.in_flight.take()
                    };
                    if let Some(inputs) = owner {
                        self.memo.put_inputs(false, canvas, inputs, &frame);
                    }
                    self.in_flight = Some(inputs_of(drawn));
                    frame
                } else if self.auxiliary {
                    // Leave the program frame in flight untouched (see `set_auxiliary`).
                    g.compose_auxiliary(drawn, buf, self.nv12)
                } else {
                    g.discard_pending();
                    self.in_flight = None;
                    g.compose_into(drawn, buf, self.nv12)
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
                let cpu_ms = expand_ms(
                    layers,
                    canvas,
                    areas.iter().map(|a| wall * share(a)).collect(),
                );
                let gpu_ms = gpu_total
                    .map(|g| {
                        expand_ms(layers, canvas, areas.iter().map(|a| g * share(a)).collect())
                    })
                    .unwrap_or_default();
                Composed {
                    frame,
                    // Upload + submit + readback CPU time, shared the same way.
                    cpu_ms,
                    gpu_ms,
                    gpu_total_ms: gpu_total,
                    counters: g.counters(),
                }
            }
        };
        if !pipelined || matches!(self.backend, Backend::Cpu(_)) {
            self.memo.put(false, canvas, drawn, &out.frame);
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

    /// Composes onto a transparent canvas (for nested scenes, which must
    /// let what's beneath show through). Always on the CPU path.
    ///
    /// A nested scene should normally go through [`Renderer::compose_nested`], which passes a
    /// full-canvas lone item straight through and bounds a single, unrotated item. Measured
    /// multi-item bounded compositions were not faster on the CPU and lost SSIM, so those use this
    /// full-canvas path.
    ///
    /// Design note (the remaining large item from the audit): the bounded CPU path below removes the
    /// full-canvas allocation and the parent's full-canvas upload for a single-item PiP, but a live
    /// nested scene still round-trips through BGRA. A GPU texture for the nested result would need a private-texture
    /// `VideoFrame` variant, a draw of that texture as an ordinary parent layer (sampled by the same
    /// shader as a shared source), and lifetime tracking in `GpuCompositor` so the memo entry owns
    /// the texture (including when the GPU path is pipelined or auxiliary). That changes the shared
    /// frame representation and the parent's texture binding, so it is deliberately left for its own
    /// change rather than half-implemented here.
    pub fn compose_transparent(&mut self, layers: &[Layer<'_>]) -> VideoFrame {
        let size = self.size();
        self.compose_transparent_at(layers, size)
    }

    /// [`Renderer::compose_transparent`] on a canvas of `size` (a nested scene bounded to what the
    /// parent's transform shows). Memoised by the input frames/transforms/filters and the size.
    fn compose_transparent_at(&mut self, layers: &[Layer<'_>], size: (u32, u32)) -> VideoFrame {
        // Same cull as `compose_timed`: nothing that cannot paint a pixel on this canvas reaches the
        // compositor, and the memo is keyed on exactly the layers that are drawn.
        let culled = layers
            .iter()
            .any(|l| !layer_contributes(l, size))
            .then(|| cull_layers(layers, size));
        let layers = culled.as_deref().unwrap_or(layers);
        if let Some(frame) = self.memo.get(true, size, layers) {
            return frame;
        }
        let mut c = Compositor::new(size.0, size.1);
        c.background = [0, 0, 0, 0];
        let baked = bake_filters(layers);
        let (frame, _) = c.compose_timed_with(&baked_layers(layers, &baked), &mut self.pool);
        self.memo.put(true, size, layers, &frame);
        if !layers
            .iter()
            .any(|l| std::sync::Arc::ptr_eq(&l.frame.data, &frame.data))
        {
            self.pool.track(&frame);
        }
        frame
    }

    /// Composes a scene nested in another one. `canvas` is the nested scene's own canvas and
    /// `outer` the item's transform in the parent. A full-canvas single item is passed through
    /// untouched; a single unrotated item is bounded to the area the parent shows (the returned
    /// transform draws that smaller frame at exactly the original place and size); anything else
    /// keeps the full transparent canvas, as measured in `measure_nested_quality_and_speed`.
    pub fn compose_nested(
        &mut self,
        layers: &[Layer<'_>],
        canvas: (u32, u32),
        outer: Transform,
    ) -> NestedComposition {
        match plan_nested(layers, canvas, &outer) {
            NestedPlan::PassThrough(transform) => NestedComposition {
                frame: layers[0].frame.clone(),
                transform,
                passed_through: true,
            },
            NestedPlan::Compose {
                size,
                scale,
                offset,
                transform,
            } if use_bounded(layers, &outer) => {
                let mapped: Vec<Layer<'_>> = layers
                    .iter()
                    .map(|l| Layer {
                        frame: l.frame,
                        transform: fold_transform(&l.transform, scale, offset),
                        filters: l.filters,
                    })
                    .collect();
                NestedComposition {
                    frame: self.compose_transparent_at(&mapped, size),
                    transform,
                    passed_through: false,
                }
            }
            // A bounded multi-item scene measured no faster (and lower quality) than the full
            // canvas, so it takes the same path as an unbounded one.
            NestedPlan::Compose { .. } | NestedPlan::Full(_) => NestedComposition {
                frame: self.compose_transparent(layers),
                transform: outer,
                passed_through: false,
            },
        }
    }

    pub fn size(&self) -> (u32, u32) {
        match &self.backend {
            Backend::Cpu(c) => c.size(),
            Backend::Gpu(g) => g.size(),
        }
    }

    /// Turns GPU pass timings on or off (a no-op on the CPU path). Off by default, unless
    /// `FERROUS_GPU_STATS` or `FERROUS_PERF_LOG` asked for them; a stats dock can turn them on
    /// while it is open so `gpu_ms` keeps flowing (see [`Renderer::last_gpu_ms`]).
    pub fn set_timings(&mut self, on: bool) {
        if let Backend::Gpu(g) = &mut self.backend {
            g.set_timings(on);
        }
    }

    /// Whether GPU pass timings are being collected (always false on the CPU path).
    pub fn timings_enabled(&self) -> bool {
        match &self.backend {
            Backend::Gpu(g) => g.timings_enabled(),
            Backend::Cpu(_) => false,
        }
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

    /// Milliseconds the last GPU read-back blocked waiting for the GPU (0 on the CPU path).
    pub fn gpu_wait_ms(&self) -> f32 {
        match &self.backend {
            Backend::Gpu(g) => g.last_wait_ms(),
            Backend::Cpu(_) => 0.0,
        }
    }

    /// (GPU waits that gave up in a row, in total); (0, 0) on the CPU path.
    pub fn gpu_stalls(&self) -> (u32, u64) {
        match &self.backend {
            Backend::Gpu(g) => g.stalls(),
            Backend::Cpu(_) => (0, 0),
        }
    }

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
    /// Canvas the entry was composed on (a bounded nested scene is smaller than the renderer's).
    size: (u32, u32),
    inputs: Inputs,
    output: VideoFrame,
    used: u64,
}

const MEMO_ENTRIES: usize = 8;

impl Memo {
    fn matches(e: &MemoEntry, transparent: bool, size: (u32, u32), layers: &[Layer<'_>]) -> bool {
        e.transparent == transparent
            && e.size == size
            && e.inputs.len() == layers.len()
            && e.inputs.iter().zip(layers).all(|((d, w, h, t, f), l)| {
                std::sync::Arc::ptr_eq(d, l.frame.identity())
                    && *w == l.frame.width
                    && *h == l.frame.height
                    && *t == l.transform
                    && f.as_slice() == l.filters
            })
    }

    fn get(
        &mut self,
        transparent: bool,
        size: (u32, u32),
        layers: &[Layer<'_>],
    ) -> Option<VideoFrame> {
        self.tick += 1;
        let tick = self.tick;
        let e = self
            .entries
            .iter_mut()
            .find(|e| Self::matches(e, transparent, size, layers))?;
        e.used = tick;
        Some(e.output.clone())
    }

    fn put(
        &mut self,
        transparent: bool,
        size: (u32, u32),
        layers: &[Layer<'_>],
        output: &VideoFrame,
    ) {
        self.put_inputs(transparent, size, inputs_of(layers), output);
    }

    fn put_inputs(
        &mut self,
        transparent: bool,
        size: (u32, u32),
        inputs: Inputs,
        output: &VideoFrame,
    ) {
        let entry = MemoEntry {
            transparent,
            size,
            inputs,
            output: output.clone(),
            used: self.tick,
        };
        // Same layout with fresher buffers (a live source moved on):
        // replace that entry, so live scenes hold one slot, not eight.
        let same_layout = |e: &MemoEntry| {
            e.transparent == transparent
                && e.size == size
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

#[derive(Clone, Copy)]
pub struct Layer<'a> {
    pub frame: &'a VideoFrame,
    pub transform: Transform,
    /// Video filters to run on `frame` before it is drawn: on the GPU as passes over the texture, on
    /// the CPU through the matching CPU filters. Empty for an unfiltered layer.
    pub filters: &'a [filters::GpuFilter],
}

pub struct Compositor {
    width: u32,
    height: u32,
    background: [u8; 4],
}

impl Compositor {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            background: [0, 0, 0, 255],
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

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
        let (cw, ch) = (self.width as usize, self.height as usize);
        // An opaque, unscaled, full-canvas bottom layer (a camera or display
        // capture at canvas size) hides the background completely: start
        // from it instead of painting and then overdrawing every pixel, and
        // when it's the only layer, pass its buffer through untouched.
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
        for layer in layers {
            let t = std::time::Instant::now();
            self.draw(&mut canvas, layer);
            times.push(t.elapsed().as_secs_f32() * 1000.0);
        }
        (VideoFrame::new(self.width, self.height, canvas), times)
    }

    /// True when `layer` paints every canvas pixel at full opacity with
    /// its pixels unchanged: same size, no crop/scale/offset/rotation,
    /// and every source pixel opaque.
    fn covers_opaquely(&self, layer: &Layer<'_>) -> bool {
        let (f, t) = (layer.frame, &layer.transform);
        (f.width, f.height) == (self.width, self.height)
            && t.crop == [0; 4]
            && t.x == 0.0
            && t.y == 0.0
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

        // Per-column source coordinates in 16.8 fixed point, shared by all rows.
        let inv_sx = 1.0 / t.scale_x;
        let inv_sy = 1.0 / t.scale_y;
        let cols: Vec<(usize, usize, u32)> = (x0..x1)
            .map(|x| {
                let mut sx = ((x as f32 + 0.5 - t.x) * inv_sx - 0.5).clamp(0.0, (src_w - 1) as f32);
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
                let mut sy = ((y as f32 + 0.5 - t.y) * inv_sy - 0.5).clamp(0.0, (src_h - 1) as f32);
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
                            let ty = (y as f32 + 0.5 - t.y) * inv_sy - 0.5
                                + ((j as f32 + 0.5) * step - 0.5) * inv_sy;
                            for i in 0..n {
                                let tx = (x as f32 + 0.5 - t.x) * inv_sx - 0.5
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

/// The size [`preview_rgba`] produces for a `width` x `height` frame at `max_width`: one uniform
/// scale (the width capped at `max_width`), both sides rounded to whole pixels. A 1440p canvas at
/// 360 wide is 360x203, not 360x202.
pub fn preview_size(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    let scale = (max_width.max(1) as f32 / width as f32).min(1.0);
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

/// Downscales a BGRA frame for the UI preview and converts it to RGBA.
/// Returns `(width, height, rgba)`.
///
/// Each output pixel averages the source pixels under it (up to 4x4
/// samples). Picking one source pixel instead made fine detail shimmer and
/// crawl as it moved, which reads as a choppy preview.
pub fn preview_rgba(frame: &VideoFrame, max_width: u32) -> (u32, u32, Vec<u8>) {
    let scale = (max_width.max(1) as f32 / frame.width as f32).min(1.0);
    let (w, h) = preview_size(frame.width, frame.height, max_width);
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

/// [`preview_rgba`] of a region of `frame`, for the CPU side of
/// [`Renderer::compose_auxiliary_preview`].
///
/// `crop` is `(x, y, width, height)` in frame pixels (`None` is the whole frame) and `out` the
/// requested output size. With no crop and `out` equal to [`preview_size`] this is exactly
/// [`preview_rgba`]; a crop already at `out`'s size is the straight BGRA -> RGBA row copy the
/// engine's source projector made (alpha forced opaque, as the GPU preview does).
fn preview_rgba_region(
    frame: &VideoFrame,
    crop: Option<(u32, u32, u32, u32)>,
    out: (u32, u32),
) -> (Vec<u8>, (u32, u32)) {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    let (ow, oh) = (out.0.max(1) as usize, out.1.max(1) as usize);
    if fw == 0 || fh == 0 || frame.data.len() < fw * fh * 4 {
        return (vec![0u8; ow * oh * 4], (ow as u32, oh as u32));
    }
    // The crop clipped to the frame.
    let (x0, y0, cw, ch) = match crop {
        Some((x, y, w, h)) => {
            let x = (x as usize).min(fw - 1);
            let y = (y as usize).min(fh - 1);
            (
                x,
                y,
                (w as usize).min(fw - x).max(1),
                (h as usize).min(fh - y).max(1),
            )
        }
        None => (0, 0, fw, fh),
    };
    if cw == ow && ch == oh {
        // Already the output size: take the pixels as they are (this is the projector's region).
        let row = ow * 4;
        let mut rgba = vec![0u8; row * oh];
        for (y, dst) in rgba.chunks_exact_mut(row).enumerate() {
            let at = ((y0 + y) * fw + x0) * 4;
            let src = &frame.data[at..at + row];
            for (px, px_out) in src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0)
            {
                px_out[0] = px[2];
                px_out[1] = px[1];
                px_out[2] = px[0];
                px_out[3] = 255;
            }
        }
        return (rgba, (ow as u32, oh as u32));
    }
    if crop.is_none() {
        // The usual fallback: the same downscale `preview_rgba` has always made.
        let (w, h, rgba) = preview_rgba(frame, out.0);
        if (w as usize, h as usize) == (ow, oh) {
            return (rgba, (w, h));
        }
    }
    // A crop, or an output aspect that isn't `preview_size`'s: area-average the region into the
    // requested size, the same sampling as `preview_rgba`, one axis at a time.
    scale_rgba_region(frame, (x0, y0, cw, ch), (ow, oh))
}

/// Area-averages a `cw` x `ch` BGRA region at `(x0, y0)` into exactly `ow` x `oh` RGBA. The CPU
/// equivalent of the GPU auxiliary preview's crop-and-scale.
fn scale_rgba_region(
    frame: &VideoFrame,
    (x0, y0, cw, ch): (usize, usize, usize, usize),
    (ow, oh): (usize, usize),
) -> (Vec<u8>, (u32, u32)) {
    let sw = frame.width as usize;
    let src = frame.data.as_slice();
    let rx = cw as f32 / ow as f32;
    let ry = ch as f32 / oh as f32;
    let tx = (rx.ceil() as usize).clamp(1, 4);
    let ty = (ry.ceil() as usize).clamp(1, 4);
    // Sample positions inside each output pixel's footprint, per axis.
    let positions = |n: usize, taps: usize, first: usize, span: usize, ratio: f32| {
        (0..n)
            .map(|o| {
                let mut p = [0usize; 4];
                for (t, slot) in p.iter_mut().enumerate().take(taps) {
                    let f = first as f32 + (o as f32 + (t as f32 + 0.5) / taps as f32) * ratio;
                    *slot = (f as usize).min(first + span - 1);
                }
                p
            })
            .collect::<Vec<_>>()
    };
    let xs = positions(ow, tx, x0, cw, rx);
    let ys = positions(oh, ty, y0, ch, ry);
    let n = (tx * ty) as u32;
    let mut out = vec![0u8; ow * oh * 4];
    out.par_chunks_exact_mut(ow * 4)
        .zip(ys.par_iter())
        .for_each(|(row, sy)| {
            for (x, sx) in xs.iter().enumerate() {
                let mut acc = [0u32; 3];
                for &yy in &sy[..ty] {
                    let base = yy * sw;
                    for &xx in &sx[..tx] {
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
    (out, (ow as u32, oh as u32))
}

#[cfg(test)]
mod tests {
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

    /// An auxiliary composition (set with `set_auxiliary`) returns its own picture but leaves the
    /// program frame in flight alone: the next program call still gets the frame submitted before the
    /// auxiliary one, instead of re-priming and composing the program twice.
    #[test]
    fn an_auxiliary_compose_does_not_drain_the_program_pipeline() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(32, 32, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        fn l(f: &VideoFrame) -> [Layer<'_>; 1] {
            [Layer {
                frame: f,
                transform: Transform::default(),
                filters: &[],
            }]
        }
        let (red, blue, green) = (
            VideoFrame::solid(32, 32, [255, 0, 0, 255]),
            VideoFrame::solid(32, 32, [0, 0, 255, 255]),
            VideoFrame::solid(32, 32, [0, 255, 0, 255]),
        );
        r.set_pipelined(true);
        // Prime with red.
        assert_eq!(&r.compose(&l(&red)).data[..4], &[255, 0, 0, 255]);
        // An auxiliary picture (a multiview thumb) comes back current...
        r.set_auxiliary(true);
        assert_eq!(&r.compose(&l(&blue)).data[..4], &[0, 0, 255, 255]);
        r.set_auxiliary(false);
        // ...and the program picture is still the red frame submitted before it, not a re-primed
        // green one (the drained path would return green here).
        r.force_next_draw();
        assert_eq!(
            &r.compose(&l(&green)).data[..4],
            &[255, 0, 0, 255],
            "the program frame in flight survived the auxiliary composition"
        );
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
                cull_layers(std::slice::from_ref(&l), canvas).is_empty(),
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

        // A Scroll-filtered layer offscreen is kept: Scroll wraps picture content back in, so it is
        // the one filter for which the layer's box is not treated as the whole story.
        let filtered = Layer {
            frame: &f,
            transform: Transform {
                x: 500.0,
                ..Default::default()
            },
            filters: std::slice::from_ref(&scroll),
        };
        assert!(layer_contributes(&filtered, canvas), "scroll stays");

        // Every other filter is a same-size pass and the layer is still one quad: an entirely
        // offscreen ChromaKey / ColourCorrection / LUT / Matte layer cannot paint, so it is culled.
        let key = GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 30,
            smoothness: 10,
            spill: 0,
        };
        let colour = GpuFilter::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        };
        for (filter, name) in [(key, "chroma key"), (colour, "colour correction")] {
            let l = Layer {
                frame: &f,
                transform: Transform {
                    x: 500.0,
                    ..Default::default()
                },
                filters: std::slice::from_ref(&filter),
            };
            assert!(
                !layer_contributes(&l, canvas),
                "an offscreen {name} layer must be culled"
            );
        }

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
        let kept = cull_layers(&mixed, canvas);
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

    /// P0-6: a live filtered layer dragged fully off the canvas changes its buffer every tick, but
    /// it cannot paint there, so it must not defeat the memo. Scroll is the exception (it can wrap
    /// content back in), and a Scroll layer offscreen still forces a redraw.
    #[test]
    fn offscreen_live_filtered_layer_memoises() {
        use crate::filters::GpuFilter;
        let (w, h) = (64u32, 48u32);
        let (mut r, _) = Renderer::new(w, h, false);
        let base = VideoFrame::solid(w, h, [10, 20, 30, 255]);
        let key = GpuFilter::ChromaKey {
            key_rgb: [0, 255, 0],
            similarity: 30,
            smoothness: 10,
            spill: 0,
        };
        let scroll = GpuFilter::Scroll { dx: 1.0, dy: 0.0 };
        let compose = |r: &mut Renderer, live: &VideoFrame, filters: &[GpuFilter]| {
            let layers = [
                Layer {
                    frame: &base,
                    transform: Transform::default(),
                    filters: &[],
                },
                Layer {
                    frame: live,
                    transform: Transform {
                        x: 500.0,
                        y: 0.0,
                        ..Default::default()
                    },
                    filters,
                },
            ];
            r.compose(&layers)
        };
        // A fresh live buffer every tick (a webcam/browser frame): different allocation, so the
        // memo key changes unless the layer is culled.
        let a = VideoFrame::solid(16, 12, [1, 0, 0, 255]);
        let b = VideoFrame::solid(16, 12, [2, 0, 0, 255]);
        let first = compose(&mut r, &a, std::slice::from_ref(&key));
        let second = compose(&mut r, &b, std::slice::from_ref(&key));
        assert_eq!(first.data.as_slice(), second.data.as_slice());
        assert!(
            r.last_was_memoized(),
            "an offscreen chroma-keyed live layer defeated the memo"
        );
        assert!(std::sync::Arc::ptr_eq(&first.data, &second.data));

        // The same layer with Scroll is kept: it is live and offscreen, so every tick composes.
        let c = VideoFrame::solid(16, 12, [3, 0, 0, 255]);
        let d = VideoFrame::solid(16, 12, [4, 0, 0, 255]);
        let third = compose(&mut r, &c, std::slice::from_ref(&scroll));
        let fourth = compose(&mut r, &d, std::slice::from_ref(&scroll));
        assert!(
            !r.last_was_memoized(),
            "a live Scroll layer must still draw"
        );
        assert_eq!(third.data.as_slice(), fourth.data.as_slice());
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
            cull_layers(&layers, (w, h)).len(),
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

    /// [`Renderer::set_nv12_size`] scales the GPU's NV12 conversion to the output size: the picture
    /// is `output_bytes` long even though the frame is still the canvas, and a memo made at one size
    /// is not served for another. Back at the canvas size the conversion is direct again.
    #[test]
    fn gpu_nv12_can_be_scaled_to_an_output_size() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(96, 64, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let a = VideoFrame::solid(96, 64, [255, 0, 0, 255]);
        let l = [Layer {
            frame: &a,
            transform: Transform::default(),
            filters: &[],
        }];
        r.set_nv12(true);
        r.set_bgra(false);
        // Canvas size: NV12 for 96x64 (the direct conversion, as before).
        let f = r.compose(&l);
        assert_eq!(f.nv12.as_ref().unwrap().len(), nv12_bytes((96, 64)));
        assert_eq!(
            (f.width, f.height),
            (96, 64),
            "the frame is still the canvas"
        );
        // 1080p -> 720p-like: half size, made by the GPU in the same pass.
        r.set_nv12_size(Some((48, 32)));
        let g = r.compose(&l);
        assert_eq!(
            g.nv12.as_ref().unwrap().len(),
            nv12_bytes((48, 32)),
            "scaled to the output size"
        );
        assert_eq!((g.width, g.height), (96, 64));
        assert!(g.data.is_empty(), "no full BGRA read-back");
        // The memo must not hand the 48x32 picture out once the canvas size is asked for again.
        r.set_nv12_size(None);
        let h = r.compose(&l);
        assert_eq!(h.nv12.as_ref().unwrap().len(), nv12_bytes((96, 64)));
        // A size that differs does not block a memo hit of the same size; and the CPU path ignores it.
        let (mut cpu, _) = Renderer::new(96, 64, false);
        cpu.set_nv12_size(Some((48, 32)));
        assert!(cpu.compose(&l).nv12.is_none());
    }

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

    /// Identity filters are dropped before the CPU chain runs: four neutral steps compose exactly
    /// like no filters (and without baking a copy of the frame), while a real step still runs and
    /// matches what the CPU chain produced before the skip.
    #[test]
    fn cpu_identity_filters_are_dropped_and_real_ones_still_run() {
        use crate::filters::GpuFilter;
        fn l<'a>(frame: &'a VideoFrame, filters: &'a [GpuFilter]) -> [Layer<'a>; 1] {
            [Layer {
                frame,
                transform: Transform::default(),
                filters,
            }]
        }
        let mut px = vec![0u8; 8 * 4];
        for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[0] = (i as u8).wrapping_mul(31).wrapping_add(7);
            p[1] = (i as u8).wrapping_mul(17).wrapping_add(3);
            p[2] = (i as u8).wrapping_mul(11).wrapping_add(5);
            p[3] = 255;
        }
        let frame = VideoFrame::new(8, 1, px);
        let identity: Vec<GpuFilter> = (0..4)
            .map(|_| GpuFilter::ColorCorrection {
                gamma: 0.0,
                contrast: 0.0,
                brightness: 0.0,
                saturation: 0.0,
                hue_shift: 0.0,
                opacity: 1.0,
            })
            .collect();
        let real = [GpuFilter::Scroll { dx: 3.0, dy: 0.0 }];

        // No frame is baked for an all-identity chain, so there is nothing to draw but the source.
        assert!(
            bake_filters(&l(&frame, &identity))[0].is_none(),
            "an identity chain still baked a full-frame copy"
        );

        let (mut r, _) = Renderer::new(8, 1, false);
        let plain = r.compose(&l(&frame, &[]));
        r.force_next_draw();
        let neutral = r.compose(&l(&frame, &identity));
        assert_eq!(
            plain.data, neutral.data,
            "identity filters changed the picture"
        );

        // The real step still runs, with the same result the CPU chain gave before the skip.
        r.force_next_draw();
        let filtered = r.compose(&l(&frame, &real));
        assert_eq!(
            filtered.data,
            filters::apply_plan_cpu(&frame, &real).data,
            "the real filter no longer matches the CPU chain"
        );
        assert_ne!(filtered.data, plain.data, "the real filter did nothing");
    }

    /// A lone item stands in for its scene; multi-item scenes compose only the visible, even-sized
    /// area; zooming in is not bounded (the full canvas is smaller).
    #[test]
    fn nested_plan_passes_single_items_through_and_bounds_multi_item_scenes() {
        let a = VideoFrame::solid(100, 100, [0, 255, 0, 255]);
        let b = VideoFrame::solid(100, 100, [255, 0, 0, 255]);
        let identity = Transform::default();
        let outer = Transform {
            x: 50.0,
            y: 50.0,
            scale_x: 0.5,
            scale_y: 0.5,
            ..Default::default()
        };
        let one = [Layer {
            frame: &a,
            transform: identity,
            filters: &[],
        }];
        assert_eq!(
            plan_nested(&one, (100, 100), &outer),
            NestedPlan::PassThrough(outer),
            "a full-canvas item is the nested picture itself"
        );

        // A smaller single item isn't exact passed through (its edges resample differently), so it
        // is bounded like any other scene.
        let small = VideoFrame::solid(20, 10, [0, 255, 0, 255]);
        let one = [Layer {
            frame: &small,
            transform: Transform {
                x: 5.0,
                y: 7.0,
                scale_x: 2.0,
                scale_y: 2.0,
                ..Default::default()
            },
            filters: &[],
        }];
        let at = Transform {
            x: 3.0,
            y: 4.0,
            scale_x: 0.5,
            scale_y: 0.5,
            ..Default::default()
        };
        match plan_nested(&one, (100, 100), &at) {
            NestedPlan::Compose { size, .. } => assert_eq!(size, (50, 50)),
            other => panic!("expected a bounded compose, got {other:?}"),
        }

        let two = [
            Layer {
                frame: &a,
                transform: identity,
                filters: &[],
            },
            Layer {
                frame: &b,
                transform: Transform {
                    x: 1.0,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        // Measured: only a single, unrotated item gets the bounded path.
        assert!(use_bounded(&one, &at));
        assert!(!use_bounded(&two, &at));
        assert!(!use_bounded(
            &one,
            &Transform {
                rotation: 20.0,
                ..at
            }
        ));
        // A full-canvas item is still passed through exactly, rotation or not.
        assert!(matches!(
            plan_nested(
                &[Layer {
                    frame: &a,
                    transform: identity,
                    filters: &[]
                }],
                (100, 100),
                &outer
            ),
            NestedPlan::PassThrough(_)
        ));
        // 100x100 cropped by 10 on every side is 80x80; at half scale the visible area is 40x40.
        let crop = Transform {
            x: 10.0,
            y: 20.0,
            scale_x: 0.5,
            scale_y: 0.5,
            crop: [10, 10, 10, 10],
            ..Default::default()
        };
        match plan_nested(&two, (100, 100), &crop) {
            NestedPlan::Compose {
                size,
                scale,
                offset,
                transform,
            } => {
                assert_eq!(size, (40, 40));
                assert_eq!(scale, (0.5, 0.5));
                assert_eq!(offset, (10.0, 10.0));
                assert_eq!((transform.x, transform.y), (10.0, 20.0));
                assert_eq!(transform.crop, [0; 4]);
                assert_eq!((transform.scale_x, transform.scale_y), (1.0, 1.0));
            }
            other => panic!("expected a bounded compose, got {other:?}"),
        }

        // Odd output sizes round up to even, and the parent scale corrects the difference.
        let odd = Transform {
            scale_x: 0.33,
            scale_y: 0.33,
            ..Default::default()
        };
        match plan_nested(&two, (100, 100), &odd) {
            NestedPlan::Compose {
                size, transform, ..
            } => {
                assert_eq!(size, (34, 34));
                assert!((transform.scale_x - 33.0 / 34.0).abs() < 1e-6);
            }
            other => panic!("expected a bounded compose, got {other:?}"),
        }

        // Enlarging is not bounded: the full canvas is the smaller texture.
        let zoom = Transform {
            scale_x: 2.0,
            scale_y: 2.0,
            ..Default::default()
        };
        assert_eq!(plan_nested(&two, (100, 100), &zoom), NestedPlan::Full(zoom));
    }

    /// A bounded nested scene is memoised at its size, and moving its parent (without resizing it)
    /// reuses the same composition.
    #[test]
    fn a_bounded_nested_scene_is_memoised_and_moves_without_recomposing() {
        let (mut r, _) = Renderer::new(100, 100, false);
        let a = VideoFrame::solid(20, 20, [0, 255, 0, 255]);
        let layers = [Layer {
            frame: &a,
            transform: Transform {
                x: 5.0,
                ..Default::default()
            },
            filters: &[],
        }];
        let outer = Transform {
            x: 10.0,
            y: 20.0,
            scale_x: 0.5,
            scale_y: 0.5,
            ..Default::default()
        };
        let first = r.compose_nested(&layers, (100, 100), outer);
        assert_eq!((first.frame.width, first.frame.height), (50, 50));
        let again = r.compose_nested(&layers, (100, 100), outer);
        assert!(
            std::sync::Arc::ptr_eq(&first.frame.data, &again.frame.data),
            "an unchanged nested scene must come from the memo"
        );
        let moved = r.compose_nested(&layers, (100, 100), Transform { x: 30.0, ..outer });
        assert!(
            std::sync::Arc::ptr_eq(&first.frame.data, &moved.frame.data),
            "moving the parent doesn't change the bounded picture"
        );
        assert_eq!(moved.transform.x, 30.0);
    }

    /// Measurement for the nested-scene quality rule: dumps the old full-canvas composition and the
    /// candidate bounded/pass-through one, plus CPU composition time per frame. Run with
    /// `cargo test -p ferrous-render --lib measure_nested_quality -- --ignored --nocapture`, then
    /// compare the PNGs with `ffmpeg -lavfi ssim` / `psnr`.
    ///
    /// This deliberately measures the geometry candidate even for multi-item scenes; the renderer
    /// only takes the bounded path when `use_bounded` says the measurement supported it.
    #[test]
    #[ignore]
    fn measure_nested_quality_and_speed() {
        use std::time::Instant;

        fn photo(w: u32, h: u32, seed: u32) -> VideoFrame {
            let mut d = vec![0u8; (w * h * 4) as usize];
            for (i, p) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
                let (fx, fy) = (x / w as f32, y / h as f32);
                let n = ((i as u32)
                    .wrapping_mul(1_103_515_245)
                    .wrapping_add(seed * 97)
                    >> 8) as u8;
                let r = (128.0 + 90.0 * (fx * 9.0 + fy * 3.0).sin() + n as f32 * 0.12) as u8;
                let g = (120.0 + 80.0 * (fy * 11.0 - fx * 4.0).cos() + n as f32 * 0.10) as u8;
                let b = (96.0 + 100.0 * ((fx + fy) * 13.0).sin() + n as f32 * 0.08) as u8;
                *p = [b, g, r, 255];
            }
            VideoFrame::new(w, h, d)
        }

        fn card(w: u32, h: u32, seed: u32, soft: bool) -> VideoFrame {
            let mut d = vec![0u8; (w * h * 4) as usize];
            for (i, p) in d.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (i as u32 % w, i as u32 / w);
                let (cx, cy) = (x as f32 / w as f32 - 0.5, y as f32 / h as f32 - 0.5);
                let r = (cx * cx + cy * cy).sqrt() * 2.0;
                let a = if soft {
                    ((1.0 - r) * 3.5).clamp(0.0, 1.0)
                } else if r < 0.82 {
                    1.0
                } else {
                    0.0
                };
                let n = ((i as u32).wrapping_mul(2_654_435_761).wrapping_add(seed) >> 8) as u8;
                let stripes = ((x as f32 * 0.35 + seed as f32).sin() * 60.0 + 120.0) as u8;
                let b = 40 + (n >> 2);
                let g = stripes.saturating_add(n / 8);
                let red = 200 - (n >> 3);
                *p = [b, g, red, (a * 255.0) as u8];
            }
            VideoFrame::new(w, h, d)
        }

        let canvas = (1920u32, 1080u32);
        let bg = photo(canvas.0, canvas.1, 7);
        let c1 = card(640, 360, 3, false);
        let c2 = card(480, 270, 11, true);
        let c3 = card(320, 320, 19, false);

        let t1 = Transform {
            x: 140.0,
            y: 90.0,
            scale_x: 0.9,
            scale_y: 0.9,
            ..Default::default()
        };
        let t2 = Transform {
            x: 1080.0,
            y: 610.0,
            scale_x: 1.15,
            scale_y: 1.15,
            opacity: 0.85,
            rotation: 8.0,
            ..Default::default()
        };
        let t3 = Transform {
            x: 760.0,
            y: 330.0,
            ..Default::default()
        };
        let multi = [
            (bg.clone(), Transform::default()),
            (c1.clone(), t1),
            (c2.clone(), t2),
            (c3.clone(), t3),
        ];
        // A PiP scene made of overlays with a transparent background (the common nested case).
        let clear = [(c1.clone(), t1), (c2.clone(), t2), (c3.clone(), t3)];
        let single_fill = [(bg.clone(), Transform::default())];
        let single_small = [(
            c1.clone(),
            Transform {
                x: 240.0,
                y: 180.0,
                ..Default::default()
            },
        )];

        let outer = |scale: f32, rotation: f32| Transform {
            x: 100.0,
            y: 80.0,
            scale_x: scale,
            scale_y: scale,
            rotation,
            ..Default::default()
        };
        #[allow(clippy::type_complexity)] // a literal table of named measurement cases
        let cases: [(&str, &[(VideoFrame, Transform)], Transform); 15] = [
            ("multi-0.50", &multi, outer(0.5, 0.0)),
            ("multi-0.25", &multi, outer(0.25, 0.0)),
            ("multi-0.37", &multi, outer(0.37, 0.0)),
            ("multi-0.50-rot20", &multi, outer(0.5, 20.0)),
            ("clear-0.50", &clear, outer(0.5, 0.0)),
            ("clear-0.25", &clear, outer(0.25, 0.0)),
            ("clear-0.37", &clear, outer(0.37, 0.0)),
            ("clear-0.50-rot20", &clear, outer(0.5, 20.0)),
            ("single-fill-0.37", &single_fill, outer(0.37, 0.0)),
            ("single-small-0.50", &single_small, outer(0.5, 0.0)),
            ("single-small-0.37", &single_small, outer(0.37, 0.0)),
            ("single-small-0.25", &single_small, outer(0.25, 0.0)),
            ("single-small-0.75", &single_small, outer(0.75, 0.0)),
            ("single-small-0.10", &single_small, outer(0.10, 0.0)),
            ("single-small-0.37-rot20", &single_small, outer(0.37, 20.0)),
        ];

        fn layers_of(items: &[(VideoFrame, Transform)]) -> Vec<Layer<'_>> {
            items
                .iter()
                .map(|(f, t)| Layer {
                    frame: f,
                    transform: *t,
                    filters: &[],
                })
                .collect()
        }

        fn reference(
            layers: &[Layer<'_>],
            canvas: (u32, u32),
            outer: Transform,
            pool: &mut FramePool,
        ) -> VideoFrame {
            let mut nested = Compositor::new(canvas.0, canvas.1);
            nested.background = [0, 0, 0, 0];
            let (full, _) = nested.compose_timed_with(layers, pool);
            pool.track(&full);
            let mut parent = Compositor::new(canvas.0, canvas.1);
            parent.background = [0, 0, 0, 255];
            let (out, _) = parent.compose_timed_with(
                &[Layer {
                    frame: &full,
                    transform: outer,
                    filters: &[],
                }],
                pool,
            );
            pool.track(&out);
            drop(full);
            out
        }

        fn bounded(
            layers: &[Layer<'_>],
            canvas: (u32, u32),
            outer: Transform,
            pool: &mut FramePool,
        ) -> VideoFrame {
            let mut parent = Compositor::new(canvas.0, canvas.1);
            parent.background = [0, 0, 0, 255];
            match plan_nested(layers, canvas, &outer) {
                NestedPlan::PassThrough(transform) => {
                    let (out, _) = parent.compose_timed_with(
                        &[Layer {
                            frame: layers[0].frame,
                            transform,
                            filters: &[],
                        }],
                        pool,
                    );
                    pool.track(&out);
                    out
                }
                NestedPlan::Compose {
                    size,
                    scale,
                    offset,
                    transform,
                } => {
                    let mapped: Vec<Layer<'_>> = layers
                        .iter()
                        .map(|l| Layer {
                            frame: l.frame,
                            transform: fold_transform(&l.transform, scale, offset),
                            filters: l.filters,
                        })
                        .collect();
                    let mut nested = Compositor::new(size.0, size.1);
                    nested.background = [0, 0, 0, 0];
                    let (frame, _) = nested.compose_timed_with(&mapped, pool);
                    pool.track(&frame);
                    let (out, _) = parent.compose_timed_with(
                        &[Layer {
                            frame: &frame,
                            transform,
                            filters: &[],
                        }],
                        pool,
                    );
                    pool.track(&out);
                    drop(frame);
                    out
                }
                NestedPlan::Full(transform) => reference(layers, canvas, transform, pool),
            }
        }

        fn time(f: impl Fn(&mut FramePool) -> VideoFrame, iterations: usize) -> f64 {
            let mut pool = FramePool::default();
            for _ in 0..5 {
                drop(f(&mut pool));
            }
            let t = Instant::now();
            for _ in 0..iterations {
                drop(f(&mut pool));
            }
            t.elapsed().as_secs_f64() * 1000.0 / iterations as f64
        }

        fn crop_bounds(outer: &Transform, canvas: (u32, u32)) -> (u32, u32, u32, u32) {
            let (x0, y0, x1, y1) = outer.bounds(canvas.0, canvas.1);
            let x0 = x0.floor().max(0.0) as u32;
            let y0 = y0.floor().max(0.0) as u32;
            let x1 = (x1.ceil() as i64).clamp(x0 as i64, canvas.0 as i64) as u32;
            let y1 = (y1.ceil() as i64).clamp(y0 as i64, canvas.1 as i64) as u32;
            (x0, y0, x1 - x0, y1 - y0)
        }

        fn delta(a: &VideoFrame, b: &VideoFrame, crop: (u32, u32, u32, u32)) -> (f64, u32) {
            let (x0, y0, w, h) = crop;
            let mut sum = 0u64;
            let mut max = 0u32;
            let mut n = 0u64;
            for y in 0..h {
                for x in 0..w {
                    let i = (((y0 + y) * a.width + x0 + x) * 4) as usize;
                    for c in 0..3 {
                        let d = (a.data[i + c] as i32 - b.data[i + c] as i32).unsigned_abs();
                        sum += d as u64;
                        max = max.max(d);
                        n += 1;
                    }
                }
            }
            (sum as f64 / n as f64, max)
        }

        fn save_crop(frame: &VideoFrame, crop: (u32, u32, u32, u32), path: &std::path::Path) {
            let (x0, y0, w, h) = crop;
            let mut out = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let i = (((y0 + y) * frame.width + x0 + x) * 4) as usize;
                    let o = ((y * w + x) * 4) as usize;
                    out[o] = frame.data[i + 2];
                    out[o + 1] = frame.data[i + 1];
                    out[o + 2] = frame.data[i];
                    out[o + 3] = 255;
                }
            }
            image::RgbaImage::from_raw(w, h, out)
                .unwrap()
                .save(path)
                .unwrap();
        }

        let dir = std::env::temp_dir().join("ferrous-nested-measure");
        std::fs::create_dir_all(&dir).unwrap();
        for (name, items, outer) in cases {
            let layers = layers_of(items);
            let crop = crop_bounds(&outer, canvas);
            let mut rpool = FramePool::default();
            let mut npool = FramePool::default();
            let ref_frame = reference(&layers, canvas, outer, &mut rpool);
            let new_frame = bounded(&layers, canvas, outer, &mut npool);
            save_crop(&ref_frame, crop, &dir.join(format!("{name}-ref.png")));
            save_crop(&new_frame, crop, &dir.join(format!("{name}-new.png")));
            let (mean, max) = delta(&ref_frame, &new_frame, crop);
            drop(ref_frame);
            drop(new_frame);
            let ref_ms = time(|p| reference(&layers, canvas, outer, p), 100);
            let new_ms = time(|p| bounded(&layers, canvas, outer, p), 100);
            println!(
                "CASE {name} crop {}x{} mean {mean:.4} max {max} ref_ms {ref_ms:.3} new_ms {new_ms:.3} speedup {:.2}x",
                crop.2,
                crop.3,
                ref_ms / new_ms
            );
        }
        println!("PNG DIR {}", dir.display());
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

    /// A stats dock turns GPU pass timings on through the renderer while it is open, so the numbers
    /// it shows keep arriving; the CPU renderer has none and ignores the switch.
    #[test]
    fn a_stats_dock_can_turn_gpu_timings_on_and_off() {
        let (mut cpu, _) = Renderer::new(32, 32, false);
        assert!(!cpu.timings_enabled());
        cpu.set_timings(true);
        assert!(!cpu.timings_enabled(), "the CPU path has no GPU pass times");
        assert!(cpu.last_gpu_ms().is_none());

        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(32, 32, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let red = VideoFrame::solid(32, 32, [255, 0, 0, 255]);
        let blue = VideoFrame::solid(32, 32, [0, 0, 255, 255]);
        fn layers(f: &VideoFrame) -> [Layer<'_>; 1] {
            [Layer {
                frame: f,
                transform: Transform::default(),
                filters: &[],
            }]
        }
        r.set_timings(false);
        assert!(!r.timings_enabled());
        let _ = r.compose_timed(&layers(&red));
        assert!(
            r.last_gpu_ms().is_none(),
            "timings ran while the dock was closed"
        );
        r.set_timings(true);
        if r.timings_enabled() {
            let composed = r.compose_timed(&layers(&blue));
            assert!(
                composed.gpu_total_ms.is_some() && r.last_gpu_ms().is_some(),
                "the Stats dock got no gpu_ms although timings were on"
            );
        } else {
            eprintln!("adapter has no timestamp queries; skipping gpu_ms check");
        }
        r.set_timings(false);
        assert!(!r.timings_enabled());
        assert!(r.last_gpu_ms().is_none());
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

    #[test]
    fn preview_swizzles() {
        let f = VideoFrame::solid(200, 100, [10, 20, 30, 255]);
        let (w, h, rgba) = preview_rgba(&f, 100);
        assert_eq!((w, h), (100, 50));
        assert_eq!(&rgba[..4], &[30, 20, 10, 255]);
    }

    /// The size `preview_rgba` makes is what the multiview thumbnails must keep using: a 1440p
    /// canvas at 360 wide is 360x203 (202.5 rounded up), and the 480p case rounds down.
    #[test]
    fn the_multiview_size_matches_preview_rgba() {
        assert_eq!(preview_size(2560, 1440, 360), (360, 203));
        assert_eq!(preview_size(1920, 1080, 360), (360, 203));
        assert_eq!(preview_size(1280, 720, 360), (360, 203));
        assert_eq!(preview_size(854, 480, 360), (360, 202));
        assert_eq!(preview_size(320, 180, 360), (320, 180), "never upscaled");
        for (w, h) in [(2560, 1440), (1920, 1080), (854, 480)] {
            let f = VideoFrame::solid(w, h, [1, 2, 3, 255]);
            let (pw, ph, _) = preview_rgba(&f, 360);
            assert_eq!(preview_size(w, h, 360), (pw, ph));
        }
    }

    /// A deterministic picture with detail at several scales (band-limited, so the GPU's bilinear
    /// taps and `preview_rgba`'s box filter see the same content).
    fn detailed(w: u32, h: u32) -> VideoFrame {
        let mut data = vec![0u8; w as usize * h as usize * 4];
        for (y, row) in data.chunks_exact_mut(w as usize * 4).enumerate() {
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
                let tau = std::f32::consts::TAU;
                let r = 0.5 + 0.25 * (fx * 31.0 * tau).sin() + 0.25 * (fy * 17.0 * tau).cos();
                let g = 0.5 + 0.25 * ((fx + fy) * 23.0 * tau).sin();
                let b = 0.5 + 0.25 * ((fx * 7.0 - fy * 11.0) * tau).cos();
                px[0] = (r.clamp(0.0, 1.0) * 255.0) as u8;
                px[1] = (g.clamp(0.0, 1.0) * 255.0) as u8;
                px[2] = (b.clamp(0.0, 1.0) * 255.0) as u8;
                px[3] = 255;
            }
        }
        VideoFrame::new(w, h, data)
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let mse = a
            .iter()
            .zip(b)
            .map(|(x, y)| {
                let d = *x as f64 - *y as f64;
                d * d
            })
            .sum::<f64>()
            / a.len().max(1) as f64;
        if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0f64 * 255.0 / mse).log10()
        }
    }

    /// `compose_auxiliary_preview` against the old path (`compose` then `preview_rgba`, or a pixel
    /// crop out of the full canvas).
    #[test]
    fn auxiliary_preview_matches_compose_preview_rgba() {
        let (w, h) = (1280u32, 720u32);
        let (mut r, _) = Renderer::new(w, h, true);
        let back = detailed(w, h);
        let mut small_data = detailed(320, 180).data.as_ref().clone();
        for p in small_data.as_chunks_mut::<4>().0.iter_mut() {
            p[3] = 160;
        }
        let small = VideoFrame::new(320, 180, small_data);
        let layers = [
            Layer {
                frame: &back,
                transform: Transform::default(),
                filters: &[],
            },
            Layer {
                frame: &small,
                transform: Transform {
                    x: 400.0,
                    y: 210.0,
                    scale_x: 1.5,
                    scale_y: 1.5,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        let composed = r.compose(&layers);

        // The multiview path: same size `preview_rgba(&composed, 360)` makes. The GPU preview pass
        // (bilinear taps) and `preview_rgba` (box of nearest taps) are different filters, so the
        // thumbnail is compared by PSNR, not exactly.
        let (out_w, out_h) = preview_size(w, h, 360);
        assert_eq!((out_w, out_h), (360, 203));
        let (want_w, want_h, want) = preview_rgba(&composed, 360);
        let (got, (gw, gh)) = r
            .compose_auxiliary_preview(&layers, (out_w, out_h), None)
            .expect("a preview");
        assert_eq!(
            (gw, gh, want_w, want_h),
            (out_w, out_h, out_w, out_h),
            "wrong preview size"
        );
        assert_eq!(got.len(), want.len(), "wrong RGBA length");
        let db = psnr(&got, &want);
        assert!(
            db >= 30.0,
            "auxiliary preview is {db:.2} dB from preview_rgba"
        );

        // The source projector path: an opaque item alone, cropped at its own size. That is the
        // canvas region pixel for pixel (within the preview pass's one-pixel sampling tolerance).
        let (cx, cy, cw, ch) = (100u32, 50u32, 640u32, 360u32);
        let alone = [Layer {
            frame: &back,
            transform: Transform::default(),
            filters: &[],
        }];
        let canvas = r.compose(&alone);
        let (got, dims) = r
            .compose_auxiliary_preview(&alone, (cw, ch), Some((cx, cy, cw, ch)))
            .expect("a cropped preview");
        assert_eq!(dims, (cw, ch));
        let mut worst = 0i32;
        for y in 0..ch as usize {
            for x in 0..cw as usize {
                let at = ((cy as usize + y) * w as usize + cx as usize + x) * 4;
                let want = [
                    canvas.data[at + 2],
                    canvas.data[at + 1],
                    canvas.data[at],
                    255,
                ];
                let dst = (y * cw as usize + x) * 4;
                for c in 0..4 {
                    worst = worst.max((got[dst + c] as i32 - want[c] as i32).abs());
                }
            }
        }
        assert!(worst <= 1, "cropped region differs by {worst}");

        // And it really is that region: its top-left is the canvas's pixel at (cx, cy), not (0, 0).
        let src = ((cy * w + cx) * 4) as usize;
        assert_eq!(
            &got[..4],
            &[
                canvas.data[src + 2],
                canvas.data[src + 1],
                canvas.data[src],
                255
            ][..4]
        );
        assert_ne!(
            &got[..4],
            &[canvas.data[2], canvas.data[1], canvas.data[0], 255][..4]
        );
    }

    /// `Composed` hands out the per-frame counters (P0-1), and a memo hit composes nothing so it
    /// reports all zeros.
    #[test]
    fn composed_reports_the_frame_counters() {
        std::env::set_var("FERROUS_FORCE_GPU", "1");
        let (mut r, err) = Renderer::new(64, 48, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let f = VideoFrame::solid(64, 48, [12, 34, 56, 255]);
        let layers = [Layer {
            frame: &f,
            transform: Transform::default(),
            filters: &[],
        }];
        let first = r.compose_timed(&layers);
        let c = first.counters;
        assert!(c.submits >= 1, "{c:?}");
        assert!(c.copies >= 1, "{c:?}");
        assert_eq!(c.bgra_readback_bytes, 64 * 48 * 4);
        assert!(c.nv12_readback_bytes == 0, "NV12 was not asked for");
        // A memo hit draws nothing and reads nothing back.
        let second = r.compose_timed(&layers);
        assert!(r.last_was_memoized());
        assert_eq!(second.counters, FrameCounters::default());
    }

    /// The deferred auxiliary preview is the non-blocking form of the blocking call: its second call
    /// for a key is the first call's picture, and it matches the blocking path.
    #[test]
    fn deferred_auxiliary_preview_matches_the_blocking_path() {
        let (w, h) = (320u32, 180u32);
        let (mut r, err) = Renderer::new(w, h, true);
        if err.is_some() || !matches!(r.backend, Backend::Gpu(_)) {
            eprintln!("no GPU; skipping");
            return;
        }
        let back = detailed(w, h);
        let layers = [Layer {
            frame: &back,
            transform: Transform::default(),
            filters: &[],
        }];
        let out = preview_size(w, h, 160);
        assert!(r
            .compose_auxiliary_preview_deferred(7, &layers, out, None)
            .is_none());
        let (got, dims) = r
            .compose_auxiliary_preview_deferred(7, &layers, out, None)
            .expect("the second call returns the first picture");
        assert_eq!(dims, out);
        let (want, want_dims) = r
            .compose_auxiliary_preview(&layers, out, None)
            .expect("a blocking auxiliary preview");
        assert_eq!(want_dims, out);
        assert_eq!(
            got, want,
            "the deferred picture differs from the blocking one"
        );
    }

    /// 1440p multiview (360 wide) and an 800x600 source projector: the old full-canvas path
    /// (`compose` + `preview_rgba` / a row crop) against the auxiliary-preview wrapper, median of 50.
    #[test]
    #[ignore]
    fn bench_auxiliary_preview_vs_full_canvas() {
        let (w, h) = (2560u32, 1440u32);
        let (mut r, _) = Renderer::new(w, h, true);
        println!("perf\tbackend\t{}", if r.is_gpu() { "gpu" } else { "cpu" });
        let back = detailed(w, h);
        let mut small_data = detailed(640, 360).data.as_ref().clone();
        for p in small_data.as_chunks_mut::<4>().0.iter_mut() {
            p[3] = 180;
        }
        let small = VideoFrame::new(640, 360, small_data);
        let layers = [
            Layer {
                frame: &back,
                transform: Transform::default(),
                filters: &[],
            },
            Layer {
                frame: &small,
                transform: Transform {
                    x: 800.0,
                    y: 420.0,
                    scale_x: 1.5,
                    scale_y: 1.5,
                    ..Default::default()
                },
                filters: &[],
            },
        ];
        fn median(mut v: Vec<f64>) -> f64 {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        }
        let (mw, mh) = preview_size(w, h, 360);
        for _ in 0..10 {
            r.force_next_draw();
            let f = r.compose(&layers);
            let _ = preview_rgba(&f, mw);
            let _ = r.compose_auxiliary_preview(&layers, (mw, mh), None);
        }
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let t = std::time::Instant::now();
            r.force_next_draw();
            let f = r.compose(&layers);
            let _ = preview_rgba(&f, mw);
            old.push(t.elapsed().as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            let _ = r.compose_auxiliary_preview(&layers, (mw, mh), None);
            new.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "perf\t1440p multiview {mw}x{mh}\told={:.3}ms\tnew={:.3}ms",
            median(old),
            median(new)
        );

        // A source projector: an 800x600 picture at the canvas's top-left.
        let (pw, ph) = (800u32, 600u32);
        let crop = Some((0, 0, pw, ph));
        for _ in 0..10 {
            r.force_next_draw();
            let _ = r.compose(&layers);
            let _ = r.compose_auxiliary_preview(&layers, (pw, ph), crop);
        }
        let (mut old, mut new) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            let t = std::time::Instant::now();
            r.force_next_draw();
            let f = r.compose(&layers);
            let mut rgba = vec![0u8; (pw * ph * 4) as usize];
            let row = (pw * 4) as usize;
            for (y, dst) in rgba.chunks_exact_mut(row).enumerate() {
                let src = &f.data[y * f.width as usize * 4..][..row];
                for (px, out) in src
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst.as_chunks_mut::<4>().0)
                {
                    out[0] = px[2];
                    out[1] = px[1];
                    out[2] = px[0];
                    out[3] = 255;
                }
            }
            old.push(t.elapsed().as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            let _ = r.compose_auxiliary_preview(&layers, (pw, ph), crop);
            new.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "perf\t1440p projector {pw}x{ph}\told={:.3}ms\tnew={:.3}ms",
            median(old),
            median(new)
        );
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
}
